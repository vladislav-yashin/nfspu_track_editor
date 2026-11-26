use crate::{
    crp_export::{NewPart, floats, primitive_parts, sort_parts},
    import::Installation,
};
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use nfs_assets::{GamePaths, track::TrackAssets};
use nfs_formats::{
    ais::RacingLine,
    career::{TRACK_RECORD_SIZE, parse_track_table},
    crp::{Crp, Primitive, prim_type, tags},
    edg::EdgeFile,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SLICE_SPACING: f32 = 6.0;
const MAX_POINTS: usize = 8_192;
pub const ROAD_TAG: [u8; 4] = *b"RGEN";
pub const ROAD_DRAW_FLAGS: u16 = 0x0007;

#[derive(Deserialize, Serialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub struct Circuit {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// Route in forward driving order. The last point joins the first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub centerline: Vec<[f32; 3]>,
    /// Paired left and right road-edge points in forward driving order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub road_edges: Vec<[[f32; 3]; 2]>,
    /// Use placed GLBs as the visual road in the final staged circuit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_imported_road: bool,
}

#[derive(Clone, Copy)]
struct Slice {
    center: Vec3,
    forward: Vec3,
    right: Vec3,
    up: Vec3,
    left_edge: Vec3,
    right_edge: Vec3,
}

impl Slice {
    fn half_width(self) -> f32 {
        self.left_edge.distance(self.right_edge) * 0.5
    }
}

impl Circuit {
    pub fn read(path: &Path) -> Result<Self> {
        use std::io::Read;
        let mut json = Vec::new();
        fs::File::open(path)?
            .take(1024 * 1024 + 1)
            .read_to_end(&mut json)?;
        ensure!(json.len() <= 1024 * 1024, "Route manifest exceeds 1 MiB");
        serde_json::from_slice(&json).context("Invalid circuit JSON")
    }

    fn slices(&self) -> Result<Vec<Slice>> {
        ensure!(
            (1..=19).contains(&self.id.len())
                && self.id.as_bytes()[0].is_ascii_lowercase()
                && self
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "Track ID must start with a lowercase letter and contain up to 19 lowercase letters, digits or underscores"
        );
        let measured = !self.road_edges.is_empty();
        ensure!(
            if measured {
                self.width.is_none() && self.centerline.is_empty()
            } else {
                self.width
                    .is_some_and(|width| (8.0..=24.0).contains(&width))
            },
            "Provide road_edges or centerline with an 8–24 metre width"
        );
        let mut sections: Vec<[Vec3; 2]> = if measured {
            self.road_edges
                .iter()
                .map(|edges| edges.map(Vec3::from))
                .collect()
        } else {
            self.centerline
                .iter()
                .map(|&center| [Vec3::from(center); 2])
                .collect()
        };
        ensure!(
            (3..=MAX_POINTS).contains(&sections.len()),
            "Provide 3–8192 route points"
        );
        if sections.first() == sections.last() {
            sections.pop();
        }
        ensure!(
            sections.len() >= 3,
            "A circuit needs at least three distinct points"
        );
        ensure!(
            sections
                .iter()
                .flatten()
                .all(|p| p.is_finite() && p.abs().max_element() <= 20_000.0),
            "Route points must be finite and within 20 km of the origin"
        );
        if measured {
            ensure!(
                sections.iter().all(|[left, right]| {
                    let span = *right - *left;
                    let horizontal = planar(span).length();
                    (8.0..=24.0).contains(&horizontal) && span.y.abs() <= horizontal * 0.5
                }),
                "Road edges must be 8–24 metres apart with cross slopes at most 50%"
            );
        }
        sections.push(sections[0]);
        let points: Vec<_> = sections
            .iter()
            .map(|[left, right]| left.midpoint(*right))
            .collect();
        let mut distances = vec![0.0];
        for pair in points.windows(2) {
            let delta = pair[1] - pair[0];
            let horizontal = planar(delta).length();
            ensure!(
                horizontal >= 0.1 && delta.y.abs() <= horizontal * 0.5,
                "Route points must be at least 0.1 m apart and grades at most 50%"
            );
            distances.push(distances.last().unwrap() + delta.length());
        }
        let length = *distances.last().unwrap();
        ensure!(
            (120.0..=24_000.0).contains(&length),
            "Circuit length must be 120–24000 metres"
        );
        let count = (length / SLICE_SPACING).round() as usize;
        let step = length / count as f32;
        let mut segment = 0;
        let samples: Vec<_> = (0..count)
            .map(|i| {
                let distance = i as f32 * step;
                while distances[segment + 1] < distance {
                    segment += 1;
                }
                let t =
                    (distance - distances[segment]) / (distances[segment + 1] - distances[segment]);
                std::array::from_fn(|edge| {
                    sections[segment][edge].lerp(sections[segment + 1][edge], t)
                })
            })
            .collect();
        let positions: Vec<_> = samples
            .iter()
            .map(|[left, right]| left.midpoint(*right))
            .collect();
        let mut slices = Vec::with_capacity(count);
        for i in 0..count {
            let center = positions[i];
            let previous = positions[(i + count - 1) % count];
            let next = positions[(i + 1) % count];
            let incoming = (center - previous).normalize_or_zero();
            let outgoing = (next - center).normalize_or_zero();
            ensure!(
                incoming.dot(outgoing) > 0.5,
                "Route turns too sharply at slice {i}"
            );
            let forward = (incoming + outgoing).normalize();
            let lateral = Vec3::Y.cross(forward).normalize();
            let [left_edge, right_edge] = if let Some(width) = self.width {
                [
                    center - lateral * width * 0.5,
                    center + lateral * width * 0.5,
                ]
            } else {
                samples[i]
            };
            let span = right_edge - left_edge;
            ensure!(
                lateral.dot(span) >= 5.0,
                "Road edges are crossed or misaligned at slice {i}"
            );
            let up = forward.cross(span).normalize();
            slices.push(Slice {
                center,
                forward,
                right: up.cross(forward),
                up,
                left_edge,
                right_edge,
            });
        }
        validate_ribbon(&slices)?;
        Ok(slices)
    }
}

fn planar(p: Vec3) -> Vec2 {
    Vec2::new(p.x, p.z)
}

fn validate_ribbon(slices: &[Slice]) -> Result<()> {
    let count = slices.len();
    let lanes: Vec<_> = (0..3)
        .into_iter()
        .flat_map(|lane| {
            (0..count).map(move |i| {
                let position = |s: Slice| planar([s.left_edge, s.center, s.right_edge][lane]);
                let a = position(slices[i]);
                let b = position(slices[(i + 1) % count]);
                (i, a, b, a.min(b), a.max(b))
            })
        })
        .collect();
    for (index, &(i, a, b, min, max)) in lanes.iter().enumerate() {
        ensure!(
            planar(slices[i].forward).dot(b - a) > 0.1,
            "Road folds over at slice {i}. Smooth the bend or reduce road width"
        );
        for (other_index, &(j, c, d, other_min, other_max)) in lanes[..index].iter().enumerate() {
            let adjacent = i.abs_diff(j) == 1 || i.abs_diff(j) == count - 1;
            if (adjacent && index / count == other_index / count)
                || min.cmpgt(other_max).any()
                || other_min.cmpgt(max).any()
            {
                continue;
            }
            let on_same_side =
                |p: Vec2, q: Vec2, r, s| (q - p).perp_dot(r - p) * (q - p).perp_dot(s - p) > 0.0;
            ensure!(
                on_same_side(a, b, c, d) || on_same_side(c, d, a, b),
                "Road overlaps between slices {i} and {j}"
            );
        }
    }
    Ok(())
}

const TRACK_DIR: &str = "GameData/Track";
pub const TRACK_TABLE: &str = "FEData/Data/nfs5.trk";
pub const EXTRA_FILES: &[&str] = &[".map", ".env"];
pub const SKY_EXTENSIONS: &[&str] = &["bin", "fsh", "txt"];

pub fn marker(id: &str) -> PathBuf {
    Path::new(TRACK_DIR).join(format!("{id}.circuit.json"))
}

pub fn open_package(root: &Path) -> Result<(Installation, String)> {
    let installation = Installation::discover(root)?;
    let mut generated = installation
        .tracks
        .iter()
        .filter(|track| installation.root.join(marker(&track.id)).is_file());
    let id = generated
        .next()
        .context("Folder contains no generated circuit")?
        .id
        .clone();
    ensure!(
        generated.next().is_none(),
        "Select a staged folder containing one generated circuit"
    );
    Ok((installation, id))
}

pub fn line_path(id: &str, backwards: bool) -> PathBuf {
    Path::new(TRACK_DIR)
        .join("racer/work")
        .join(format!("{id}{}.lsp", u8::from(backwards)))
}

pub fn sky_path(id: &str, extension: &str) -> PathBuf {
    Path::new(TRACK_DIR)
        .join("Sky")
        .join(format!("{id}.{extension}"))
}

pub fn generate(circuit: &Circuit, root: &Path, template: &str, parent: &Path) -> Result<PathBuf> {
    let slices = circuit.slices()?;
    let source = Installation::discover(root)?;
    let parent = parent
        .canonicalize()
        .context("Cannot open staging directory")?;
    ensure!(
        !parent.starts_with(&source.root),
        "Choose a staging directory outside the source installation"
    );
    let assets = GamePaths {
        root: source.root.clone(),
    };
    let id = &circuit.id;
    ensure!(
        !TrackAssets::list(&assets)
            .iter()
            .any(|current| current.eq_ignore_ascii_case(id)),
        "The installation already has a track named {id}"
    );
    let template_file = source
        .tracks
        .iter()
        .find(|file| file.id == template)
        .context("Choose an installed material and environment source")?;
    let source_dir = source.root.join(
        template_file
            .geometry
            .parent()
            .context("Invalid resource directory")?,
    );
    let template_env = GamePaths::find_file(&source_dir, &format!("{template}.env"))
        .context("Source environment is missing")?;
    let scratch = tempfile::Builder::new()
        .prefix(".circuit-pending-")
        .tempdir_in(&parent)?;
    let table = track_table(
        &fs::read(source.root.join(TRACK_TABLE))
            .context("Cannot read the source track catalogue")?,
        id,
    )?;
    let table_path = scratch.path().join(TRACK_TABLE);
    fs::create_dir_all(
        table_path
            .parent()
            .context("Invalid track catalogue path")?,
    )?;
    fs::write(table_path, table)?;
    let track_dir = scratch.path().join(TRACK_DIR);
    fs::create_dir_all(track_dir.join("racer/work"))?;
    let geom = road_crp(
        &fs::read(source.root.join(&template_file.geometry))?,
        &slices,
    )?;
    fs::write(track_dir.join(format!("{id}.crp")), geom)?;
    fs::copy(
        source.root.join(&template_file.fsh),
        track_dir.join(format!("{id}.fsh")),
    )?;
    fs::copy(template_env, track_dir.join(format!("{id}.env")))?;
    let source_sky = source_dir.join("Sky");
    for extension in SKY_EXTENSIONS {
        if let Some(file) = GamePaths::find_file(&source_sky, &format!("{template}.{extension}"))
            .or_else(|| GamePaths::find_file(&source_sky, &format!("default.{extension}")))
        {
            let path = scratch.path().join(sky_path(id, extension));
            fs::create_dir_all(track_dir.join("Sky"))?;
            fs::copy(file, path)?;
        }
    }
    let map = "[header]\ncount=0\ntint=1,1,1,1\nambient=1,0.5,0.5,0.5\n";
    fs::write(track_dir.join(format!("{id}.map")), map)?;
    let first = slices[0];
    let Vec3 { x, y, z } = first.center - first.forward * 6.0 + Vec3::Y * 5.0;
    let camera = format!(
        "CAMERA_ELEMENT 4\n{x} {y} {z}\n1 0 0 0 1 0 0 0 1\n0 0 1\n1 1 12 0 1 3 1 37.5 0.6\n0 0 0\nCircuit camera\n"
    );
    fs::write(track_dir.join(format!("{id}_cameras.scn")), camera)?;
    for suffix in ["_fstart.scn", "_bstart.scn"] {
        fs::write(track_dir.join(format!("{id}{suffix}")), b"")?;
    }
    let mut edg = 29087u32.to_le_bytes().to_vec();
    for i in 0..slices.len() {
        let a = slices[i];
        let b = slices[(i + 1) % slices.len()];
        for (p, q) in [(a.right_edge, b.right_edge), (b.left_edge, a.left_edge)] {
            edg.extend(0x10u32.to_le_bytes());
            edg.extend(floats(p.to_array().into_iter().chain(q.to_array())));
        }
    }
    ensure!(
        EdgeFile::parse(&edg)?.segments.len() == 2 * slices.len(),
        "Invalid generated barriers"
    );
    fs::write(track_dir.join(format!("{id}.edg")), edg)?;
    let mut lsp = 1u32.to_le_bytes().to_vec();
    lsp.extend(floats(
        slices
            .iter()
            .flat_map(|slice| [slice.center.x, slice.center.z]),
    ));
    ensure!(
        RacingLine::parse(&lsp)?.points.len() == slices.len(),
        "Invalid generated racing line"
    );
    for backwards in [false, true] {
        // The runtime indexes both files by the original slice ID, including in reverse.
        fs::write(scratch.path().join(line_path(id, backwards)), &lsp)?;
    }
    fs::write(
        scratch.path().join(marker(id)),
        serde_json::to_vec(circuit)?,
    )?;
    let generated = Installation::discover(scratch.path())?.load(id)?;
    ensure!(
        generated
            .geometry
            .world
            .iter()
            .any(|article| article.collides && !article.meshes().is_empty()),
        "Generated track has no collidable road geometry"
    );
    let published = parent.join(format!("track-{id}-{}", uuid::Uuid::new_v4()));
    fs::rename(scratch.path(), &published).context("Cannot publish circuit")?;
    Ok(published)
}

fn track_table(source: &[u8], id: &str) -> Result<Vec<u8>> {
    let entries = parse_track_table(source)?;
    ensure!(
        !entries
            .iter()
            .any(|entry| entry.file.eq_ignore_ascii_case(id)),
        "The source track catalogue already includes {id}"
    );
    let reference = entries
        .iter()
        .position(|entry| entry.circuit && entry.lock_mode == 0)
        .context("The source track catalogue has no unlocked circuit")?;
    let number = (1..=i16::MAX as u32)
        .find(|number| !entries.iter().any(|entry| entry.id == *number))
        .context("No free race catalogue ID")?;
    let mut entry = source[reference * TRACK_RECORD_SIZE..][..TRACK_RECORD_SIZE].to_vec();
    entry[0..4].copy_from_slice(&number.to_le_bytes());
    entry[0x08..0x30].fill(0);
    entry[0x08..0x08 + id.len()].copy_from_slice(id.as_bytes());
    entry[0x30..0x44].fill(0);
    let display = id.replace('_', " ");
    entry[0x30..0x30 + display.len()].copy_from_slice(display.as_bytes());
    entry[0x1ae..].fill(0);
    let mut output = source.to_vec();
    output.extend(entry);
    ensure!(
        parse_track_table(&output)?
            .last()
            .is_some_and(|entry| entry.file == id && entry.circuit),
        "Generated circuit could not be registered"
    );
    Ok(output)
}

fn road_crp(template: &[u8], slices: &[Slice]) -> Result<Vec<u8>> {
    let source = nfs_formats::refpack::maybe_decompress(template)?;
    let crp = Crp::parse(&source)?;
    let materials = crp.materials(&source)?;
    let road = materials
        .iter()
        .position(|m| {
            m.class == 4
                && m.flags & 0xF == 1
                && m.render_method == "Opaque"
                && m.texture.iter().all(u8::is_ascii_graphic)
        })
        .context("Source track has no opaque asphalt material")?;
    let mut levels = Vec::new();
    for entry in crp.level.iter().filter(|e| e.is_level(tags::RMTH)) {
        levels.push(
            NewPart::level(tags::RMTH, crp.entry_data(&source, entry)?.to_vec())
                .with_metadata(entry.kind_byte(), entry.b()),
        );
    }
    let mut simd = Vec::new();
    for (i, slice) in slices.iter().enumerate() {
        simd.extend(u32::try_from(i)?.to_le_bytes());
        simd.extend(floats(
            [slice.center, slice.up, slice.forward, slice.right]
                .into_iter()
                .flat_map(|value| value.to_array()),
        ));
        simd.extend([3u32, 1, 1].into_iter().flat_map(u32::to_le_bytes));
        simd.extend(floats([slice.half_width(); 4]));
    }
    levels.push(NewPart::level(b"SimD", simd).with_metadata(0xea, u32::try_from(slices.len())?));
    levels.push(
        NewPart::level(b"SimT", u32::try_from(slices.len())?.to_le_bytes().to_vec())
            .with_metadata(0xea, 1),
    );
    let mut material_parts = Vec::new();
    for entry in &crp.material_entries {
        let tag = if entry.is_part(tags::MT) {
            tags::MT
        } else {
            tags::SN
        };
        material_parts.push(
            NewPart::part(
                tag,
                entry.part_index(),
                entry.b(),
                crp.entry_data(&source, entry)?.to_vec(),
            )
            .with_metadata(entry.kind_byte(), entry.b()),
        );
    }
    let mut articles = Vec::new();
    for start in (0..slices.len()).step_by(24) {
        let end = (start + 24).min(slices.len());
        let mut primitives = Vec::new();
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for i in start..end {
            let a = slices[i];
            let b = slices[(i + 1) % slices.len()];
            let corners = [a.left_edge, b.left_edge, a.right_edge, b.right_edge];
            for point in corners {
                min = min.min(point);
                max = max.max(point);
            }
            let center = (a.center + b.center) * 0.5;
            primitives.push(Primitive {
                lod: 0,
                prim_type: prim_type::STRIP,
                // Static road parts enter the renderer's near list.
                flags: 0x0202,
                material: u16::try_from(road)?,
                key_hi: 0x8000,
                sphere: [
                    center.x,
                    center.y,
                    center.z,
                    a.half_width().max(b.half_width()) + SLICE_SPACING,
                ],
                positions: corners.map(|p| p.to_array()).to_vec(),
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
                normals: [a.up, b.up, a.up, b.up].map(|p| p.to_array()).to_vec(),
                colors: vec![0xffff_ffff; 4],
                // CRP fronts are clockwise as seen from above.
                vertex_indices: vec![0, 2, 1, 3],
                uv_indices: vec![0, 2, 1, 3],
                vt_first: 0,
            });
        }
        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&0x40u32.to_le_bytes());
        base[12..16].copy_from_slice(&1u32.to_le_bytes());
        base[16..20].copy_from_slice(&1u32.to_le_bytes());
        let center = (min + max) * 0.5;
        base[20..68].copy_from_slice(&floats(
            [min, max, center]
                .into_iter()
                .flat_map(|value| value.to_array())
                .chain([1.0, max.distance(center), 1.0]),
        ));
        base[100..104].copy_from_slice(&1u32.to_le_bytes());
        base[68..72].copy_from_slice(&ROAD_TAG);
        base[106..108].copy_from_slice(&0xfffu16.to_le_bytes());
        base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, format!("Road {start}\0").into_bytes()),
        ];
        parts.extend(primitive_parts(&primitives)?);
        sort_parts(&mut parts[2..]);
        articles.push(parts);
    }
    let mut offset = 16 + (articles.len() + levels.len() + material_parts.len()) * 16;
    let mut output = vec![0; offset + articles.iter().map(Vec::len).sum::<usize>() * 16];
    output[..4].copy_from_slice(b"karT");
    output[4..8].copy_from_slice(&((u32::try_from(articles.len())? << 5) | 26).to_le_bytes());
    output[8..12]
        .copy_from_slice(&u32::try_from(levels.len() + material_parts.len())?.to_le_bytes());
    output[12..16].copy_from_slice(&1u32.to_le_bytes());
    let mut entry = 16;
    for parts in articles {
        output[entry..entry + 4].copy_from_slice(b"itrA");
        output[entry + 4..entry + 8].copy_from_slice(&26u32.to_le_bytes());
        output[entry + 8..entry + 12].copy_from_slice(&u32::try_from(parts.len())?.to_le_bytes());
        output[entry + 12..entry + 16]
            .copy_from_slice(&u32::try_from((offset - entry) / 16)?.to_le_bytes());
        for part in parts {
            part.write(&mut output, offset)?;
            offset += 16;
        }
        entry += 16;
    }
    for part in levels.into_iter().chain(material_parts) {
        part.write(&mut output, entry)?;
        entry += 16;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_edges_preserve_banking_and_section_width() {
        let edges: Vec<_> = (0..96)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 96.0;
                let (sin, cos) = angle.sin_cos();
                let outer = 108.0 + cos;
                [
                    [94.0 * cos, 1.0, 94.0 * sin],
                    [outer * cos, 3.0, outer * sin],
                ]
            })
            .collect();
        let mut route = Circuit {
            id: "measured".to_owned(),
            width: None,
            centerline: Vec::new(),
            road_edges: edges,
            use_imported_road: false,
        };
        let slices = route.slices().unwrap();
        assert_eq!(slices[0].left_edge, Vec3::new(94.0, 1.0, 0.0));
        assert_eq!(slices[0].right_edge, Vec3::new(109.0, 3.0, 0.0));
        assert_eq!(slices[0].center.y, 2.0);
        assert!(slices[0].up.x < -0.1);
        let last = &slices[slices.len() / 2];
        assert!(last.half_width() < slices[0].half_width() - 0.5);
        route.road_edges[0].swap(0, 1);
        assert!(route.slices().is_err());
    }

    #[test]
    fn closed_loop_is_sampled_around_the_seam() {
        let centerline: Vec<_> = (0..=96)
            .map(|i| {
                let angle = std::f32::consts::TAU * (i % 96) as f32 / 96.0;
                [100.0 * angle.cos(), 0.0, 100.0 * angle.sin()]
            })
            .collect();
        let mut circuit = Circuit {
            id: "test_loop".to_owned(),
            width: Some(12.0),
            road_edges: Vec::new(),
            use_imported_road: false,
            centerline,
        };
        let slices = circuit.slices().unwrap();
        assert_eq!(slices.len(), 105);
        assert!((slices[0].center.distance(slices[104].center) - 6.0).abs() < 0.1);
        circuit.id = "../test_loop".to_owned();
        assert!(circuit.slices().is_err());
    }

    #[test]
    fn wide_hairpin_and_intersection_are_rejected() {
        let route = |width, angle_factor: f32| Circuit {
            id: "test_loop".to_owned(),
            width: Some(width),
            road_edges: Vec::new(),
            use_imported_road: false,
            centerline: (0..192)
                .map(|i| {
                    let angle = std::f32::consts::TAU * i as f32 / 192.0;
                    [
                        100.0 * angle.cos(),
                        0.0,
                        30.0 * (angle * angle_factor).sin(),
                    ]
                })
                .collect(),
        };
        assert!(route(24.0, 1.0).slices().is_err());
        let error = route(8.0, 2.0).slices().err().unwrap().to_string();
        assert!(error.contains("overlaps"), "{error}");
    }
}
