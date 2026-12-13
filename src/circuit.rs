use crate::{
    circuit_gameplay::{Gameplay, GameplayError, PreparedGameplay},
    circuit_registration::{self as registration, Target},
    crp_export::{NewPart, floats, primitive_parts, sort_parts, surface_materials, write_circuit},
    import::{Installation, package_track_path},
    stream_binding::SourceBindings,
};
use anyhow::{Context, Result, ensure};
use glam::{Vec2, Vec3};
use nfs_assets::{GamePaths, track::TrackAssets};
use nfs_formats::crp::{Crp, Primitive, prim_type, tags};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

const SLICE_SPACING: f32 = 6.0;
const MAX_POINTS: usize = 8_192;
const LEGACY_ROAD_TAG: [u8; 4] = *b"RGEN";
pub const ROAD_FLAGS: u32 = 0x10610;
const ROAD_NAME: &str = "Road ";
pub const VISUAL_FLAGS: u32 = 0x10650;
pub const ROAD_DRAW_FLAGS: u16 = 0x0007;

pub fn is_generated_road(name: &str, tag: u32) -> bool {
    tag == u32::from_le_bytes(LEGACY_ROAD_TAG)
        || (tag == 0
            && name
                .strip_prefix(ROAD_NAME)
                .is_some_and(|start| start.parse::<usize>().is_ok()))
}

#[derive(Clone, Deserialize, Serialize, rmcp::schemars::JsonSchema)]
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
    #[serde(flatten)]
    pub gameplay: Gameplay,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Slice {
    pub center: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub left_edge: Vec3,
    pub right_edge: Vec3,
}

impl Slice {
    pub(crate) fn half_width(self) -> f32 {
        self.left_edge.distance(self.right_edge) * 0.5
    }
}

/// Generated road data for a route, prepared without a document or package.
pub(crate) struct PreparedRoad {
    id: String,
    pub slices: Vec<Slice>,
    pub gameplay: PreparedGameplay,
    pub map: &'static [u8],
}

impl PreparedRoad {
    /// Builds the road-only CRP from the source materials. The caller handles
    /// any existing scene articles and chooses how to present the road.
    pub(crate) fn geometry(&self, template: &[u8]) -> Result<Vec<u8>> {
        road_crp(
            template,
            &self.slices,
            &self.id,
            &self.gameplay.surfaces,
            self.gameplay.start_slice,
        )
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

    pub(crate) fn slices(&self) -> Result<Vec<Slice>> {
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

    pub(crate) fn prepare_gameplay(&self) -> Result<PreparedGameplay> {
        let slices = self.slices()?;
        self.gameplay.prepare(&slices)
    }

    pub(crate) fn prepare_road(&self) -> Result<PreparedRoad> {
        self.prepare_road_for_slices(self.slices()?)
    }

    pub(crate) fn prepare_road_for_slices(&self, slices: Vec<Slice>) -> Result<PreparedRoad> {
        let gameplay = self.gameplay.prepare(&slices)?;
        Ok(PreparedRoad {
            id: self.id.clone(),
            slices,
            gameplay,
            map: b"[header]\ncount=0\ntint=1,1,1,1\nambient=1,0.5,0.5,0.5\n",
        })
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
        .filter(|track| installation.root.join(track.marker()).is_file());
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

pub fn generate(
    circuit: &Circuit,
    root: &Path,
    template: &str,
    parent: &Path,
    targets: &[Target],
) -> Result<PathBuf> {
    let source = Installation::discover(root)?;
    let parent = parent
        .canonicalize()
        .context("Cannot open staging directory")?;
    ensure!(
        !parent.starts_with(&source.root),
        "Choose a staging directory outside the source installation"
    );
    let scratch = prepare_generation(circuit, &source, template, &parent, Some(targets))?;
    let published = parent.join(format!("track-{}-{}", circuit.id, uuid::Uuid::new_v4()));
    crate::file_transaction::publish_snapshot(scratch.path(), &published)
        .context("Cannot publish circuit")?;
    Ok(published)
}

pub struct InstalledCircuit {
    pub directory: PathBuf,
    pub loader_installed: bool,
    pub circuit_race_type: bool,
}

pub fn install(
    circuit: &Circuit,
    source: &Installation,
    template: &str,
) -> Result<InstalledCircuit> {
    use crate::{enhanced_export, track_loader};
    track_loader::require_enhanced(&source.root)?;
    let id = &circuit.id;
    let mut metadata = enhanced_export::Metadata::for_id(id);
    enhanced_export::validate(id, &metadata)?;
    let identity = crate::validation::validate_stock_identity(id, &metadata.name, &source.root);
    ensure!(
        identity.publishable,
        "Cannot check the stock track catalogue: {}",
        identity
            .diagnostics
            .iter()
            .map(|finding| finding.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    );
    ensure!(
        !identity
            .diagnostics
            .iter()
            .any(|finding| finding.code == "registration_duplicate_track_file"),
        "The stock track catalogue already includes {id}"
    );

    let scratch = prepare_generation(circuit, source, template, &std::env::temp_dir(), None)?;
    let custom = track_loader::custom_root(&source.root)?;
    let destination = custom.join(id);
    ensure!(
        !fs::read_dir(&custom)?
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().eq_ignore_ascii_case(id.as_str())),
        "A Track Loader package folder already exists at {}",
        destination.display()
    );
    // Keep the unpublished manifest out of CustomTracks and rename on the same volume.
    let pending = tempfile::Builder::new()
        .prefix(".track-loader-pending-")
        .tempdir_in(&source.root)
        .with_context(|| {
            format!(
                "Cannot write to the game folder {}. Select a writable copy of the game.",
                source.root.display()
            )
        })?;
    let route = marker(id);
    let filename = route
        .file_name()
        .context("Invalid circuit route filename")?;
    fs::copy(scratch.path().join(&route), pending.path().join(filename))?;
    let loader_installed = track_loader::ensure_loader(&source.root)?;
    let circuit_race_type = track_loader::supports_track_type(&source.root);
    if circuit_race_type {
        metadata.track_type = Some(enhanced_export::TrackType::Circuit);
    }
    enhanced_export::write_directory(scratch.path(), id, &metadata, pending.path())?;
    crate::file_transaction::publish_snapshot(pending.path(), &destination)
        .with_context(|| format!("Cannot install circuit at {}", destination.display()))?;
    Ok(InstalledCircuit {
        directory: destination,
        loader_installed,
        circuit_race_type,
    })
}

fn prepare_generation(
    circuit: &Circuit,
    source: &Installation,
    template: &str,
    parent: &Path,
    targets: Option<&[Target]>,
) -> Result<tempfile::TempDir> {
    let road = circuit.prepare_road()?;
    let slices = &road.slices;
    let gameplay = &road.gameplay;
    let assets = GamePaths {
        root: source.root.clone(),
    };
    let id = &circuit.id;
    ensure!(
        !source
            .tracks
            .iter()
            .any(|track| track.id.eq_ignore_ascii_case(id))
            && !TrackAssets::list(&assets)
                .iter()
                .any(|current| current.eq_ignore_ascii_case(id)),
        "The installation already has a track named {id}"
    );
    let template_file = source
        .tracks
        .iter()
        .find(|file| file.id.eq_ignore_ascii_case(template))
        .context("Choose an installed material and environment source")?;
    let template = &template_file.id;
    let source_dir = source.root.join(
        template_file
            .geometry
            .parent()
            .context("Invalid resource directory")?,
    );
    let template_env = if let Some(package) = &template_file.package {
        package
            .resource(&package_track_path(template, ".env"))
            .map(|path| source.root.join(path))
    } else {
        GamePaths::find_file(&source_dir, &format!("{template}.env"))
    }
    .context("Source environment is missing")?;
    let scratch = tempfile::Builder::new()
        .prefix(".circuit-pending-")
        .tempdir_in(parent)?;
    let source_target = Target {
        installation: source.root.clone(),
        save_directory: None,
    };
    if let Some(targets) = targets {
        let (primary, mut files) = registration::prepare(&source_target, id, PathBuf::new())?;
        let mut registrations = vec![primary];
        registration::add_targets(&mut files, &mut registrations, targets, id, parent)?;
        files.push(registration::manifest(&registrations)?);
        for (relative, bytes) in files {
            let path = scratch.path().join(relative);
            fs::create_dir_all(path.parent().context("Invalid registration path")?)?;
            fs::write(path, bytes)?;
        }
    }
    let track_dir = scratch.path().join(TRACK_DIR);
    fs::create_dir_all(track_dir.join("racer/work"))?;
    let template_crp = fs::read(source.root.join(&template_file.geometry))?;
    let geom = road.geometry(&template_crp)?;
    let geom = if circuit.use_imported_road && targets.is_some() {
        geom
    } else {
        crate::crp_export::static_circuit(&geom, &template_crp, id, &[], false)?.0
    };
    fs::write(track_dir.join(format!("{id}.crp")), geom)?;
    fs::copy(
        source.root.join(&template_file.fsh),
        track_dir.join(format!("{id}.fsh")),
    )?;
    fs::copy(template_env, track_dir.join(format!("{id}.env")))?;
    let source_sky = source_dir.join("Sky");
    for extension in SKY_EXTENSIONS {
        let file = if let Some(package) = &template_file.package {
            package
                .resource(&sky_path(template, extension))
                .map(|path| source.root.join(path))
        } else {
            GamePaths::find_file(&source_sky, &format!("{template}.{extension}"))
                .or_else(|| GamePaths::find_file(&source_sky, &format!("default.{extension}")))
        };
        if let Some(file) = file {
            let path = scratch.path().join(sky_path(id, extension));
            fs::create_dir_all(track_dir.join("Sky"))?;
            fs::copy(file, path)?;
        }
    }
    fs::write(track_dir.join(format!("{id}.map")), road.map)?;
    let first = slices[0];
    let Vec3 { x, y, z } = first.center - first.forward * 6.0 + Vec3::Y * 5.0;
    let camera = format!(
        "CAMERA_ELEMENT 4\n{x} {y} {z}\n1 0 0 0 1 0 0 0 1\n0 0 1\n1 1 12 0 1 3 1 37.5 0.6\n0 0 0\nCircuit camera\n"
    );
    fs::write(track_dir.join(format!("{id}_cameras.scn")), camera)?;
    fs::write(track_dir.join(format!("{id}.edg")), &gameplay.edges)?;
    for (index, suffix) in ["_fstart.scn", "_bstart.scn"].into_iter().enumerate() {
        fs::write(
            track_dir.join(format!("{id}{suffix}")),
            &gameplay.scenes[index],
        )?;
        fs::write(
            scratch.path().join(line_path(id, index != 0)),
            &gameplay.lines[index],
        )?;
    }
    fs::write(
        scratch.path().join(marker(id)),
        serde_json::to_vec(circuit)?,
    )?;
    let generated_assets = TrackAssets::load(
        &GamePaths {
            root: scratch.path().to_owned(),
        },
        id,
    )?;
    let geometry = generated_assets.build_geometry()?;
    let materials = generated_assets.materials()?;
    let grid = geometry.collision_grid(30.0, &|material| materials[usize::from(material)].flags);
    for index in 0..slices.len() {
        let [a, b, c] = crate::circuit_gameplay::road_triangles(slices, index)[0];
        let sample = (a + b + c) / 3.0;
        let found = grid.find_patch_height(sample + Vec3::Y);
        let surface = gameplay.surfaces[index];
        ensure!(
            if surface == 0 {
                found.is_none()
            } else {
                found.is_some_and(|(flags, height)| {
                    flags & 0xf == u32::from(surface) && (height - sample.y).abs() < 0.05
                })
            },
            "Generated road collision does not match surface {surface} at section {index}"
        );
    }
    if let Some(position) = circuit.gameplay.start_position {
        let point = Vec3::from(position);
        if !grid
            .find_patch_height(point + Vec3::Y)
            .is_some_and(|(_, h)| (h - point.y).abs() <= 0.5)
        {
            return Err(GameplayError::position(
                "off_road_start",
                "Start is outside the drivable road",
                position,
            )
            .into());
        }
    }
    Installation::discover(scratch.path())?.load(id)?;
    // Install a visible starter road while retaining the import intent in the route metadata.
    let initial_route = (targets.is_none() && circuit.use_imported_road).then(|| Circuit {
        use_imported_road: false,
        ..circuit.clone()
    });
    let input = crate::validation::PackageInput {
        root: scratch.path(),
        track_id: id,
        circuit: Some(initial_route.as_ref().unwrap_or(circuit)),
        slices,
        gameplay: Some(&circuit.gameplay),
        prepared: Some(gameplay),
        source_installation: template_file
            .package
            .is_none()
            .then_some(source.root.as_path()),
        source_track_id: template_file.package.is_none().then_some(template.as_str()),
        primary_target: targets.map(|_| &source_target),
        targets: targets.unwrap_or_default(),
        racer_count: crate::validation::DEFAULT_RACER_COUNT,
        collision: None,
        visual: None,
    };
    let report = if targets.is_some() {
        crate::validation::validate(&input)
    } else {
        crate::validation::validate_loader_circuit(&input)
    };
    crate::validation::write_report(scratch.path(), &report)?;
    if !report.publishable {
        let package = scratch.keep();
        return Err(crate::validation::ValidationFailed::new(report, package).into());
    }
    Ok(scratch)
}

pub(crate) fn road_crp(
    template: &[u8],
    slices: &[Slice],
    id: &str,
    surfaces: &[u8],
    start_slice: usize,
) -> Result<Vec<u8>> {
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
    for (i, slice) in slices[start_slice..]
        .iter()
        .chain(&slices[..start_slice])
        .enumerate()
    {
        simd.extend(u32::try_from(i)?.to_le_bytes());
        simd.extend(floats(
            [slice.center, slice.up, slice.forward, slice.right]
                .into_iter()
                .flat_map(|value| value.to_array()),
        ));
        simd.extend([3u32, 1, 1].into_iter().flat_map(u32::to_le_bytes));
        simd.extend(floats([slice.half_width(); 4]));
    }
    levels.push(NewPart::level(b"SimD", simd).with_metadata(0xfa, u32::try_from(slices.len())?));
    levels.push(
        NewPart::level(b"SimT", u32::try_from(slices.len())?.to_le_bytes().to_vec())
            .with_metadata(0xfa, 1),
    );
    let mut material_parts = Vec::new();
    for entry in crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
    {
        material_parts.push(
            NewPart::part(
                tags::MT,
                entry.part_index(),
                entry.b(),
                crp.entry_data(&source, entry)?.to_vec(),
            )
            .with_metadata(entry.kind_byte(), entry.b()),
        );
    }
    let material_for_surface = surface_materials(
        surfaces.iter().map(|&surface| (road, surface)),
        &material_parts,
        &materials,
    )?;
    // Every material the generated road references, in the order the table is
    // written: the source rows, then the surface variants cloned from them.
    let mut packed_materials = SourceBindings::resolve(&crp, &source)?;
    for (&(source_material, surface), material) in &material_for_surface {
        if let Some(part) = &material.part {
            material_parts.push(part.clone());
            let mut record = materials[source_material].clone();
            record.flags = (record.flags & !0xf) | u32::from(surface);
            packed_materials.push(record);
        }
    }
    let bindings = packed_materials.table();
    let texture_reference = crp
        .material_entries
        .iter()
        .find(|entry| entry.is_part(tags::SN))
        .context("Source CRP has no track texture reference")?;
    material_parts.push(
        NewPart::part(
            tags::SN,
            0,
            texture_reference.b(),
            format!("{id}.fsh\0").into_bytes(),
        )
        .with_metadata(texture_reference.kind_byte(), texture_reference.b()),
    );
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
                prim_type: prim_type::LIST,
                // Static road parts enter the renderer's near list.
                flags: 0x0202,
                material: material_for_surface[&(road, surfaces[i])].index,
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
                colors: vec![0xffff_ffff; 6],
                // CRP fronts are clockwise as seen from above.
                vertex_indices: vec![1, 0, 2, 1, 2, 3],
                uv_indices: vec![1, 0, 2, 1, 2, 3],
                vt_first: 0,
            });
        }
        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&ROAD_FLAGS.to_le_bytes());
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
        base[106..108].copy_from_slice(&0xfffu16.to_le_bytes());
        base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, format!("{ROAD_NAME}{start}\0").into_bytes()),
        ];
        parts.extend(primitive_parts(&primitives, &bindings)?);
        sort_parts(&mut parts[2..]);
        articles.push(parts);
    }
    levels.extend(material_parts);
    write_circuit(articles, levels)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn oval() -> Circuit {
        let points: Vec<_> = (0..120)
            .map(|index| {
                let angle = std::f32::consts::TAU * index as f32 / 120.0;
                [120.0 * angle.cos(), 0.0, 80.0 * angle.sin()]
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": "gameplay_oval", "width": 14.0, "centerline": points,
        }))
        .unwrap()
    }

    #[test]
    fn route_gameplay_defaults_and_validation() {
        use crate::circuit_gameplay::Direction;
        use nfs_formats::{ais::RacingLine, edg::EdgeFile, scn::Scene};
        let route = oval();
        let slices = route.slices().unwrap();
        let baseline = route.prepare_gameplay().unwrap();
        assert!(baseline.scenes.iter().all(Vec::is_empty));
        assert!(baseline.surfaces.iter().all(|&surface| surface == 1));
        assert_eq!(baseline.lines[0], baseline.lines[1]);
        assert_eq!(
            EdgeFile::parse(&baseline.edges).unwrap().segments.len(),
            slices.len() * 2
        );

        let mut json = serde_json::to_value(&route).unwrap();
        assert!(json.get("surfaces").is_none());
        json["direction"] = serde_json::json!("backward");
        json["start_position"] = serde_json::json!(route.centerline[0]);
        json["surfaces"] =
            serde_json::json!([{"first_section": 2, "end_section": 8, "surface_type": 3}]);
        json["barriers"] = serde_json::json!({"left_offset": 0.5, "left_material": 32});
        json["right_barrier_gaps"] = serde_json::json!([{"first_section": 2, "end_section": 3}]);
        let mut points: Vec<_> = slices
            .iter()
            .map(|slice| (slice.center + slice.right).to_array())
            .collect();
        points.push(points[0]);
        json["forward_line"] = serde_json::json!(points);
        let custom: Circuit = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(custom.gameplay.direction, Some(Direction::Backward));
        let gameplay = custom.prepare_gameplay().unwrap();
        assert_eq!(gameplay.start_slice, 0);
        let scenes = gameplay
            .scenes
            .each_ref()
            .map(|bytes| Scene::parse(std::str::from_utf8(bytes).unwrap()).unwrap());
        assert_eq!(scenes[0].elements[0].position, route.centerline[0]);
        assert_eq!(scenes[1].elements[0].position, route.centerline[0]);
        assert_eq!(scenes[0].elements[0].params[0][0], 2.0);
        assert_eq!(scenes[1].elements[0].params[0][0], 2.0);
        assert_eq!(
            Vec3::from(scenes[0].elements[0].orientation.unwrap()[0]),
            -Vec3::from(scenes[1].elements[0].orientation.unwrap()[0])
        );
        let edg = EdgeFile::parse(&gameplay.edges).unwrap();
        assert_eq!(edg.segments.len(), slices.len() * 2 - 1);
        assert_eq!(edg.segments[1].tag, 32);
        assert_eq!(edg.segments[4].tag, 32);
        assert!((Vec3::from(edg.segments[1].p2).distance(slices[0].left_edge) - 0.5).abs() < 1e-4);
        for line in &gameplay.lines {
            let line = RacingLine::parse(line).unwrap();
            assert_eq!(
                line.points,
                points[..slices.len()]
                    .iter()
                    .map(|point| [point[0], point[2]])
                    .collect::<Vec<_>>()
            );
        }

        let expect = |json: serde_json::Value, code| {
            let error = serde_json::from_value::<Circuit>(json)
                .unwrap()
                .prepare_gameplay()
                .err()
                .unwrap();
            assert_eq!(error.downcast_ref::<GameplayError>().unwrap().code, code);
        };
        let mut invalid = json.clone();
        invalid["surfaces"][0]["surface_type"] = 16.into();
        expect(invalid, "invalid_surface");
        let mut invalid = json.clone();
        invalid["barriers"]["left_offset"] = (-1).into();
        expect(invalid, "invalid_barrier");
        let mut invalid = json.clone();
        invalid["start_position"] = serde_json::json!([0, 0, 0]);
        expect(invalid, "off_road_start");
        let mut invalid = json.clone();
        invalid["forward_line"][slices.len()] = serde_json::json!([1, 2, 3]);
        expect(invalid, "invalid_racing_line");
        let mut invalid = json.clone();
        invalid["direction"] = "sideways".into();
        assert!(serde_json::from_value::<Circuit>(invalid).is_err());
        json["unexpected"] = true.into();
        assert!(serde_json::from_value::<Circuit>(json).is_err());
    }

    pub(crate) fn road_template() -> Vec<u8> {
        use crate::stream_binding::fixtures;
        let mut bytes = vec![0; 76];
        bytes[0..4].copy_from_slice(&1_u32.to_le_bytes());
        bytes[4..8].copy_from_slice(&4_u32.to_le_bytes());
        bytes[16..22].copy_from_slice(b"Opaque");
        bytes[40..44].copy_from_slice(b"base");
        write_circuit(
            vec![
                vec![NewPart::level(tags::NAME, b"Template\0".to_vec())],
                fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                NewPart::part(tags::MT, 0, 1, bytes),
                NewPart::part(tags::SN, 0, 1, b"template.fsh\0".to_vec()),
            ],
        )
        .unwrap()
    }

    pub(crate) fn raw_road_geometry(route: &Circuit) -> Vec<u8> {
        route
            .prepare_road()
            .unwrap()
            .geometry(&road_template())
            .unwrap()
    }

    #[test]
    fn detached_road_matches_existing_generator_for_unchanged_route() {
        let route = oval();
        let template = road_template();
        let slices = route.slices().unwrap();
        let gameplay = route.gameplay.prepare(&slices).unwrap();
        let geometry = road_crp(
            &template,
            &slices,
            &route.id,
            &gameplay.surfaces,
            gameplay.start_slice,
        )
        .unwrap();

        let road = route.prepare_road().unwrap();
        assert_eq!(road.geometry(&template).unwrap(), geometry);
        assert_eq!(road.geometry(&geometry).unwrap(), geometry);
        assert_eq!(road.gameplay.surfaces, gameplay.surfaces);
        assert_eq!(road.gameplay.scenes, gameplay.scenes);
        assert_eq!(road.gameplay.lines, gameplay.lines);
        assert_eq!(road.gameplay.edges, gameplay.edges);
        assert_eq!(road.gameplay.start_slice, gameplay.start_slice);
        assert_eq!(
            road.map,
            b"[header]\ncount=0\ntint=1,1,1,1\nambient=1,0.5,0.5,0.5\n"
        );
    }

    #[test]
    fn detached_road_rebuilds_wider_banked_and_resized_routes() {
        use crate::circuit_gameplay::{Direction, SurfaceAssignment};
        use nfs_assets::{
            mesh::article_parts,
            track::{ArticleMeshes, TrackGeometry},
        };
        use nfs_formats::{ais::RacingLine, edg::EdgeFile, scn::Scene};

        let original = oval();
        let baseline = original.prepare_road().unwrap();
        let source = baseline.geometry(&road_template()).unwrap();

        let widened = Circuit {
            width: Some(20.0),
            ..original.clone()
        };
        let banked = Circuit {
            width: None,
            centerline: Vec::new(),
            road_edges: original
                .centerline
                .iter()
                .map(|&point| {
                    let center = Vec3::from(point);
                    let outward = Vec3::new(center.x / 120.0, 0.0, center.z / 80.0);
                    [
                        (center - outward * 10.0 + Vec3::Y).to_array(),
                        (center + outward * 10.0 + Vec3::Y * 5.0).to_array(),
                    ]
                })
                .collect(),
            ..original.clone()
        };
        let resized = Circuit {
            centerline: original
                .centerline
                .iter()
                .map(|&point| (Vec3::from(point) * 1.5).to_array())
                .collect(),
            ..original
        };

        for (mut route, (name, width, left_y, right_y, resized)) in [
            (widened, ("widened", 20.0, 0.0, 0.0, false)),
            (banked, ("banked", 20.0_f32.hypot(4.0), 1.0, 5.0, false)),
            (resized, ("resized", 14.0, 0.0, 0.0, true)),
        ] {
            let slices = route.slices().unwrap();
            let start = slices.len() / 4;
            route.gameplay.start_position = Some(slices[start].center.to_array());
            route.gameplay.direction = Some(Direction::Backward);
            route.gameplay.backward_line = Some(
                slices
                    .iter()
                    .map(|slice| slice.center.lerp(slice.right_edge, 0.125).to_array())
                    .collect(),
            );
            route.gameplay.surfaces = [(1, 0), (3, 3)]
                .map(|(section, surface_type)| SurfaceAssignment {
                    first_section: section,
                    end_section: section + 1,
                    surface_type,
                })
                .to_vec();
            let road = route.prepare_road().unwrap();
            let count = road.slices.len();
            assert_eq!(count != baseline.slices.len(), resized, "{name}");
            assert_eq!(road.gameplay.start_slice, start, "{name}");
            let first = road.slices[0];
            assert!((first.half_width() * 2.0 - width).abs() < 1e-4, "{name}");
            assert_eq!([first.left_edge.y, first.right_edge.y], [left_y, right_y]);

            let bytes = road.geometry(&source).unwrap();
            let crp = Crp::parse(&bytes).unwrap();
            let materials = crp.materials(&bytes).unwrap();
            let mut geometry = TrackGeometry::default();
            let mut section = 0;
            for (index, article) in crp.articles(&bytes).unwrap().iter().enumerate() {
                let article = crp.article_geometry(&bytes, article).unwrap();
                for primitive in &article.primitives {
                    let a = road.slices[section];
                    let b = road.slices[(section + 1) % count];
                    assert_eq!(
                        primitive.positions,
                        [a.left_edge, b.left_edge, a.right_edge, b.right_edge]
                            .map(|p| p.to_array()),
                        "{name}, section {section}"
                    );
                    let material = &materials[usize::from(primitive.material)];
                    let expected_surface = match section {
                        1 => 0,
                        3 => 3,
                        _ => 1,
                    };
                    assert_eq!(material.flags & 0xf, expected_surface);
                    assert_eq!(material.texture, *b"base");
                    section += 1;
                }
                geometry.world.push(ArticleMeshes {
                    lods: vec![(
                        0,
                        article_parts(&article, 0, &mut geometry.skipped_primitives),
                    )],
                    name: article.name,
                    transform: glam::Mat4::IDENTITY,
                    index,
                    collides: true,
                    tag: 0,
                    animation: None,
                });
            }
            assert_eq!(section, count, "{name}");
            let grid = geometry.collision_grid(30.0, &|index| materials[usize::from(index)].flags);
            let edges = EdgeFile::parse(&road.gameplay.edges).unwrap();
            assert_eq!(edges.segments.len(), 2 * count, "{name}");
            for (section, [right, left]) in edges.segments.as_chunks::<2>().0.iter().enumerate() {
                let a = road.slices[section];
                let b = road.slices[(section + 1) % count];
                assert_eq!(
                    [right.p1, right.p2],
                    [a.right_edge, b.right_edge].map(|p| p.to_array())
                );
                assert_eq!(
                    [left.p1, left.p2],
                    [b.left_edge, a.left_edge].map(|p| p.to_array())
                );
                for triangle in crate::circuit_gameplay::road_triangles(&road.slices, section) {
                    let [a, b, c] = triangle;
                    let sample = (a + b + c) / 3.0;
                    let hit = grid.find_patch_height(sample + Vec3::Y);
                    let surface = road.gameplay.surfaces[section];
                    if surface == 0 {
                        assert!(hit.is_none(), "{name}, section {section}");
                    } else {
                        let (flags, height) = hit.expect("missing generated collision");
                        assert_eq!(flags & 0xf, u32::from(surface));
                        assert!(
                            (height - sample.y).abs() < 0.05,
                            "{name}, section {section}"
                        );
                    }
                }
            }

            let simulation = crate::track_geometry::project_native(&crp, &bytes).unwrap();
            let sim_count = crp
                .level
                .iter()
                .find(|entry| entry.is_level(b"SimT"))
                .unwrap();
            assert_eq!(
                crp.entry_data(&bytes, sim_count).unwrap(),
                (count as u32).to_le_bytes()
            );
            let forward = RacingLine::parse(&road.gameplay.lines[0]).unwrap().points;
            let backward = RacingLine::parse(&road.gameplay.lines[1]).unwrap().points;
            assert_eq!(
                [simulation.len(), forward.len(), backward.len()],
                [count; 3]
            );
            for (index, simulated) in simulation.iter().enumerate() {
                let section = (start + index) % count;
                let slice = road.slices[section];
                assert_eq!(simulated.center, slice.center);
                assert!((simulated.width - slice.half_width() * 2.0).abs() < 1e-4);
                assert_eq!(forward[index], [slice.center.x, slice.center.z]);
                let [x, _, z] = route.gameplay.backward_line.as_ref().unwrap()[section];
                assert_eq!(backward[index], [x, z]);
            }
            for (index, bytes) in road.gameplay.scenes.iter().enumerate() {
                let scene = Scene::parse(std::str::from_utf8(bytes).unwrap()).unwrap();
                let trigger = &scene.elements[0];
                assert_eq!(trigger.position, road.slices[start].center.to_array());
                let heading = road.slices[start].forward * if index == 0 { 1.0 } else { -1.0 };
                assert_eq!(trigger.orientation.unwrap()[0], heading.to_array());
            }
        }
    }

    #[test]
    fn road_materials_and_surface_replacement_round_trip() {
        let route = oval();
        let slices = route.slices().unwrap();
        let template = road_template();
        let mut surfaces = vec![1; slices.len()];
        surfaces[..3].copy_from_slice(&[0, 3, 15]);
        let crp = road_crp(&template, &slices, &route.id, &surfaces, 0).unwrap();
        let crp = crate::crp_export::static_circuit(&crp, &template, &route.id, &[], false)
            .unwrap()
            .0;
        let check = |bytes: &[u8], expected: &[u8]| {
            let crp = Crp::parse(bytes).unwrap();
            let articles = crp.articles(bytes).unwrap();
            let materials = crp.materials(bytes).unwrap();
            let road = crp.article_geometry(bytes, &articles[0]).unwrap();
            assert_eq!(
                road.primitives[..expected.len()]
                    .iter()
                    .map(|primitive| {
                        let material = &materials[usize::from(primitive.material)];
                        assert_eq!(material.texture, *b"base");
                        material.flags as u8 & 0xf
                    })
                    .collect::<Vec<_>>(),
                expected
            );
        };
        check(&crp, &[0, 3, 15, 1]);
        let edited =
            crate::crp_export::write_surfaces(&crp, &[((0, 1), 4), ((0, 3), 15)].into()).unwrap();
        check(&edited, &[0, 4, 15, 15]);
    }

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
            gameplay: Gameplay::default(),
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
            gameplay: Gameplay::default(),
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
            gameplay: Gameplay::default(),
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
