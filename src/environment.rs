//! Fixed-size SkyBin v9 as read by OpenUnleashed f5ad09f. Only existing records
//! are writable. Sky RGB floats use 0..254, packed fog RGB bytes use 0..255.
//! Strengths are 0..1 before interpolation and fog cubing. Sun offsets are
//! dome-local metres, bounded here to one large (1500 m) sky grid per axis.
use anyhow::{Context, Result, ensure};
use nfs_formats::sky::SkyBin;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    circuit::{SKY_EXTENSIONS, sky_path},
    import::TrackFiles,
};

const V9_SIZE: usize = SkyBin::TRACK_C_AT + SkyBin::MAX_KEYS * 8;
const SUN_LIMIT: f32 = 1500.0;
const KEY_SIZE: usize = 48;
// Track B fields read by SkyBin::fog_at and nfs-game/src/weather.rs.
const SKY: usize = 0;
const SCENE: usize = 1;
const RAIN: usize = 5;
const SNOW: usize = 7;

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Patch {
    /// Dome-local [a, b] in metres, each -1500..1500.
    sun_offset: Option<[f32; 2]>,
    #[serde(default)]
    colours: Vec<ColourPatch>,
    #[serde(default)]
    weather: Vec<WeatherPatch>,
}

#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
enum View {
    Main,
    Mirror,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct ColourPatch {
    record: usize,
    view: View,
    /// Raw RGB components in 0..254.
    top: Option<[f32; 3]>,
    /// Raw RGB components in 0..254.
    bottom: Option<[f32; 3]>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(untagged)]
enum Key {
    Index(usize),
    All(AllKeys),
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
enum AllKeys {
    #[serde(rename = "all")]
    All,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct WeatherPatch {
    /// Existing zero-based Track B key index or "all".
    key: Key,
    scene_fog: Option<FogPatch>,
    sky_fog: Option<FogPatch>,
    rain: Option<f32>,
    snow: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct FogPatch {
    /// Interpolated before cubing, in 0..1.
    strength: Option<f32>,
    rgb: Option<[u8; 3]>,
}

pub(crate) struct Sky {
    pub(crate) bytes: Vec<u8>,
    bin: SkyBin,
}

/// Keep one immutable source group across all revisions, including redo.
#[derive(Clone)]
pub struct State {
    source: Arc<BTreeMap<&'static str, Vec<u8>>>,
    sky: Arc<Sky>,
}

fn read_resource(root: &Path, files: &TrackFiles, native: &Path) -> Result<Vec<u8>> {
    let relative = files
        .source_path(native)
        .with_context(|| format!("Sky group missing manifest resource {}", native.display()))?;
    let path = root.join(relative);
    let path = if files.package.is_none() {
        nfs_assets::GamePaths::find_file(
            path.parent().unwrap(),
            &path.file_name().unwrap().to_string_lossy(),
        )
        .unwrap_or(path)
    } else {
        path
    };
    fs::read(&path).with_context(|| {
        format!(
            "Missing or unreadable Sky group resource {}",
            relative.display()
        )
    })
}

impl State {
    pub fn load(root: &Path, files: &TrackFiles) -> Result<Self> {
        let mut source = BTreeMap::new();
        for &ext in SKY_EXTENSIONS {
            let path = sky_path(&files.id, ext);
            let bytes = read_resource(root, files, &path)?;
            source.insert(ext, bytes);
        }
        let sky = Sky::parse(source["bin"].clone())?;
        Ok(Self {
            source: Arc::new(source),
            sky: Arc::new(sky),
        })
    }

    pub fn changed(&self) -> bool {
        self.sky.bytes != self.source["bin"]
    }

    pub fn check_source(&self, root: &Path, files: &TrackFiles) -> Result<()> {
        if let Some(package) = &files.package {
            package
                .refresh(root)
                .context("Cannot verify Sky resource mapping")?;
        }
        for (ext, original) in self.source.iter() {
            let path = sky_path(&files.id, ext);
            ensure!(
                read_resource(root, files, &path)? == *original,
                "Sky resource {} changed on disk. Reopen the track.",
                path.display()
            );
        }
        Ok(())
    }

    pub fn snapshot(&self, root: &Path, files: &TrackFiles) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        self.check_source(root, files)?;
        Ok(self
            .source
            .iter()
            .map(|(&ext, original)| {
                let bytes = if ext == "bin" {
                    &self.sky.bytes
                } else {
                    original
                };
                (sky_path(&files.id, ext), bytes.clone())
            })
            .collect())
    }

    pub fn patched(&self, patch: Patch) -> Result<Option<Self>> {
        let sky = self.sky.patched(patch)?;
        Ok((sky.bytes != self.sky.bytes).then(|| Self {
            source: self.source.clone(),
            sky: Arc::new(sky),
        }))
    }

    pub fn context(&self) -> Value {
        self.sky.context(self.changed())
    }

    pub(crate) fn geometry(&self) -> &[u8] {
        &self.sky.bytes
    }
}

impl Sky {
    pub(crate) fn context(&self, pending: bool) -> Value {
        let bin = &self.bin;
        let mut colours = Vec::new();
        for (record, colour) in bin.colours.iter().enumerate() {
            let Some(colour) = colour else { continue };
            for view in [View::Main, View::Mirror] {
                let i = view as usize;
                let [top, bottom] = colour.raw[i];
                colours.push(
                    json!({"record":record,"view":view,"top":top,"bottom":bottom,
                    "gradient":colour.gradient[i]}),
                );
            }
        }
        let weather: Vec<_> = bin
            .track_b
            .iter()
            .enumerate()
            .map(|(key, (slice, fields))| {
                let fog = |f: usize| {
                    let [b, g, r, _] = fields[f + 3].to_le_bytes();
                    json!({"strength":fields[f],"rgb":[r,g,b]})
                };
                json!({"key":key,"slice":slice,"sky_fog":fog(SKY),"scene_fog":fog(SCENE),
                "rain":fields[RAIN],"snow":fields[SNOW]})
            })
            .collect();
        json!({
            "supported":true, "version":bin.version, "pending":pending,
            "sun_offset":bin.sun_offset,"sun_position":bin.sun_position(),
            "colours":colours,"weather":weather,"all_keys":"all",
            "bounds":{
                "sun_offset":{"unit":"metres","min":-SUN_LIMIT,"max":SUN_LIMIT},
                "colours":{"unit":"raw RGB float","min":0,"max":254},
                "fog_rgb":{"unit":"RGB byte","min":0,"max":255},
                "fog_strength":{"unit":"pre-cube","min":0,"max":1},
                "rain":{"unit":"fraction","min":0,"max":1},
                "snow":{"unit":"fraction","min":0,"max":1}
            }
        })
    }
}

fn bounded(field: &str, value: f32, min: f32, max: f32) -> Result<()> {
    ensure!(
        (min..=max).contains(&value),
        "{field} must be finite and in {min}..={max}"
    );
    Ok(())
}

impl Sky {
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.len() == V9_SIZE,
            "Unsupported Sky .bin length {}, expected {V9_SIZE}",
            bytes.len()
        );
        let bin = SkyBin::parse(&bytes)?;
        ensure!(
            bin.version == 9,
            "Unsupported Sky .bin version {}, expected 9",
            bin.version
        );
        for value in bin.sun_offset {
            bounded("sun_offset", value, -SUN_LIMIT, SUN_LIMIT)?;
        }
        ensure!(
            bin.sun_position().into_iter().all(f32::is_finite),
            "Invalid Sky sun position"
        );
        for colour in bin.colours.iter().flatten() {
            for value in colour.raw.into_iter().flatten().flatten() {
                bounded("Sky RGB", value, 0.0, 254.0)?;
            }
        }
        // The game substitutes two zero keys when there are fewer than two.
        ensure!(
            bin.track_b.len() >= 2 && bin.track_b.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "Sky Track B requires at least two strictly increasing slice keys"
        );
        for (_, fields) in &bin.track_b {
            for field in [SKY, SCENE, RAIN, SNOW] {
                bounded("Sky Track B strength", fields[field], 0.0, 1.0)?;
            }
        }
        Ok(Self { bytes, bin })
    }

    pub fn patched(&self, patch: Patch) -> Result<Self> {
        ensure!(
            patch.sun_offset.is_some() || !patch.colours.is_empty() || !patch.weather.is_empty(),
            "Provide a nonempty environment patch"
        );
        let mut bytes = self.bytes.clone();
        let mut expected = self.bin.clone();
        if let Some(offset) = patch.sun_offset {
            for (i, value) in offset.into_iter().enumerate() {
                bounded("sun_offset", value, -SUN_LIMIT, SUN_LIMIT)?;
                write_float(
                    &mut bytes,
                    SkyBin::SUN_OFFSET_AT + i * 4,
                    &mut expected.sun_offset[i],
                    value,
                );
            }
        }
        let mut views = BTreeSet::new();
        for colour in patch.colours {
            let record = colour.record;
            let group = colour.view as usize;
            let target = expected
                .colours
                .get_mut(record)
                .and_then(Option::as_mut)
                .with_context(|| format!("No enabled sky colour record {record}"))?;
            ensure!(
                views.insert((record, group)),
                "Overlapping sky colour selectors at record {record}"
            );
            ensure!(
                colour.top.is_some() || colour.bottom.is_some(),
                "Specify top or bottom RGB"
            );
            let base = SkyBin::COLOURS_AT + record * SkyBin::RECORD + 8 + group * 28;
            for (end, rgb) in [colour.top, colour.bottom].into_iter().enumerate() {
                if let Some(rgb) = rgb {
                    for (i, value) in rgb.into_iter().enumerate() {
                        bounded("Sky RGB", value, 0.0, 254.0)?;
                        write_float(
                            &mut bytes,
                            base + end * 12 + i * 4,
                            &mut target.raw[group][end][i],
                            value,
                        );
                    }
                }
            }
        }
        let count = expected.track_b.len();
        let mut seen = vec![false; count];
        for weather in patch.weather {
            let keys = match weather.key {
                Key::Index(i) => {
                    ensure!(
                        i < count,
                        "Unknown weather key {i}, expected index below {count}"
                    );
                    i..i + 1
                }
                Key::All(_) => 0..count,
            };
            for i in keys {
                ensure!(!seen[i], "Overlapping weather selectors at key {i}");
                seen[i] = true;
                weather.write(i, &mut expected.track_b[i].1, &mut bytes)?;
            }
        }
        let result = Self::parse(bytes)?;
        result.verify(&expected)?;
        Ok(result)
    }

    fn verify(&self, expected: &SkyBin) -> Result<()> {
        let bin = &self.bin;
        ensure!(
            bin.sun_offset == expected.sun_offset && bin.sun_position() == expected.sun_position(),
            "Sun position failed readback"
        );
        ensure!(
            bin.colours
                .iter()
                .map(|c| c.map(|c| c.raw))
                .eq(expected.colours.iter().map(|c| c.map(|c| c.raw))),
            "Sky colour failed readback"
        );
        ensure!(
            bin.track_b.len() == expected.track_b.len(),
            "Track B key count changed"
        );
        // Probe at authored slices with a synthetic lap enclosing every key.
        // Generated circuits may have a shorter lap than the template sky.
        let lap = expected.track_b.last().unwrap().0.saturating_add(1);
        for ((slice, fields), (pos, wanted)) in bin.track_b.iter().zip(&expected.track_b) {
            // Packed ARGB can be NaN when interpreted as a float.
            ensure!(
                slice == pos
                    && fields.map(f32::to_bits) == wanted.map(f32::to_bits)
                    && [RAIN, SNOW]
                        .into_iter()
                        .all(|f| bin.sample_track_b(f, *slice, lap) == wanted[f])
                    && [true, false].into_iter().all(
                        |sky| bin.fog_at(sky, *slice, lap) == expected.fog_at(sky, *slice, lap)
                    ),
                "Weather failed readback at slice {pos}"
            );
        }
        Ok(())
    }
}

fn write_float(bytes: &mut [u8], at: usize, target: &mut f32, value: f32) {
    if *target != value {
        *target = value;
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
}

impl WeatherPatch {
    fn write(&self, index: usize, fields: &mut [f32; 11], bytes: &mut [u8]) -> Result<()> {
        ensure!(
            self.scene_fog.is_some()
                || self.sky_fog.is_some()
                || self.rain.is_some()
                || self.snow.is_some(),
            "Empty weather patch at key {index}"
        );
        let at = |field: usize| SkyBin::TRACK_B_AT + KEY_SIZE * index + 4 + field * 4;
        for (field, fog) in [(SKY, &self.sky_fog), (SCENE, &self.scene_fog)] {
            if let Some(fog) = fog {
                ensure!(
                    fog.strength.is_some() || fog.rgb.is_some(),
                    "Empty fog patch at key {index}"
                );
                if let Some(value) = fog.strength {
                    bounded("Fog strength", value, 0.0, 1.0)?;
                    write_float(bytes, at(field), &mut fields[field], value);
                }
                if let Some([r, g, b]) = fog.rgb {
                    let colour = field + 3;
                    let high = fields[colour].to_le_bytes()[3];
                    fields[colour] = f32::from_le_bytes([b, g, r, high]);
                    bytes[at(colour)..at(colour) + 3].copy_from_slice(&[b, g, r]);
                }
            }
        }
        for (field, name, value) in [(RAIN, "rain", self.rain), (SNOW, "snow", self.snow)] {
            if let Some(value) = value {
                bounded(name, value, 0.0, 1.0)?;
                write_float(bytes, at(field), &mut fields[field], value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn fixture() -> Vec<u8> {
    let mut bytes = vec![0xcb; V9_SIZE];
    let mut put = |at: usize, bits: u32| bytes[at..at + 4].copy_from_slice(&bits.to_le_bytes());
    put(0, 9);
    for (i, value) in [0.0f32, 500.0, 0.0002, 100.0].into_iter().enumerate() {
        put(SkyBin::RING_0_AT + 4 * i, value.to_bits());
    }
    put(SkyBin::SCALAR_CE4_AT, 1f32.to_bits());
    put(SkyBin::SUN_OFFSET_AT, 0);
    put(SkyBin::SUN_OFFSET_AT + 4, 0);
    for i in 0..4 {
        put(SkyBin::COLOURS_AT + i * SkyBin::RECORD, u32::from(i == 2));
    }
    let colour = SkyBin::COLOURS_AT + 2 * SkyBin::RECORD;
    for group in [colour + 4, colour + 32] {
        put(group, 0);
        for i in 1..=6 {
            put(group + 4 * i, 64f32.to_bits());
        }
    }
    for i in 0..2 {
        put(SkyBin::TRACK_A_AT + 8 * i, 100 * i as u32);
        put(SkyBin::TRACK_A_AT + 8 * i + 4, (i as f32).to_bits());
        let key = SkyBin::TRACK_B_AT + KEY_SIZE * i;
        put(key, 100 * i as u32);
        put(key + 4, 0.2f32.to_bits());
        put(key + 8, 0.1f32.to_bits());
        put(key + 16, 0xab334455);
        put(key + 20, 0xffc04050);
        put(key + 24, 0);
        put(key + 32, 0.25f32.to_bits());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn environment_preserves_unselected_bytes_and_samples_between_keys() {
        let sky = Sky::parse(fixture()).unwrap();
        let patch = serde_json::from_value(json!({
            "sun_offset":[100,0],
            "colours":[{"record":2,"view":"mirror","bottom":[20,30,40]}],
            "weather":[{"key":0,"scene_fog":{"strength":0.3,"rgb":[240,128,64]},"rain":1}]
        }))
        .unwrap();
        let edited = sky.patched(patch).unwrap();
        let mut wanted = fixture();
        wanted[0xcdc..0xce0].copy_from_slice(&100f32.to_le_bytes());
        let rgb = 0xce8 + 120 + 48;
        for (i, v) in [20f32, 30., 40.].into_iter().enumerate() {
            wanted[rgb + 4 * i..rgb + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let k = 0x1a5c;
        wanted[k + 8..k + 12].copy_from_slice(&0.3f32.to_le_bytes());
        wanted[k + 20..k + 23].copy_from_slice(&[64, 128, 240]);
        wanted[k + 24..k + 28].copy_from_slice(&1f32.to_le_bytes());
        assert_eq!(edited.bytes, wanted);
        let bin = &edited.bin;
        assert_eq!(bin.sun_position(), [100., 98., 0.]);
        assert_eq!(
            bin.background_at(2, 1, 50, 400),
            Some([42., 47., 52.].map(|v| v / 255.))
        );
        assert_eq!(bin.sample_track_b(5, 50, 400), 0.5);
        assert_eq!(bin.sample_track_b(7, 50, 400), 0.25);
        let (rgb, density) = bin.fog_at(false, 50, 400).unwrap();
        assert_eq!(rgb, [216., 96., 72.].map(|v| v / 255.));
        assert!((density - 0.008).abs() < 1e-6);
        assert_eq!(bin.fog_at(true, 50, 400), sky.bin.fog_at(true, 50, 400));
        let all = edited
            .patched(
                serde_json::from_value(json!({
                    "weather":[{"key":"all","snow":1,"sky_fog":{"rgb":[1,2,3]}}]
                }))
                .unwrap(),
            )
            .unwrap();
        for (i, (slice, fields)) in all.bin.track_b.iter().enumerate() {
            assert_eq!(*slice, i as i32 * 100);
            assert_eq!(fields[7], 1.0);
            assert_eq!(fields[3].to_bits(), 0xab010203);
        }
    }

    #[test]
    fn environment_rejects_unverified_layouts() {
        let mut bytes = fixture();
        bytes.pop();
        assert!(Sky::parse(bytes).is_err());
        for (at, value) in [
            (0, 10),
            (0x1a5c + 48, u32::MAX),
            (0x1a5c + 48, 0),
            (0x1a5c + 24, f32::NAN.to_bits()),
        ] {
            let mut bytes = fixture();
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            assert!(Sky::parse(bytes).is_err());
        }
    }
}
