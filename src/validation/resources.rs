use super::{Builder, Diagnostic};
use crate::{
    circuit,
    collision_edges::EffectiveEdge,
    fsh_export::{
        CIRCUIT_TEXTURE_BUDGET, CIRCUIT_TEXTURE_COMFORT_DIMENSION, ENHANCED_MAX_DIMENSION,
        MAX_BLOCK_SIZE, MAX_FSH_DIMENSION,
    },
};
use nfs_formats::{
    crp::{Crp, tags},
    edg::EdgeFile,
    fsh::Fsh,
    refpack::maybe_decompress,
    scn::Scene,
};
use std::{fs, path::Path};

/// Maximum supported EDG record count.
const MAX_EDG_RECORDS: usize = 65_535;
/// Maximum supported SCN element count.
const MAX_SCN_ELEMENTS: usize = 65_535;

/// Which files a prepared tree is expected to contain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ResourceScope {
    /// An editable track snapshot without circuit gameplay files.
    Track,
    /// A staged circuit package: scenes, both racing lines, gameplay resources.
    Circuit,
    /// The resources a loader package ships: geometry, textures, edges, the
    /// start scenes and both racing lines. Registration data stays in the editor.
    Distributable,
}

pub(super) fn check_resources(builder: &mut Builder, root: &Path, id: &str, scope: ResourceScope) {
    let track_dir = Path::new("GameData/Track");
    let required = scope != ResourceScope::Track;
    let crp_path = track_dir.join(format!("{id}.crp"));
    match fs::read(root.join(&crp_path)) {
        Ok(bytes) => check_crp(builder, &crp_path, &bytes),
        Err(error) => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit geometry: {error}"),
            )
            .resource(crp_path.display().to_string()),
        ),
    }
    let fsh_path = track_dir.join(format!("{id}.fsh"));
    match fs::read(root.join(&fsh_path)) {
        Ok(bytes) => match scope {
            ResourceScope::Distributable => check_fsh_enhanced(builder, &fsh_path, &bytes),
            _ => check_fsh(builder, &fsh_path, &bytes),
        },
        Err(error) => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit textures: {error}"),
            )
            .resource(fsh_path.display().to_string()),
        ),
    }
    let edg_path = track_dir.join(format!("{id}.edg"));
    match fs::read(root.join(&edg_path)) {
        Ok(bytes) => check_edg(builder, &edg_path, &bytes),
        Err(error) if required => builder.push(
            Diagnostic::error(
                "missing_resource",
                format!("Cannot read the circuit barriers: {error}"),
            )
            .resource(edg_path.display().to_string()),
        ),
        Err(_) => {}
    }
    if required {
        // A distributable package declares both start scenes. The camera scene
        // is optional.
        let scenes: &[&str] = match scope {
            ResourceScope::Circuit => &["_fstart.scn", "_bstart.scn", "_cameras.scn"],
            _ => &["_fstart.scn", "_bstart.scn"],
        };
        for suffix in scenes {
            let path = track_dir.join(format!("{id}{suffix}"));
            match fs::read(root.join(&path)) {
                Ok(bytes) => check_scn(builder, &path, &bytes),
                Err(error) => builder.push(
                    Diagnostic::error(
                        "missing_resource",
                        format!("Cannot read the circuit scene: {error}"),
                    )
                    .resource(path.display().to_string()),
                ),
            }
        }
        // The engine builds `GameData\Track\racer\work\<stem><0|1>.lsp` at race
        // start, so a package without both directions is incomplete.
        let lines = [(false, "forward"), (true, "backward")];
        for (backs, direction) in lines {
            let path = circuit::line_path(id, backs);
            if !root.join(&path).is_file() {
                builder.push(
                    Diagnostic::error(
                        "line_missing",
                        format!("The {direction} racing-line file is missing"),
                    )
                    .resource(path.display().to_string())
                    .object(direction)
                    .suggest("Stage the package again to regenerate both racing lines"),
                );
            }
        }
        // The engine loads the backdrop from `GameData\Track\Sky\<stem>.{fsh,bin,txt}`
        // as one set, so a package ships all three or none.
        let staged = crate::circuit::SKY_EXTENSIONS
            .iter()
            .filter(|extension| root.join(circuit::sky_path(id, extension)).is_file())
            .count();
        if staged > 0 && staged < crate::circuit::SKY_EXTENSIONS.len() {
            for extension in crate::circuit::SKY_EXTENSIONS {
                let path = circuit::sky_path(id, extension);
                if root.join(&path).is_file() {
                    continue;
                }
                builder.push(
                    Diagnostic::error(
                        "sky_incomplete",
                        format!(
                            "The sky group is incomplete: only {staged} of {} sky files are staged, so this package cannot render a sky",
                            crate::circuit::SKY_EXTENSIONS.len()
                        ),
                    )
                    .resource(path.display().to_string())
                    .object(*extension)
                    .suggest("Stage the package again to copy the whole sky group, or remove all three sky files"),
                );
            }
        }
    }
}

/// Run the distributable checks directly on a manifest-mapped member.
/// The caller checks completeness, including both lines and the optional sky group.
pub(crate) fn check_loader_resource(
    native: &Path,
    name: &str,
    bytes: &[u8],
) -> super::ValidationReport {
    let mut builder = Builder::default();
    let path = Path::new(name);
    match native.extension().and_then(|ext| ext.to_str()) {
        Some("crp") => check_crp(&mut builder, path, bytes),
        Some("fsh") if native.parent() == Some(Path::new("GameData/Track")) => {
            check_fsh_enhanced(&mut builder, path, bytes)
        }
        Some("edg") => check_edg(&mut builder, path, bytes),
        Some("scn") => check_scn(&mut builder, path, bytes),
        _ => {}
    }
    builder.finish()
}

fn check_crp(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let bytes = match maybe_decompress(bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot decompress the circuit geometry: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let crp = match Crp::parse(&bytes) {
        Ok(crp) => crp,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot parse the circuit geometry: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let articles = match crp.articles(&bytes) {
        Ok(articles) => articles,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot read the circuit articles: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    if articles.len() > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_article_limit",
                format!(
                    "The circuit has {} articles; the limit is 65535",
                    articles.len()
                ),
            )
            .resource(resource.clone())
            .measured(articles.len() as f32)
            .expected(u16::MAX as f32),
        );
    }
    let materials = match crp.materials(&bytes) {
        Ok(materials) => materials,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_crp",
                    format!("Cannot read the circuit materials: {error}"),
                )
                .resource(resource.clone()),
            );
            return;
        }
    };
    check_crp_counts(builder, &resource, articles.len(), materials.len());
    for (index, article) in articles.iter().enumerate() {
        let name = article
            .level(tags::NAME)
            .and_then(|entry| crp.entry_data(&bytes, entry).ok())
            .map(|data| {
                String::from_utf8_lossy(data)
                    .trim_end_matches('\0')
                    .to_owned()
            });
        let geometry = match crp.article_geometry(&bytes, article) {
            Ok(geometry) => geometry,
            Err(error) => {
                builder.push(
                    Diagnostic::error(
                        "invalid_crp_article",
                        format!("Article {index} cannot be read: {error}"),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(name.unwrap_or_else(|| format!("Article {index}"))),
                );
                continue;
            }
        };
        for (primitive_id, primitive) in geometry.primitives.iter().enumerate() {
            let too_many = [
                primitive.positions.len(),
                primitive.uvs.len(),
                primitive.normals.len(),
                primitive.vertex_indices.len(),
                primitive.uv_indices.len(),
            ]
            .into_iter()
            .map(|count| (count, "vertices"))
            .chain(std::iter::once((
                usize::from(primitive.material),
                "material",
            )))
            .find(|(count, _)| *count > usize::from(u16::MAX));
            if let Some((count, what)) = too_many {
                builder.push(
                    Diagnostic::error(
                        "crp_primitive_limit",
                        format!(
                            "Article {index} primitive {primitive_id} has {count} {what} references; the limit is 65535"
                        ),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(geometry.name.clone())
                    .sample(primitive_id)
                    .measured(count as f32)
                    .expected(u16::MAX as f32),
                );
            }
            if primitive.positions.len() > 0xff_ffff {
                builder.push(
                    Diagnostic::error(
                        "crp_part_limit",
                        format!(
                            "Article {index} primitive {primitive_id} exceeds the 24-bit part length"
                        ),
                    )
                    .resource(resource.clone())
                    .record(index.to_string())
                    .object(geometry.name.clone()),
                );
            }
        }
    }
}

fn check_crp_counts(builder: &mut Builder, resource: &str, articles: usize, materials: usize) {
    if articles > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_article_limit",
                format!("The circuit has {articles} articles; the limit is 65535"),
            )
            .resource(resource)
            .measured(articles as f32)
            .expected(u16::MAX as f32),
        );
    }
    if materials > usize::from(u16::MAX) {
        builder.push(
            Diagnostic::error(
                "crp_material_limit",
                format!("The circuit has {materials} materials; the limit is 65535"),
            )
            .resource(resource)
            .measured(materials as f32)
            .expected(u16::MAX as f32),
        );
    }
}

fn check_fsh(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    check_fsh_with_limits(builder, path, bytes, false);
}

/// Check a texture archive the Enhanced package ships. The loader reads the
/// original archive and builds its own bounded native view, so the native
/// decoded-texture budget does not apply; the loader's dimension limit does.
fn check_fsh_enhanced(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    check_fsh_with_limits(builder, path, bytes, true);
}

fn check_fsh_with_limits(builder: &mut Builder, path: &Path, bytes: &[u8], enhanced: bool) {
    let resource = path.display().to_string();
    let bytes = match maybe_decompress(bytes) {
        Ok(bytes) => bytes,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_fsh",
                    format!("Cannot decompress the circuit textures: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let fsh = match Fsh::parse(&bytes) {
        Ok(fsh) => fsh,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_fsh",
                    format!("Cannot parse the circuit textures: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    let dimension_limit = if enhanced {
        ENHANCED_MAX_DIMENSION
    } else {
        MAX_FSH_DIMENSION
    };
    let mut budget = 0u64;
    for entry in &fsh.entries {
        let Some(block) = entry.blocks.first() else {
            continue;
        };
        let (width, height) = (u32::from(block.width), u32::from(block.height));
        if width == 0 || height == 0 {
            continue;
        }
        if width.max(height) > dimension_limit {
            builder.push(
                Diagnostic::error(
                    "fsh_dimension_limit",
                    format!(
                        "Texture {} is {width}×{height}; the limit is {dimension_limit} pixels",
                        entry.name,
                    ),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(dimension_limit as f32),
            );
        }
        if width.max(height) > CIRCUIT_TEXTURE_COMFORT_DIMENSION {
            builder.push(
                Diagnostic::warning(
                    "fsh_large_texture",
                    format!(
                        "Texture {} is {width}×{height}; the original PC v3.5 renderer is only verified up to {CIRCUIT_TEXTURE_COMFORT_DIMENSION}×{CIRCUIT_TEXTURE_COMFORT_DIMENSION} pixels",
                        entry.name,
                    ),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(CIRCUIT_TEXTURE_COMFORT_DIMENSION as f32)
                .suggest("Keep the texture only if OpenUnleashed is the intended target"),
            );
        }
        let levels = block.mip_levels().max(1);
        let (mut w, mut h) = (width, height);
        for _ in 0..levels {
            budget += u64::from(w) * u64::from(h) * 4;
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        if let Err(error) = crate::fsh_export::check_image_block_size(width, height, levels) {
            builder.push(
                Diagnostic::error(
                    "fsh_block_limit",
                    format!("Texture {}: {error}", entry.name),
                )
                .resource(resource.clone())
                .object(entry.name.clone())
                .measured(width.max(height) as f32)
                .expected(MAX_BLOCK_SIZE as f32),
            );
        }
    }
    if !enhanced && budget > CIRCUIT_TEXTURE_BUDGET {
        builder.push(
            Diagnostic::error(
                "texture_budget",
                format!(
                    "Decoded textures use {} MiB; the budget is {} MiB",
                    budget.div_ceil(1024 * 1024),
                    CIRCUIT_TEXTURE_BUDGET / (1024 * 1024)
                ),
            )
            .resource(resource)
            .measured(budget as f32)
            .expected(CIRCUIT_TEXTURE_BUDGET as f32),
        );
    }
}

fn check_edg(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let edges = match EdgeFile::parse(bytes) {
        Ok(edges) => edges,
        Err(error) => {
            builder.push(
                Diagnostic::error(
                    "invalid_edg",
                    format!("Cannot parse the circuit barriers: {error}"),
                )
                .resource(resource),
            );
            return;
        }
    };
    if edges.segments.len() > MAX_EDG_RECORDS {
        builder.push(
            Diagnostic::error(
                "edg_record_limit",
                format!(
                    "The circuit has {} edge records; the limit is {MAX_EDG_RECORDS}",
                    edges.segments.len()
                ),
            )
            .resource(resource.clone())
            .measured(edges.segments.len() as f32)
            .expected(MAX_EDG_RECORDS as f32),
        );
    }
    for (id, edge) in edges.segments.iter().enumerate() {
        let effective = EffectiveEdge::new(*edge);
        if effective
            .endpoints
            .into_iter()
            .flatten()
            .any(|value| !value.is_finite())
        {
            builder.push(
                Diagnostic::error(
                    "edg_non_finite",
                    format!("Edge {id} has non-finite endpoints"),
                )
                .resource(resource.clone())
                .edge(id),
            );
        } else if effective.collapsed {
            builder.push(
                Diagnostic::warning(
                    "edg_collapsed",
                    format!("Edge {id} exceeds the 100-unit extent and is collapsed"),
                )
                .resource(resource.clone())
                .edge(id)
                .suggest("Split the barrier into shorter edge records"),
            );
        } else if effective.filtered {
            builder.push(
                Diagnostic::warning(
                    "edg_filtered",
                    format!("Edge {id} has no usable XZ direction and is filtered"),
                )
                .resource(resource.clone())
                .edge(id),
            );
        }
    }
}

fn check_scn(builder: &mut Builder, path: &Path, bytes: &[u8]) {
    let resource = path.display().to_string();
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            builder.push(
                Diagnostic::error("invalid_scn", format!("The scene is not UTF-8: {error}"))
                    .resource(resource),
            );
            return;
        }
    };
    match Scene::parse(text) {
        Ok(scene) if scene.elements.len() > MAX_SCN_ELEMENTS => builder.push(
            Diagnostic::error(
                "scn_element_limit",
                format!(
                    "The scene has {} elements; the limit is {MAX_SCN_ELEMENTS}",
                    scene.elements.len()
                ),
            )
            .resource(resource)
            .measured(scene.elements.len() as f32)
            .expected(MAX_SCN_ELEMENTS as f32),
        ),
        Ok(_) => {}
        Err(error) => builder.push(
            Diagnostic::error("invalid_scn", format!("Cannot parse the scene: {error}"))
                .resource(resource),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validation::Severity;

    #[test]
    fn large_textures_warn_without_blocking_publication() {
        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("large.fsh"),
            &huge_fsh(1024, 1024, 0),
        );
        let report = builder.finish();
        assert!(report.publishable, "{report:#?}");
        assert_eq!(report.warning_count, 1, "{report:#?}");
        let warning = report
            .diagnostics
            .iter()
            .find(|entry| entry.code == "fsh_large_texture")
            .expect("large-texture warning");
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(warning.object.as_deref(), Some("huge"));
        assert!(warning.message.contains("1024×1024"), "{warning:#?}");
        assert_eq!(warning.measured, Some(1024.0));

        let mut builder = Builder::default();
        check_fsh(&mut builder, Path::new("small.fsh"), &huge_fsh(256, 256, 0));
        let report = builder.finish();
        assert!(
            !report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "fsh_large_texture"),
            "{report:#?}"
        );
    }

    #[test]
    fn resource_limits_are_reported() {
        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("huge.fsh"),
            &huge_fsh(2049, 2049, 0),
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "fsh_dimension_limit")
        );

        let mut builder = Builder::default();
        check_fsh(
            &mut builder,
            Path::new("huge.fsh"),
            &huge_fsh(4096, 4096, 1),
        );
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "texture_budget")
        );

        let mut edg = 29087u32.to_le_bytes().to_vec();
        for index in 0..=MAX_EDG_RECORDS {
            edg.extend(0x10u32.to_le_bytes());
            edg.extend(crate::crp_export::floats([
                index as f32,
                0.0,
                0.0,
                index as f32,
                0.0,
                1.0,
            ]));
        }
        let mut builder = Builder::default();
        check_edg(&mut builder, Path::new("huge.edg"), &edg);
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "edg_record_limit")
        );

        let element = "CAMERA_ELEMENT 4\n0 0 0\n1 0 0 0 1 0 0 0 1\nCamera\n";
        let scene = element.repeat(MAX_SCN_ELEMENTS + 1);
        let mut builder = Builder::default();
        check_scn(&mut builder, Path::new("huge.scn"), scene.as_bytes());
        assert!(
            builder
                .finish()
                .diagnostics
                .iter()
                .any(|entry| entry.code == "scn_element_limit")
        );

        let mut builder = Builder::default();
        check_crp_counts(
            &mut builder,
            "huge.crp",
            usize::from(u16::MAX) + 1,
            usize::from(u16::MAX) + 1,
        );
        let report = builder.finish();
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "crp_material_limit")
        );
        assert!(
            report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "crp_article_limit")
        );
    }

    fn huge_fsh(width: u16, height: u16, mips: u16) -> Vec<u8> {
        let mut data = b"SHPI".to_vec();
        data.extend(40u32.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(b"GIMX");
        data.extend(b"huge");
        data.extend(24u32.to_le_bytes());
        data.push(0x7d);
        data.extend([0, 0, 0]);
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        data.extend([0, 0, 0, 0, 0, 0]);
        data.extend((mips << 12).to_le_bytes());
        data
    }
}
