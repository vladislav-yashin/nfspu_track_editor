//! A sky is one resource, never three independent edits. The exporter sees
//! immutable bytes, not paths that could change between import and publication.
use anyhow::{Context, Result, ensure};
use nfs_formats::{
    fsh::Fsh,
    sky::{SkyBin, SkyFile, SkyKind},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{
    circuit::sky_path,
    import::{Installation, TrackFiles},
};

const MAX_FSH: usize = 16 * 1024 * 1024;
const MAX_BIN: usize = 29_148;
const MAX_TXT: usize = 64 * 1024;
pub(crate) const HISTORY_BUDGET: usize = 64 * 1024 * 1024;

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum Selection {
    #[default]
    Inherit,
    Replace(Arc<SkyGroup>),
    Cleared,
}

impl Selection {
    pub(crate) fn changed(&self) -> bool {
        !matches!(self, Self::Inherit)
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::Replace(group) => group.files().iter().map(|(_, b)| b.len()).sum(),
            _ => 0,
        }
    }

    /// The caller owns an unpublished temporary tree, discarded on any error.
    pub(crate) fn stage(&self, root: &Path, id: &str) -> Result<()> {
        if let Self::Replace(group) = self {
            for (ext, bytes) in group.files() {
                let path = root.join(sky_path(id, ext));
                fs::create_dir_all(path.parent().context("Invalid sky path")?)?;
                let mut file = File::create_new(path)?;
                file.write_all(bytes)?;
                file.sync_all()?;
            }
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct SkyGroup {
    textures: Vec<u8>,
    geometry: Vec<u8>,
    config: Vec<u8>,
    summary: Value,
}

impl SkyGroup {
    pub(crate) fn new(textures: Vec<u8>, geometry: Vec<u8>, config: Vec<u8>) -> Result<Self> {
        ensure!(
            textures.len() <= MAX_FSH && geometry.len() <= MAX_BIN && config.len() <= MAX_TXT,
            "Sky group exceeds resource byte limits"
        );
        let maps = check_textures(&textures)?;
        let bin = check_geometry(&geometry)?;
        let config_file = check_config(&config, &maps)?;
        let resource = |data: &[u8]| {
            use std::fmt::Write as _;
            let mut sha = String::with_capacity(64);
            for byte in Sha256::digest(data) {
                write!(&mut sha, "{byte:02x}").expect("write to string");
            }
            json!({"bytes":data.len(), "sha256":sha})
        };
        let summary = json!({
            "textures":resource(&textures), "geometry":resource(&geometry), "config":resource(&config),
            "maps":maps.keys().collect::<Vec<_>>(), "geometry_version":bin.version, "tiles":[bin.tile_cols,bin.tile_rows],
            "blocks":config_file.blocks.len(),
            "layers_by_detail": (["low","medium","high","amazing"].into_iter().enumerate()
                .map(|(i,name)| (name.to_owned(), json!(config_file.for_level(i).len())))
                .collect::<serde_json::Map<_,_>>())
        });
        Ok(Self {
            textures,
            geometry,
            config,
            summary,
        })
    }

    pub(crate) fn environment(&self) -> Result<crate::environment::Sky> {
        crate::environment::Sky::parse(self.geometry.clone())
    }

    pub(crate) fn patched(&self, patch: crate::environment::Patch) -> Result<Option<Self>> {
        let geometry = self.environment()?.patched(patch)?.bytes;
        if geometry == self.geometry {
            return Ok(None);
        }
        Self::new(self.textures.clone(), geometry, self.config.clone()).map(Some)
    }

    fn files(&self) -> [(&'static str, &[u8]); 3] {
        [
            ("fsh", &self.textures),
            ("bin", &self.geometry),
            ("txt", &self.config),
        ]
    }

    pub(crate) fn from_files(textures: &Path, geometry: &Path, config: &Path) -> Result<Self> {
        Self::new(
            read_local(textures, "fsh", MAX_FSH)?,
            read_local(geometry, "bin", MAX_BIN)?,
            read_local(config, "txt", MAX_TXT)?,
        )
    }

    pub(crate) fn donor(root: &Path, id: &str) -> Result<Self> {
        check_local(root)?;
        let source = Installation::discover(root)
            .map_err(|_| anyhow::anyhow!("Cannot discover donor installation"))?;
        let files = source
            .track(id)
            .context("Donor track not in the installation catalogue")?;
        Self::inherited(&source.root, files)?.context("Donor has no sky group")
    }

    fn inherited(root: &Path, files: &TrackFiles) -> Result<Option<Self>> {
        let root = root.canonicalize()?;
        check_local(&root)?;
        if let Some(package) = &files.package {
            package
                .refresh(&root)
                .map_err(|_| anyhow::anyhow!("Reopen the changed track package"))?;
        }
        let resolve = |ext| -> Result<Option<PathBuf>> {
            let native = sky_path(&files.id, ext);
            let Some(relative) = files.source_path(&native) else {
                return Ok(None);
            };
            let path = root.join(relative);
            if !path.try_exists()? {
                return Ok(None);
            }
            let path = path.canonicalize()?;
            ensure!(
                path.starts_with(&root),
                "Sky resource is outside the installation"
            );
            Ok(Some(path))
        };
        match (resolve("fsh")?, resolve("bin")?, resolve("txt")?) {
            (None, None, None) => Ok(None),
            (Some(fsh), Some(bin), Some(txt)) => Self::from_files(&fsh, &bin, &txt).map(Some),
            _ => anyhow::bail!("Incomplete sky group: need .fsh, .bin and .txt"),
        }
    }
}

/// A cheap snapshot lets inspection perform file I/O outside the editor mutex.
pub(crate) struct Snapshot {
    pub(crate) root: PathBuf,
    pub(crate) files: TrackFiles,
    pub(crate) selection: Selection,
    pub(crate) environment: Option<crate::environment::State>,
    pub(crate) document_id: String,
    pub(crate) revision: u64,
}

impl Snapshot {
    fn inherited(&self) -> Result<Option<SkyGroup>> {
        let Some(state) = &self.environment else {
            return SkyGroup::inherited(&self.root, &self.files);
        };
        if let Some(group) = SkyGroup::inherited(&self.root, &self.files)? {
            state.check_source(&self.root, &self.files)?;
            return SkyGroup::new(group.textures, state.geometry().to_vec(), group.config)
                .map(Some);
        }
        Ok(None)
    }

    pub(crate) fn info(&self) -> Value {
        let mut result = json!({
            "document_id":self.document_id, "revision":self.revision, "track_id":self.files.id,
        });
        let (state, details) = match &self.selection {
            Selection::Inherit => match self.inherited() {
                Ok(Some(group)) => ("inherited", group.summary),
                Ok(None) => ("absent", Value::Null),
                Err(error) => {
                    result["error"] = json!(error.to_string());
                    ("invalid", Value::Null)
                }
            },
            Selection::Replace(group) => ("override", group.summary.clone()),
            Selection::Cleared => ("cleared", Value::Null),
        };
        result["state"] = json!(state);
        result["resources"] = details;
        result
    }
}

fn check_local(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "An absolute local path is required");
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            anyhow::bail!("A local drive is required");
        };
        ensure!(
            matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
                && !path.components().any(
                    |c| matches!(c, Component::Normal(n) if n.to_string_lossy().contains(':'))
                ),
            "Network, device and alternate-stream paths are not supported"
        );
    }
    Ok(())
}

pub(crate) fn read_local(path: &Path, extension: &str, max_bytes: usize) -> Result<Vec<u8>> {
    let check = |path: &Path| -> Result<()> {
        check_local(path)?;
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(extension)),
            "Expected a .{extension} file"
        );
        Ok(())
    };
    check(path)?;
    let path = path
        .canonicalize()
        .with_context(|| format!("Cannot resolve .{extension} file"))?;
    check(&path)?;
    ensure!(path.is_file(), "Expected a regular .{extension} file");
    let file = File::open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= max_bytes as u64,
        "Expected a regular .{extension} file up to {max_bytes} bytes"
    );
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes as u64 + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() == meta.len() as usize && !data.is_empty(),
        "Empty or changing .{extension} file"
    );
    Ok(data)
}

// The shared parsers tolerate absent fields, unknown extra lines and fallback
// values. Imports are stricter: bound allocations *before* walking SHPI and
// require the complete stock geometry layouts and exact level token counts.
type Maps = BTreeMap<String, (u16, u16, u8)>;

fn check_textures(bytes: &[u8]) -> Result<Maps> {
    ensure!(bytes.len() >= 16, "Truncated sky FSH");
    let count = u32::from_le_bytes(bytes[8..12].try_into()?) as usize;
    ensure!(
        (1..=256).contains(&count) && bytes.len() >= 16 + 8 * count,
        "Invalid sky texture count"
    );
    let fsh = Fsh::parse(bytes).context("Invalid sky FSH")?;
    ensure!(
        fsh.declared_size as usize == bytes.len(),
        "Sky FSH size mismatch"
    );
    let mut maps = Maps::new();
    let mut offsets = BTreeSet::new();
    for (i, entry) in fsh.entries.iter().enumerate() {
        let block = entry.blocks.first().context("Empty sky texture entry")?;
        ensure!(
            entry.name.bytes().all(|b| b.is_ascii_graphic())
                && maps
                    .insert(
                        entry.name.to_ascii_lowercase(),
                        (block.width, block.height, block.code)
                    )
                    .is_none()
                && entry.offset as usize >= 16 + 8 * count
                && offsets.insert(entry.offset),
            "Invalid or duplicate sky texture name/offset"
        );
        ensure!(
            matches!(block.code, 0x78 | 0x7d | 0x7e)
                && (1..=2048).contains(&block.width)
                && (1..=2048).contains(&block.height),
            "Unsupported sky texture format or dimensions"
        );
        let available = fsh.image_block_len(bytes.len(), i);
        let mut size = 16;
        let (mut width, mut height) = (usize::from(block.width), usize::from(block.height));
        for level in 0..block.mip_levels() {
            ensure!(
                level == 0 || width > 1 || height > 1,
                "Invalid sky mip count"
            );
            if level != 0 {
                width = (width / 2).max(1);
                height = (height / 2).max(1);
            }
            size += width * height * if block.code == 0x7d { 4 } else { 2 };
        }
        ensure!(
            size <= available
                && (block.size == 0 || (size..=available).contains(&(block.size as usize))),
            "Truncated or overlapping sky texture data"
        );
    }
    ensure!(
        maps.contains_key("horz"),
        "Missing horz sky horizon texture"
    );
    ensure!(
        maps.get("hzcl") == Some(&(16, 2, 0x7d)),
        "Expected a 16x2 ARGB8888 hzcl map"
    );
    Ok(maps)
}

fn check_geometry(bytes: &[u8]) -> Result<SkyBin> {
    let bin = SkyBin::parse(bytes).context("Invalid sky BIN")?;
    ensure!(
        matches!((bin.version, bytes.len()), (7, 3544) | (9, 29148)),
        "Unsupported or truncated sky BIN"
    );
    ensure!(
        (1..=16).contains(&bin.tile_cols)
            && (1..=16).contains(&bin.tile_rows)
            && bin
                .segments
                .iter()
                .all(|s| i32::from(s.tile) < bin.tile_cols * bin.tile_rows && s.mirror <= 1),
        "Invalid sky horizon tiles"
    );
    ensure!(
        bin.ring_turn.is_finite()
            && bin.scalar_ce4.is_finite()
            && bin
                .rings
                .iter()
                .all(|r| [r.angle_turns, r.radius, r.small, r.height]
                    .into_iter()
                    .all(f32::is_finite)
                    && r.radius > 0.0)
            && bin
                .height_pair
                .into_iter()
                .chain(bin.sun_offset)
                .all(f32::is_finite)
            && bin.colours.iter().flatten().all(|c| c
                .raw
                .into_iter()
                .flatten()
                .flatten()
                .all(f32::is_finite))
            && bin.track_a.iter().all(|(_, v)| v.is_finite())
            // +0x10 and +0x14 are packed colour DWORDs, not floats.
            // E.g. 0xff808080 in a stock gradient is an IEEE NaN.
            && bin.track_b.iter().all(|(_, v)| v.iter().enumerate()
                .all(|(i,x)| matches!(i,3|4) || x.is_finite())),
        "Invalid sky geometry values"
    );
    Ok(bin)
}

fn check_config(bytes: &[u8], maps: &Maps) -> Result<SkyFile> {
    ensure!(
        bytes.is_ascii() && !bytes.contains(&0),
        "Expected ASCII sky TXT"
    );
    let text = std::str::from_utf8(bytes)?;
    let fields = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    let mut rest = fields.as_slice();
    let mut levels = 0;
    while !rest.is_empty() {
        let end = rest
            .iter()
            .position(|v| v == "end")
            .context("Missing sky END")?;
        let block = &rest[..end];
        rest = &rest[end + 1..];
        levels += 1;
        ensure!(
            levels <= 16
                && block.len() >= 4
                && block[0] == "begin"
                && matches!(
                    block[1].as_str(),
                    "low" | "medium" | "high" | "amazing" | "all"
                )
                && matches!(block[3].as_str(), "yes" | "no"),
            "Invalid sky level header"
        );
        let kind = SkyKind::parse(&block[2]).context("Unknown sky level type")?;
        // Stock default.txt carries one ignored ADDITIVE block with an
        // older three-token trailer. It is not a drawable level.
        if kind == SkyKind::Additive && block.len() == 25 {
            continue;
        }
        let stride = match kind {
            SkyKind::Basic { .. } => 10,
            SkyKind::Multi { .. } => 18,
            _ => anyhow::bail!("Unsupported sky level type"),
        };
        ensure!(
            block.len() == 4 + 2 * stride + if stride == 18 { 3 } else { 0 },
            "Invalid sky level field count"
        );
        let map = |name: &str| -> Result<()> {
            ensure!(
                name == "none" || maps.get(name) == Some(&(16, 16, 0x7d)),
                "Sky TXT requires a 16x16 ARGB8888 dome map"
            );
            Ok(())
        };
        let cloud = |name: &str| -> Result<()> {
            ensure!(
                matches!(name, "flat" | "none") || maps.contains_key(name),
                "Sky TXT references a missing cloud"
            );
            Ok(())
        };
        for start in [4, 4 + stride] {
            let region = &block[start..start + stride];
            map(&region[0])?;
            if stride == 10 {
                if region[1] != "noise" {
                    map(&region[1])?;
                }
                cloud(&region[2])?;
            } else {
                map(&region[1])?;
                map(&region[2])?;
            }
            ensure!(
                region[3..]
                    .iter()
                    .all(|s| s.parse::<f32>().is_ok_and(f32::is_finite)),
                "Invalid numeric sky level field"
            );
        }
        for name in &block[4 + 2 * stride..] {
            cloud(name)?;
        }
    }
    let file = SkyFile::parse(text).context("Invalid sky TXT")?;
    ensure!(
        file.blocks.len() == levels && file.blocks.iter().any(|b| b.kind.builds_a_level()),
        "No usable sky levels"
    );
    Ok(file)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn fixture() -> [Vec<u8>; 3] {
        use crate::textures::TexturePixels;
        let cap = TexturePixels::new(16, 16, vec![127; 16 * 16 * 4], 1);
        let tint = TexturePixels::new(16, 2, vec![255; 16 * 2 * 4], 1);
        let fsh = crate::fsh_export::append_entries(
            b"SHPI\x10\0\0\0\0\0\0\0GIMX",
            [(b"st1a", &cap), (b"hzcl", &tint), (b"horz", &cap)],
        )
        .unwrap();
        let mut bin = vec![0; MAX_BIN];
        for (start, value) in [
            (0, 9),
            (SkyBin::TILE_COLS_AT, 1),
            (SkyBin::TILE_ROWS_AT, 1),
            (SkyBin::TRACK_A_AT, -1),
            (SkyBin::TRACK_B_AT, -1),
            (SkyBin::TRACK_C_AT, -1),
        ] {
            bin[start..start + 4].copy_from_slice(&i32::to_le_bytes(value));
        }
        for start in [SkyBin::RING_0_AT, SkyBin::RING_1_AT] {
            bin[start + 4..start + 8].copy_from_slice(&1000f32.to_le_bytes());
        }
        let region = "st1a\nnone\nflat\n1\n1\n0\n0\n90\n0\n0\n";
        let txt = format!("# fixture\nBEGIN\nHIGH\nbasic\nNO\n{region}{region}END\n");
        [fsh, bin, txt.into_bytes()]
    }

    pub(crate) fn write(root: &Path, id: &str, data: &[Vec<u8>; 3]) -> [PathBuf; 3] {
        let mut iter = data.iter();
        ["fsh", "bin", "txt"].map(|ext| {
            let path = root.join(sky_path(id, ext));
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, iter.next().unwrap()).unwrap();
            path
        })
    }

    pub(crate) fn circuit(
        root: &Path,
        original: Option<&[Vec<u8>; 3]>,
    ) -> (PathBuf, crate::document::Document) {
        use crate::document::tests::{circuit_template, reopen_circuit};
        let template = tempfile::tempdir().unwrap();
        circuit_template(template.path());
        if let Some(bytes) = original {
            write(template.path(), "coastal", bytes);
        } else {
            for ext in crate::circuit::SKY_EXTENSIONS {
                fs::remove_file(template.path().join(sky_path("coastal", ext))).unwrap();
            }
        }
        let mut route = crate::circuit::tests::oval();
        route.id = "test_oval".to_owned();
        let package =
            crate::circuit::generate(&route, template.path(), "coastal", root, &[]).unwrap();
        let doc = reopen_circuit(&package, &route.id);
        (package, doc)
    }
    #[test]
    fn environment_edits_follow_the_effective_sky_and_shared_history() {
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let (fsh, bin, txt) = crate::sky_builder::build(Default::default()).unwrap();
        let original = [fsh, bin, txt];
        let (_, mut doc) = circuit(source.path(), Some(&original));
        let patch = |x: i32| serde_json::from_value(json!({"sun_offset":[x,30]})).unwrap();
        let digest = |doc: &crate::document::Document| {
            doc.sky_snapshot().info()["resources"]["geometry"]["sha256"].clone()
        };
        let initial = digest(&doc);
        assert!(doc.set_environment(patch(20)).unwrap());
        let inherited = digest(&doc);
        assert_ne!(inherited, initial);
        let [a, b, c] = original.clone();
        doc.set_sky(Selection::Replace(Arc::new(
            SkyGroup::new(a, b, c).unwrap(),
        )))
        .unwrap();
        assert_eq!(digest(&doc), initial);
        assert!(doc.set_environment(patch(40)).unwrap());
        assert!(!doc.set_environment(patch(40)).unwrap());
        let edited = digest(&doc);
        assert_ne!(edited, initial);
        doc.undo();
        assert_eq!(digest(&doc), initial);
        doc.redo();
        assert_eq!(digest(&doc), edited);
        let staged = doc.stage_track(output.path()).unwrap();
        let reopened = crate::document::tests::reopen_circuit(&staged, "test_oval");
        assert_eq!(digest(&reopened), edited);
        assert_eq!(reopened.environment_context()["sun_offset"][0], 40.0);
        doc.set_sky(Selection::Cleared).unwrap();
        let revision = doc.revision();
        assert!(doc.set_environment(patch(60)).is_err());
        assert_eq!(doc.revision(), revision);
        assert_eq!(doc.environment_context()["supported"], false);
        let cleared = doc.stage_track(output.path()).unwrap();
        assert!(!cleared.join(sky_path("test_oval", "bin")).exists());
        doc.set_sky(Selection::Inherit).unwrap();
        assert_eq!(digest(&doc), inherited);
        let staged = doc.stage_track(output.path()).unwrap();
        assert_eq!(
            digest(&crate::document::tests::reopen_circuit(
                &staged,
                "test_oval"
            )),
            inherited
        );
    }

    #[test]
    fn installed_sky_keeps_aliases_and_reset_restores_the_original_triple() {
        use crate::{document::tests::reopen_circuit, enhanced_export};
        let original = fixture();
        let mut modified = original.clone();
        modified[2].extend_from_slice(b"# alternate\n");
        let source = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let install = tempfile::tempdir().unwrap();
        let (_, doc) = circuit(source.path(), Some(&original));
        let staged = doc.stage_track(output.path()).unwrap();
        let package = install.path().join("CustomTracks/test_oval");
        fs::create_dir_all(&package).unwrap();
        enhanced_export::write_directory(
            &staged,
            "test_oval",
            &enhanced_export::Metadata::for_id("test_oval"),
            &package,
        )
        .unwrap();
        let manifest_path = package.join("manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let keys = ["sky_textures", "sky_geometry", "sky_config"];
        let aliases = ["paint.fsh", "shape.bin", "layers.txt"];
        for ((key, alias), bytes) in keys.into_iter().zip(aliases).zip(&original) {
            let from = manifest["resources"][key].as_str().unwrap();
            assert_eq!(fs::read(package.join(from)).unwrap(), *bytes);
            fs::rename(package.join(from), package.join(alias)).unwrap();
            manifest["resources"][key] = json!(alias);
        }
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        fs::write(&manifest_path, &manifest_bytes).unwrap();
        let mut reopened = reopen_circuit(install.path(), "test_oval");
        let initial = reopened.sky_snapshot().info();
        assert_eq!(initial["state"], "inherited", "{initial:#}");
        let [a, b, c] = modified.clone();
        let replacement = Selection::Replace(Arc::new(SkyGroup::new(a, b, c).unwrap()));
        let mut duplicate = manifest.clone();
        duplicate["resources"]["sky_textures"] = duplicate["resources"]["textures"].clone();
        assert!(
            enhanced_export::Manifest::parse(&duplicate.to_string())
                .unwrap()
                .with_sky(&replacement)
                .is_err()
        );
        for (next, expected) in [
            (replacement, Some(&modified)),
            (Selection::Cleared, None),
            (Selection::Inherit, Some(&original)),
        ] {
            assert!(reopened.set_sky(next).unwrap());
            let exported = reopened
                .export_enhanced_package(output.path(), &reopened.package_metadata().unwrap())
                .unwrap();
            let entries = enhanced_export::tests::unzip(&fs::read(exported.archive).unwrap());
            for (i, key) in keys.iter().enumerate() {
                let name = aliases[i];
                let path = format!("CustomTracks/test_oval/{name}");
                assert_eq!(
                    exported.manifest["resources"][key].as_str(),
                    expected.map(|_| name)
                );
                assert_eq!(
                    entries.iter().find(|(p, _)| p == &path).map(|(_, b)| b),
                    expected.map(|e| &e[i])
                );
                assert_eq!(fs::read(package.join(name)).unwrap(), original[i]);
            }
        }
        assert_eq!(
            reopened.sky_snapshot().info()["resources"],
            initial["resources"]
        );
        assert_eq!(fs::read(manifest_path).unwrap(), manifest_bytes);
    }

    #[test]
    fn bounded_structural_checks_reject_bad_inputs() {
        let [fsh, bin, txt] = fixture();
        let assemble =
            |a: &[u8], b: &[u8], c: &[u8]| SkyGroup::new(a.to_vec(), b.to_vec(), c.to_vec());
        assert!(assemble(&fsh, &bin, &txt).is_ok());
        assert!(assemble(&fsh[..fsh.len() - 1], &bin, &txt).is_err());
        let mut broken = fsh.clone();
        broken[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(assemble(&broken, &bin, &txt).is_err());
        let mut broken = fsh.clone();
        let width = u32::from_le_bytes(fsh[20..24].try_into().unwrap()) as usize + 4;
        broken[width..width + 2].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(assemble(&broken, &bin, &txt).is_err());
        assert!(assemble(&fsh, &bin[..3544], &txt).is_err());
        let mut broken = bin.clone();
        broken[SkyBin::SEGMENTS_AT] = 1;
        assert!(assemble(&fsh, &broken, &txt).is_err());
        let mut broken = bin.clone();
        broken[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(assemble(&fsh, &broken, &txt).is_err());
        let text = std::str::from_utf8(&txt).unwrap();
        for bad in [
            text.replace("END", ""),
            text.replace("st1a", "lost"),
            text.replace("90", "NaN"),
            text.replace("st1a", "あ"),
            text.replace("90", "bogus"),
            "#".repeat(MAX_TXT + 1),
        ] {
            assert!(assemble(&fsh, &bin, bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn local_paths_are_absolute_regular_bounded_files_with_the_right_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.PNG");
        fs::write(&path, b"1234").unwrap();
        assert_eq!(read_local(&path, "png", 4).unwrap(), b"1234");
        assert!(read_local(&path, "png", 3).is_err());
        assert!(read_local(&path, "txt", 4).is_err());
        assert!(read_local(Path::new("test.PNG"), "png", 4).is_err());
        let path = dir.path().join("dir.png");
        fs::create_dir(&path).unwrap();
        assert!(read_local(&path, "png", 4).is_err());
    }

    #[test]
    #[ignore = "read-only check of an external GameData/Track/Sky fixture directory"]
    fn verify_stock_sky_triples() {
        let dir = PathBuf::from(std::env::var_os("NFS5_SKY_DIR").expect("NFS5_SKY_DIR"));
        let mut count = 0;
        for fsh in fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("fsh")))
        {
            let bin = fsh.with_extension("bin");
            let txt = fsh.with_extension("txt");
            if bin.is_file() && txt.is_file() {
                SkyGroup::from_files(&fsh, &bin, &txt).unwrap_or_else(|e| {
                    panic!("{}: {e:#}", fsh.file_name().unwrap().to_string_lossy())
                });
                count += 1;
            }
        }
        eprintln!("Verified {count} local complete sky groups");
        assert!(count > 0);
    }
}
