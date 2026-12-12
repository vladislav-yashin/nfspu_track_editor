//! Read-only projections of authored and native track geometry.
//!
//! Authored slices stay in route order and carry the index they take in the
//! start-rotated native `SimD` table. Native slices keep the table's own order
//! and derive their edges from the independent side widths.
//!
//! Meshes are projected from the raw, unbaked source primitives at each
//! article's effective lowest LOD. Vertices, polygons and instances keep the
//! source identities, corner order, materials and optional UVs used by the
//! editor and future mesh tools. The committed object transform is recorded
//! once per instance and is never baked into the source vertex positions.

use crate::{
    circuit::{Circuit, ROAD_DRAW_FLAGS, is_generated_road},
    objects::{MeshKey, Object},
};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_formats::{
    bytes::read_f32,
    crp::{ArticleGeometry, Crp, Primitive, prim_type},
};
use std::collections::{HashMap, HashSet};

const SLICE_RECORD_BYTES: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceSource {
    Authored,
    Native,
}

/// One road slice in game space, with Y up and distances in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SliceProjection {
    pub source: SliceSource,
    /// Position in the source's order: route order for authored slices and
    /// native `SimD` order for installed data.
    pub source_index: usize,
    /// Position in the start-rotated native `SimD` slice table.
    pub crp_index: usize,
    /// Centreline point.
    pub center: Vec3,
    /// Edge on the negative lateral side.
    pub left_edge: Vec3,
    /// Edge on the positive lateral side.
    pub right_edge: Vec3,
    /// Edge-to-edge distance.
    pub width: f32,
    /// Centreline elevation, in metres.
    pub elevation: f32,
}

/// Projects an authored circuit in route order.
///
/// `start_slice` is the native slice table's rotation origin, mirroring the
/// start that [`crate::circuit::road_crp`] applies.
pub(crate) fn project_authored(
    circuit: &Circuit,
    start_slice: usize,
) -> Result<Vec<SliceProjection>> {
    let slices = circuit.slices()?;
    let count = slices.len();
    ensure!(
        start_slice < count,
        "Start slice {start_slice} is outside the {count} authored slices"
    );
    Ok(slices
        .iter()
        .enumerate()
        .map(|(source_index, slice)| SliceProjection {
            source: SliceSource::Authored,
            source_index,
            crp_index: (source_index + count - start_slice) % count,
            center: slice.center,
            left_edge: slice.left_edge,
            right_edge: slice.right_edge,
            width: slice.left_edge.distance(slice.right_edge),
            elevation: slice.center.y,
        })
        .collect())
}

/// Projects the native `SimD` slice table from a track CRP in its own order.
pub(crate) fn project_native(crp: &Crp, data: &[u8]) -> Result<Vec<SliceProjection>> {
    let entry = crp
        .level
        .iter()
        .find(|entry| entry.is_level(b"SimD"))
        .context("Track geometry is missing the native slice table")?;
    let count = usize::try_from(entry.b()).context("Native slice count is not addressable")?;
    let length = count
        .checked_mul(SLICE_RECORD_BYTES)
        .context("Native slice table is too large")?;
    let bytes = crp
        .entry_data(data, entry)
        .context("Native slice table lies outside the track geometry")?;
    ensure!(
        bytes.len() >= length,
        "Native slice table has {} bytes for {count} slices",
        bytes.len()
    );
    let mut slices = Vec::with_capacity(count);
    for crp_index in 0..count {
        let base = crp_index * SLICE_RECORD_BYTES;
        // Field offsets follow the native 80-byte slice record. The positive
        // lateral side uses width_b and the negative side uses width_a.
        let center = vec3(bytes, base + 0x04);
        let lateral = vec3(bytes, base + 0x28);
        let left_width = read_f32(bytes, base + 0x40);
        let right_width = read_f32(bytes, base + 0x44);
        ensure!(
            center.is_finite()
                && lateral.is_finite()
                && left_width.is_finite()
                && right_width.is_finite()
                && left_width >= 0.0
                && right_width >= 0.0,
            "Native slice {crp_index} has invalid geometry"
        );
        let left_edge = center - lateral * left_width;
        let right_edge = center + lateral * right_width;
        slices.push(SliceProjection {
            source: SliceSource::Native,
            source_index: crp_index,
            crp_index,
            center,
            left_edge,
            right_edge,
            width: left_width + right_width,
            elevation: center.y,
        });
    }
    Ok(slices)
}

fn vec3(bytes: &[u8], offset: usize) -> Vec3 {
    Vec3::new(
        read_f32(bytes, offset),
        read_f32(bytes, offset + 4),
        read_f32(bytes, offset + 8),
    )
}

/// Where an effective mesh comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum MeshSource {
    /// A placed world article, including imported static track geometry.
    World,
    /// A library article placed by one or more scene instances.
    Library,
}

/// Metadata for one effective article mesh.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MeshRecord {
    pub mesh_id: usize,
    pub source: MeshSource,
    /// The article's position in the source CRP article list.
    pub article_index: usize,
    /// The effective (lowest) LOD the mesh was decoded from.
    pub lod: u8,
    pub name: String,
    pub tag: u32,
    /// Whether any effective polygon is in the renderer's draw list. Generated
    /// road articles whose primitives lost [`ROAD_DRAW_FLAGS`] are collision
    /// only even though their polygons still exist.
    pub visual: bool,
    /// Whether the article contributes collision geometry.
    pub collision: bool,
}

/// One mesh vertex in the article's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct VertexRecord {
    pub mesh_id: usize,
    /// Source `vt` index: the primitive's vertex-window start plus its local
    /// index. Primitives sharing a source window share this ID.
    pub vertex_id: usize,
    pub position: Vec3,
}

/// One source polygon with its ordered corner IDs and optional per-corner UVs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PolygonRecord {
    pub mesh_id: usize,
    pub polygon_id: usize,
    /// Source `vt` IDs in the primitive's own corner order: three for a
    /// triangle or four for a quad. Winding is not flipped.
    pub vertex_ids: Vec<usize>,
    /// Per-corner UVs parallel to `vertex_ids`; `None` when the source
    /// primitive carries no UV stream.
    pub uvs: Option<Vec<[f32; 2]>>,
    pub material: u16,
    /// The primitive's position in the source article's primitive list.
    pub primitive_index: usize,
}

/// One effective source article whose geometry is projected.
///
/// `geometry` must be the **unbaked** article-local CRP source. The article's
/// static placement (`tr`) is intentionally absent: committed
/// [`InstanceRecord::transform`] values are the effective local-to-world
/// matrices and are applied exactly once by consumers, never baked into these
/// vertex positions.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SourceArticle<'a> {
    pub source: MeshSource,
    pub article_index: usize,
    /// Whether the article's bundle contributes collision geometry.
    pub collides: bool,
    pub geometry: &'a ArticleGeometry,
}

/// One effective placement of a mesh in world space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InstanceRecord {
    pub object_id: usize,
    pub mesh_id: usize,
    /// Local-to-world transform, including pending object edits.
    pub transform: Mat4,
}

/// Coverage diagnostics that prevent a partial projection from claiming
/// complete geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProjectionDiagnostics {
    /// Effective-LOD primitives the source decoder skipped as unsupported.
    pub skipped_primitives: usize,
    /// Committed objects whose mesh is not part of the effective geometry.
    pub missing_instances: usize,
}

impl ProjectionDiagnostics {
    pub(crate) fn is_complete(self) -> bool {
        self.skipped_primitives == 0 && self.missing_instances == 0
    }
}

/// Effective track meshes, indexed polygons and object instances from one
/// snapshot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GeometryProjection {
    pub meshes: Vec<MeshRecord>,
    pub vertices: Vec<VertexRecord>,
    pub polygons: Vec<PolygonRecord>,
    pub instances: Vec<InstanceRecord>,
    pub diagnostics: ProjectionDiagnostics,
}

/// Projects the effective source meshes and every committed object placement.
///
/// Mesh IDs follow the source order: world articles first, then library
/// articles, preserving the input order within each group. Vertices and
/// polygons keep their source identities and numbering within a mesh. Library
/// meshes are stored once and referenced by every placed instance. Repeated
/// library tags resolve to the first article that actually carries polygons,
/// mirroring [`crate::import::drawable_articles`].
pub(crate) fn project_geometry(
    articles: &[SourceArticle<'_>],
    objects: &[Object],
) -> Result<GeometryProjection> {
    let mut meshes = Vec::with_capacity(articles.len());
    let mut vertices = Vec::new();
    let mut polygons = Vec::new();
    let mut skipped_primitives = 0;
    for source in [MeshSource::World, MeshSource::Library] {
        for article in articles.iter().filter(|article| article.source == source) {
            project_article(
                article,
                &mut meshes,
                &mut vertices,
                &mut polygons,
                &mut skipped_primitives,
            )?;
        }
    }

    let meshes_with_polygons: HashSet<_> = polygons.iter().map(|polygon| polygon.mesh_id).collect();
    let mut world_meshes = HashMap::new();
    let mut library_meshes = HashMap::new();
    for mesh in &meshes {
        // Empty articles cannot host an addressable instance. Library tags
        // resolve only against articles with actual polygons, like
        // `import::drawable_articles`'s empty check.
        if !meshes_with_polygons.contains(&mesh.mesh_id) {
            continue;
        }
        match mesh.source {
            MeshSource::World => {
                world_meshes
                    .entry(mesh.article_index)
                    .or_insert(mesh.mesh_id);
            }
            MeshSource::Library => {
                library_meshes.entry(mesh.tag).or_insert(mesh.mesh_id);
            }
        }
    }
    let mut instances = Vec::new();
    let mut missing_instances = 0;
    for object in objects.iter().filter(|object| !object.deleted) {
        let mesh_id = match object.source {
            MeshKey::Crp(article_index) => world_meshes.get(&article_index).copied(),
            MeshKey::Scn(tag) => library_meshes.get(&tag).copied(),
        };
        match mesh_id {
            // `model()` is the baked effective placement. Source vertices are
            // unbaked, so the matrix is recorded once and never composed with
            // the article transform again.
            Some(mesh_id) => instances.push(InstanceRecord {
                object_id: object.id,
                mesh_id,
                transform: object.model(),
            }),
            None => missing_instances += 1,
        }
    }

    Ok(GeometryProjection {
        meshes,
        vertices,
        polygons,
        instances,
        diagnostics: ProjectionDiagnostics {
            skipped_primitives,
            missing_instances,
        },
    })
}

fn project_article(
    input: &SourceArticle<'_>,
    meshes: &mut Vec<MeshRecord>,
    vertices: &mut Vec<VertexRecord>,
    polygons: &mut Vec<PolygonRecord>,
    skipped_primitives: &mut usize,
) -> Result<()> {
    let Some(lod) = input
        .geometry
        .primitives
        .iter()
        .map(|primitive| primitive.lod)
        .min()
    else {
        return Ok(());
    };
    let mesh_id = meshes.len();
    let name = input.geometry.name.clone();
    let tag = input
        .geometry
        .base
        .as_ref()
        .map_or(0, |base| base.tag_u32());
    let generated_road = is_generated_road(&name, tag);
    let mut source_vertices = HashSet::new();
    let mut polygon_count = 0;
    let mut draws = false;
    for (primitive_index, primitive) in input
        .geometry
        .primitives
        .iter()
        .enumerate()
        .filter(|(_, primitive)| primitive.lod == lod)
    {
        let Some(corners) = source_corners(primitive, skipped_primitives) else {
            continue;
        };
        let window = usize::try_from(primitive.vt_first)
            .context("Source vertex window is not addressable")?;
        for (local, position) in primitive.positions.iter().enumerate() {
            let vertex_id = window
                .checked_add(local)
                .context("Source vertex ID overflows")?;
            if source_vertices.insert(vertex_id) {
                vertices.push(VertexRecord {
                    mesh_id,
                    vertex_id,
                    position: Vec3::from(*position),
                });
            }
        }
        draws |= primitive.flags & ROAD_DRAW_FLAGS != 0;
        let corners_per_polygon = if primitive.prim_type == prim_type::QUADS {
            4
        } else {
            3
        };
        for corners in corners.chunks_exact(corners_per_polygon) {
            let mut vertex_ids = Vec::with_capacity(corners_per_polygon);
            let mut uvs =
                (!primitive.uvs.is_empty()).then(|| Vec::with_capacity(corners_per_polygon));
            for &corner in corners {
                let local = primitive
                    .vertex_indices
                    .get(corner)
                    .map_or(corner, |&index| usize::from(index));
                let vertex_id = window
                    .checked_add(local)
                    .context("Source vertex ID overflows")?;
                ensure!(
                    source_vertices.contains(&vertex_id),
                    "Article {} primitive {primitive_index} references source vertex {vertex_id} outside its window",
                    input.article_index
                );
                vertex_ids.push(vertex_id);
                if let Some(uvs) = uvs.as_mut() {
                    let uv_index = primitive
                        .uv_indices
                        .get(corner)
                        .map_or(corner, |&index| usize::from(index));
                    let uv = primitive.uvs.get(uv_index).with_context(|| {
                        format!(
                            "Article {} primitive {primitive_index} references UV {uv_index} outside its {} UVs",
                            input.article_index,
                            primitive.uvs.len()
                        )
                    })?;
                    uvs.push(*uv);
                }
            }
            polygons.push(PolygonRecord {
                mesh_id,
                polygon_id: polygon_count,
                vertex_ids,
                uvs,
                material: primitive.material,
                primitive_index,
            });
            polygon_count += 1;
        }
    }
    meshes.push(MeshRecord {
        mesh_id,
        source: input.source,
        article_index: input.article_index,
        lod,
        name,
        tag,
        visual: polygon_count > 0 && (!generated_road || draws),
        collision: input.collides && polygon_count > 0,
    });
    Ok(())
}

/// Raw corner positions of a primitive's expanded polygons, in the primitive's
/// own index-array positions. Quads stay a single four-corner polygon.
fn source_corners(primitive: &Primitive, skipped: &mut usize) -> Option<Vec<usize>> {
    let sequence = if primitive.colors.is_empty() {
        primitive.positions.len()
    } else {
        primitive.colors.len().min(primitive.positions.len())
    };
    let corners = match (primitive.prim_type, primitive.vertex_indices.is_empty()) {
        (prim_type::LIST, false) if primitive.vertex_indices.len().is_multiple_of(3) => {
            (0..primitive.vertex_indices.len()).collect()
        }
        (prim_type::LIST, true) if sequence.is_multiple_of(3) => (0..sequence).collect(),
        (prim_type::STRIP, false) => strip_corners(primitive.vertex_indices.len(), |index| {
            usize::from(primitive.vertex_indices[index])
        }),
        (prim_type::STRIP, true) => strip_corners(sequence, |index| index),
        (prim_type::QUADS, true) if sequence.is_multiple_of(4) => (0..sequence).collect(),
        _ => {
            *skipped += 1;
            return None;
        }
    };
    Some(corners)
}

/// Expand a triangle strip into triangle corner positions in the file's order,
/// dropping degenerate triangles that stitch separate strips together.
fn strip_corners(count: usize, index_at: impl Fn(usize) -> usize) -> Vec<usize> {
    let mut corners = Vec::new();
    for corner in 0..count.saturating_sub(2) {
        let triangle = if corner % 2 == 0 {
            [corner, corner + 1, corner + 2]
        } else {
            [corner + 1, corner, corner + 2]
        };
        let [a, b, c] = triangle.map(&index_at);
        if a == b || b == c || a == c {
            continue;
        }
        corners.extend_from_slice(&triangle);
    }
    corners
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::{ROAD_DRAW_FLAGS, is_generated_road, road_crp},
        crp_export::{NewPart, primitive_parts, sort_parts, static_circuit, write_circuit},
        objects::{Object, Transform, read_crp, read_scn},
    };
    use nfs_assets::{
        mesh::article_parts,
        track::{ArticleMeshes, TrackGeometry},
    };
    use nfs_formats::crp::{ArticleGeometry, Primitive, prim_type, tags};
    use std::collections::HashSet;

    fn banked_circuit() -> Circuit {
        let edges: Vec<[[f32; 3]; 2]> = (0..96)
            .map(|index| {
                let angle = std::f32::consts::TAU * index as f32 / 96.0;
                let (sin, cos) = angle.sin_cos();
                let width = 10.0 + 2.0 * (3.0 * angle).cos();
                let inner = 92.0 + 3.0 * (2.0 * angle).sin();
                let elevation = 1.0 + 2.0 * (2.0 * angle).cos();
                [
                    [inner * cos, elevation - 0.6, inner * sin],
                    [
                        (inner + width) * cos,
                        elevation + 0.8,
                        (inner + width) * sin,
                    ],
                ]
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "id": "banked_fixture",
            "road_edges": edges,
        }))
        .unwrap()
    }

    fn template() -> Vec<u8> {
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        write_circuit(
            vec![vec![NewPart::level(tags::NAME, b"Template\0".to_vec())]],
            vec![
                NewPart::part(tags::MT, 0, 1, material),
                NewPart::part(tags::SN, 0, 1, b"template.fsh\0".to_vec()),
            ],
        )
        .unwrap()
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "{actual} differs from {expected}"
        );
    }

    #[test]
    fn authored_and_native_slices_agree_across_a_shifted_start() {
        let circuit = banked_circuit();
        let slices = circuit.slices().unwrap();
        let count = slices.len();
        let start = count / 3 + 1;
        assert!(start > 0 && start < count);

        let authored = project_authored(&circuit, start).unwrap();
        assert_eq!(authored.len(), count);
        assert!(
            authored
                .iter()
                .all(|slice| slice.source == SliceSource::Authored)
        );
        for (route_index, slice) in authored.iter().enumerate() {
            assert_eq!(slice.source_index, route_index);
            assert_eq!(slice.crp_index, (route_index + count - start) % count);
            assert_eq!(slice.center, slices[route_index].center);
            assert_eq!(slice.elevation, slice.center.y);
            assert_close(
                slice.width,
                slices[route_index]
                    .left_edge
                    .distance(slices[route_index].right_edge),
            );
        }

        let crp = road_crp(&template(), &slices, &circuit.id, &vec![1; count], start).unwrap();
        let parsed = Crp::parse(&crp).unwrap();
        let native = project_native(&parsed, &crp).unwrap();
        assert_eq!(native.len(), count);
        for (crp_index, slice) in native.iter().enumerate() {
            let route_index = (start + crp_index) % count;
            let expected = authored[route_index];
            assert_eq!(slice.source, SliceSource::Native);
            assert_eq!(slice.source_index, crp_index);
            assert_eq!(slice.crp_index, crp_index);
            assert_eq!(slice.center, expected.center);
            assert_eq!(slice.elevation, expected.elevation);
            assert_close(slice.width, expected.width);
            assert_close(slice.width, slice.left_edge.distance(slice.right_edge));
        }
        assert_eq!(native[0].center, authored[start].center);
        assert_eq!(native[count - start].center, authored[0].center);
        assert_ne!(native[0].center, authored[0].center);

        assert!(
            authored
                .iter()
                .any(|slice| slice.right_edge.y - slice.left_edge.y > 1.0)
        );
        assert!(
            authored
                .windows(2)
                .any(|pair| (pair[0].elevation - pair[1].elevation).abs() > 0.01)
        );
        assert!(
            authored
                .windows(2)
                .any(|pair| (pair[0].width - pair[1].width).abs() > 0.1)
        );
    }

    fn decode_articles(crp: &Crp, data: &[u8]) -> (Vec<ArticleMeshes>, usize) {
        let articles = crp.articles(data).unwrap();
        let mut skipped = 0;
        let mut decoded = Vec::with_capacity(articles.len());
        for (index, article) in articles.iter().enumerate() {
            let geometry = crp.article_geometry(data, article).unwrap();
            let mut lod_numbers: Vec<u8> = geometry.primitives.iter().map(|p| p.lod).collect();
            lod_numbers.sort_unstable();
            lod_numbers.dedup();
            let lods = lod_numbers
                .into_iter()
                .map(|lod| (lod, article_parts(&geometry, lod, &mut skipped)))
                .collect();
            decoded.push(ArticleMeshes {
                name: geometry.name.clone(),
                lods,
                transform: geometry
                    .transform
                    .map(|transform| Mat4::from_cols_array(&transform))
                    .unwrap_or(Mat4::IDENTITY),
                tag: geometry.base.as_ref().map_or(0, |base| base.tag_u32()),
                animation: None,
                index,
                collides: true,
            });
        }
        (decoded, skipped)
    }

    fn decode_raw(crp: &Crp, data: &[u8]) -> Vec<ArticleGeometry> {
        crp.articles(data)
            .unwrap()
            .iter()
            .map(|article| crp.article_geometry(data, article).unwrap())
            .collect()
    }

    fn source_articles<'a>(
        source: MeshSource,
        articles: &'a [ArticleMeshes],
        raw: &'a [ArticleGeometry],
    ) -> Vec<SourceArticle<'a>> {
        assert_eq!(articles.len(), raw.len());
        articles
            .iter()
            .zip(raw)
            .map(|(article, geometry)| SourceArticle {
                source,
                article_index: article.index,
                collides: article.collides,
                geometry,
            })
            .collect()
    }

    fn library_parts(primitives: &[Primitive], tag: u32, name: &str) -> Vec<NewPart> {
        let mut base = vec![0; 112];
        base[0..4].copy_from_slice(&0x8000u32.to_le_bytes());
        base[12..16].copy_from_slice(&1u32.to_le_bytes());
        base[16..20].copy_from_slice(&1u32.to_le_bytes());
        base[68..72].copy_from_slice(&tag.to_le_bytes());
        base[100..104].copy_from_slice(&1u32.to_le_bytes());
        base[106..108].copy_from_slice(&0x0fffu16.to_le_bytes());
        base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, format!("{name}\0").into_bytes()),
        ];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[2..]);
        parts
    }

    fn library_crp(source: &ArticleGeometry, tag: u32) -> Vec<u8> {
        write_circuit(
            vec![library_parts(&source.primitives[..1], tag, "Library")],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap()
    }

    fn quad_primitive(material: u16) -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::QUADS,
            flags: 0x0202,
            material,
            key_hi: 0x8000,
            sphere: [1.0, 0.0, 1.0, 2.0],
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 0.0, 2.0],
                [0.0, 0.0, 2.0],
            ],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 4],
            vertex_indices: vec![],
            uv_indices: vec![],
            vt_first: 0,
        }
    }

    fn prop_scene(tag: u32) -> Vec<u8> {
        format!(
            "GEOM_ELEMENT 5\n\
             10 2 30\n\
             1 0 0 0 1 0 0 0 1\n\
             0 {tag} 0 0 -1 1 1 100 200 50\n\
             Prop A\n\n\
             GEOM_ELEMENT 5\n\
             -40 5 60\n\
             0 1 0 -1 0 0 0 0 1\n\
             0 {tag} 0 0 -1 1 1 50 50 50\n\
             Prop B\n"
        )
        .into_bytes()
    }

    #[test]
    fn effective_meshes_reconstruct_indexed_polygons() {
        let circuit = banked_circuit();
        let slices = circuit.slices().unwrap();
        let start = slices.len() / 3 + 1;
        let road = road_crp(
            &template(),
            &slices,
            &circuit.id,
            &vec![1; slices.len()],
            start,
        )
        .unwrap();
        let road_parsed = Crp::parse(&road).unwrap();
        let (world, skipped) = decode_articles(&road_parsed, &road);
        assert!(!world.is_empty());
        assert_eq!(skipped, 0);
        let world_raw = decode_raw(&road_parsed, &road);

        let prop = u32::from_le_bytes(*b"PROP");
        let library = library_crp(&world_raw[0], prop);
        let library_parsed = Crp::parse(&library).unwrap();
        let (library_articles, skipped) = decode_articles(&library_parsed, &library);
        assert_eq!(library_articles.len(), 1);
        assert_eq!(skipped, 0);
        let library_raw = decode_raw(&library_parsed, &library);

        let geometry = TrackGeometry {
            world,
            library: library_articles,
            instances: Vec::new(),
            skipped_primitives: 0,
        };
        let mut objects = Vec::new();
        read_crp(&road_parsed, &road, &geometry, &mut objects).unwrap();
        read_scn(&prop_scene(prop), &mut objects).unwrap();
        assert_eq!(objects.len(), geometry.world.len() + 2);

        let mut sources = source_articles(MeshSource::World, &geometry.world, &world_raw);
        sources.extend(source_articles(
            MeshSource::Library,
            &geometry.library,
            &library_raw,
        ));
        let projection = project_geometry(&sources, &objects).unwrap();
        assert_eq!(projection.meshes.len(), sources.len());
        assert!(projection.diagnostics.is_complete());

        let mut positions = HashMap::new();
        let mut seen_vertices = HashSet::new();
        for vertex in &projection.vertices {
            assert!(seen_vertices.insert((vertex.mesh_id, vertex.vertex_id)));
            positions.insert((vertex.mesh_id, vertex.vertex_id), vertex.position);
        }

        let mut total_polygons = 0;
        for source in &sources {
            let mesh = projection
                .meshes
                .iter()
                .find(|mesh| {
                    mesh.source == source.source && mesh.article_index == source.article_index
                })
                .unwrap();
            assert_eq!(mesh.name, source.geometry.name);
            assert_eq!(
                mesh.tag,
                source
                    .geometry
                    .base
                    .as_ref()
                    .map_or(0, |base| base.tag_u32())
            );
            let lod = source
                .geometry
                .primitives
                .iter()
                .map(|primitive| primitive.lod)
                .min()
                .unwrap();
            assert_eq!(mesh.lod, lod);
            assert!(mesh.visual);
            assert!(mesh.collision);
            let mut actual = projection
                .polygons
                .iter()
                .filter(|polygon| polygon.mesh_id == mesh.mesh_id);
            let mut next_polygon = 0;
            for (primitive_index, primitive) in source.geometry.primitives.iter().enumerate() {
                if primitive.lod != lod {
                    continue;
                }
                // The generated fixture and the copied library article are
                // complete indexed triangle lists.
                assert_eq!(primitive.prim_type, prim_type::LIST);
                assert!(!primitive.vertex_indices.is_empty());
                let window = usize::try_from(primitive.vt_first).unwrap();
                for (triangle, corners) in primitive
                    .vertex_indices
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .enumerate()
                {
                    let polygon = actual.next().unwrap();
                    assert_eq!(polygon.polygon_id, next_polygon);
                    let mut expected_ids = Vec::new();
                    let mut expected_uvs = Vec::new();
                    for (offset, &local) in corners.iter().enumerate() {
                        let local = usize::from(local);
                        let vertex_id = window + local;
                        expected_ids.push(vertex_id);
                        assert_eq!(
                            positions[&(mesh.mesh_id, vertex_id)],
                            Vec3::from(primitive.positions[local])
                        );
                        let corner = triangle * 3 + offset;
                        let uv_index = usize::from(primitive.uv_indices[corner]);
                        expected_uvs.push(primitive.uvs[uv_index]);
                    }
                    assert_eq!(polygon.vertex_ids, expected_ids);
                    assert_eq!(polygon.uvs.as_deref(), Some(expected_uvs.as_slice()));
                    assert_eq!(polygon.material, primitive.material);
                    assert_eq!(polygon.primitive_index, primitive_index);
                    next_polygon += 1;
                }
            }
            assert!(actual.next().is_none());
            total_polygons += next_polygon;
        }
        assert_eq!(projection.polygons.len(), total_polygons);

        assert_eq!(
            projection.instances.len(),
            objects.iter().filter(|object| !object.deleted).count()
        );
        assert_eq!(projection.diagnostics.missing_instances, 0);
        let mut library_mesh_ids = HashSet::new();
        for instance in &projection.instances {
            let object = objects
                .iter()
                .find(|object| object.id == instance.object_id)
                .unwrap();
            assert!(!object.deleted);
            assert_eq!(instance.transform, object.model());
            let mesh = projection
                .meshes
                .iter()
                .find(|mesh| mesh.mesh_id == instance.mesh_id)
                .unwrap();
            match object.source {
                MeshKey::Crp(article_index) => {
                    assert_eq!(mesh.source, MeshSource::World);
                    assert_eq!(mesh.article_index, article_index);
                }
                MeshKey::Scn(tag) => {
                    assert_eq!(mesh.source, MeshSource::Library);
                    assert_eq!(mesh.tag, tag);
                    library_mesh_ids.insert(mesh.mesh_id);
                }
            }
        }
        assert_eq!(library_mesh_ids.len(), 1);
        assert_eq!(
            library_mesh_ids.into_iter().next(),
            projection
                .meshes
                .iter()
                .find(|mesh| mesh.source == MeshSource::Library)
                .map(|mesh| mesh.mesh_id)
        );

        let deleted_id = objects
            .iter()
            .find(|object| matches!(object.source, MeshKey::Scn(_)))
            .unwrap()
            .id;
        objects[deleted_id].deleted = true;
        let filtered = project_geometry(&sources, &objects).unwrap();
        assert!(
            filtered
                .instances
                .iter()
                .all(|instance| instance.object_id != deleted_id)
        );
        assert_eq!(filtered.instances.len(), projection.instances.len() - 1);
        assert_eq!(filtered.meshes.len(), projection.meshes.len());
        assert!(filtered.diagnostics.is_complete());
    }

    #[test]
    fn source_polygons_keep_quad_identity_and_shared_vertex_ids() {
        let mut quads = quad_primitive(3);
        quads.positions = vec![
            [0.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [2.0, 0.0, 2.0],
            [0.0, 0.0, 2.0],
            [4.0, 0.0, 0.0],
            [6.0, 0.0, 0.0],
            [6.0, 0.0, 2.0],
            [4.0, 0.0, 2.0],
        ];
        quads.uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [2.0, 0.0],
            [3.0, 0.0],
            [3.0, 1.0],
            [2.0, 1.0],
        ];
        quads.colors = vec![0xffff_ffff; 8];
        let indexed = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 4,
            key_hi: 0,
            sphere: [0.0; 4],
            positions: vec![
                [10.0, 0.0, 0.0],
                [11.0, 0.0, 0.0],
                [11.0, 0.0, 1.0],
                [10.0, 0.0, 1.0],
            ],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 6],
            vertex_indices: vec![1, 0, 2, 1, 2, 3],
            uv_indices: vec![1, 0, 2, 1, 2, 3],
            vt_first: 0,
        };
        let bare = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 5,
            key_hi: 0,
            sphere: [0.0; 4],
            positions: vec![[20.0, 0.0, 0.0], [21.0, 0.0, 0.0], [20.0, 0.0, 1.0]],
            normals: vec![],
            uvs: vec![],
            colors: vec![],
            vertex_indices: vec![],
            uv_indices: vec![],
            vt_first: 0,
        };
        let mut parts = vec![NewPart::level(tags::NAME, b"Primitives\0".to_vec())];
        parts.extend(primitive_parts(&[quads, indexed, bare]).unwrap());
        sort_parts(&mut parts[1..]);
        let bytes = write_circuit(
            vec![parts],
            vec![NewPart::level(tags::NAME, b"Primitives\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        assert_eq!(raw.len(), 1);
        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
        }];

        let projection = project_geometry(&sources, &[]).unwrap();
        assert_eq!(projection.meshes.len(), 1);
        assert_eq!(projection.meshes[0].name, "Primitives");
        assert_eq!(projection.meshes[0].lod, 0);
        assert!(projection.meshes[0].visual);
        assert!(projection.meshes[0].collision);
        assert_eq!(projection.vertices.len(), 15);
        assert_eq!(
            projection
                .vertices
                .iter()
                .map(|vertex| vertex.vertex_id)
                .collect::<Vec<_>>(),
            (0..15).collect::<Vec<_>>()
        );
        assert_eq!(projection.polygons.len(), 5);
        assert_eq!(projection.diagnostics.skipped_primitives, 0);
        assert!(projection.diagnostics.is_complete());

        assert_eq!(projection.polygons[0].vertex_ids, [0, 1, 2, 3]);
        assert_eq!(
            projection.polygons[0].uvs,
            Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        );
        assert_eq!(projection.polygons[0].material, 3);
        assert_eq!(projection.polygons[0].primitive_index, 0);
        assert_eq!(projection.polygons[1].vertex_ids, [4, 5, 6, 7]);
        assert_eq!(
            projection.polygons[1].uvs,
            Some(vec![[2.0, 0.0], [3.0, 0.0], [3.0, 1.0], [2.0, 1.0]])
        );
        assert_eq!(projection.polygons[1].primitive_index, 0);

        assert_eq!(projection.polygons[2].vertex_ids, [9, 8, 10]);
        assert_eq!(
            projection.polygons[2].uvs,
            Some(vec![[1.0, 0.0], [0.0, 0.0], [1.0, 1.0]])
        );
        assert_eq!(projection.polygons[2].material, 4);
        assert_eq!(projection.polygons[2].primitive_index, 1);
        assert_eq!(projection.polygons[3].vertex_ids, [9, 10, 11]);
        assert_eq!(
            projection.polygons[3].uvs,
            Some(vec![[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]])
        );
        assert_eq!(projection.polygons[3].primitive_index, 1);

        assert_eq!(projection.polygons[4].vertex_ids, [12, 13, 14]);
        assert_eq!(projection.polygons[4].uvs, None);
        assert_eq!(projection.polygons[4].material, 5);
        assert_eq!(projection.polygons[4].primitive_index, 2);

        let positions: HashMap<_, _> = projection
            .vertices
            .iter()
            .map(|vertex| (vertex.vertex_id, vertex.position))
            .collect();
        assert_eq!(positions[&0], Vec3::new(0.0, 0.0, 0.0));
        assert_eq!(positions[&4], Vec3::new(4.0, 0.0, 0.0));
        assert_eq!(positions[&8], Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(positions[&9], Vec3::new(11.0, 0.0, 0.0));
        assert_eq!(positions[&12], Vec3::new(20.0, 0.0, 0.0));
        for polygon in &projection.polygons[2..4] {
            assert!(polygon.vertex_ids.contains(&9));
            assert!(polygon.vertex_ids.contains(&10));
        }
    }

    #[test]
    fn instance_transform_applies_effective_placement_once() {
        let prop = u32::from_le_bytes(*b"PROP");
        let bytes = write_circuit(
            vec![library_parts(&[quad_primitive(9)], prop, "Prop")],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        let sources = [SourceArticle {
            source: MeshSource::Library,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
        }];
        let mut object = Object::scene_placement(
            3,
            "Prop".into(),
            "Prop".into(),
            prop,
            Transform {
                position: [4.0, 5.0, 6.0],
                rotation_degrees: [0.0, 90.0, 0.0],
            },
        );

        let first = project_geometry(&sources, std::slice::from_ref(&object)).unwrap();
        let local = first
            .vertices
            .iter()
            .find(|vertex| vertex.vertex_id == 2)
            .unwrap()
            .position;
        let instance = first.instances[0];
        let rotation = object.transform.rotation();
        let expected_world = Vec3::new(4.0, 5.0, 6.0) + rotation * local;
        assert!((instance.transform.transform_point3(local) - expected_world).length() < 1e-5);
        assert_eq!(
            instance.transform.w_axis.truncate(),
            Vec3::new(4.0, 5.0, 6.0)
        );

        object.transform.position[0] = 11.0;
        let moved = project_geometry(&sources, std::slice::from_ref(&object)).unwrap();
        assert_eq!(moved.vertices, first.vertices);
        let moved_instance = moved.instances[0];
        assert_eq!(
            moved_instance.transform.w_axis.truncate(),
            Vec3::new(11.0, 5.0, 6.0)
        );
        let moved_world = Vec3::new(11.0, 5.0, 6.0) + rotation * local;
        assert!((moved_instance.transform.transform_point3(local) - moved_world).length() < 1e-5);
        let moved_delta = moved_instance.transform.transform_point3(local)
            - instance.transform.transform_point3(local);
        assert!((moved_delta - Vec3::X * 7.0).length() < 1e-5);
    }

    #[test]
    fn empty_library_articles_do_not_shadow_tagged_meshes() {
        let prop = u32::from_le_bytes(*b"PROP");
        let quad = quad_primitive(7);
        let bytes = write_circuit(
            vec![
                library_parts(&[], prop, "Empty"),
                library_parts(std::slice::from_ref(&quad), prop, "Full"),
            ],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        assert_eq!(raw.len(), 2);
        let sources = [
            SourceArticle {
                source: MeshSource::Library,
                article_index: 0,
                collides: true,
                geometry: &raw[0],
            },
            SourceArticle {
                source: MeshSource::Library,
                article_index: 1,
                collides: true,
                geometry: &raw[1],
            },
        ];
        let object = Object::scene_placement(
            0,
            "Prop".into(),
            "Prop".into(),
            prop,
            Transform::new([4.0, 5.0, 6.0]),
        );

        let projection = project_geometry(&sources, std::slice::from_ref(&object)).unwrap();
        assert_eq!(projection.meshes.len(), 1);
        assert_eq!(projection.meshes[0].name, "Full");
        assert_eq!(projection.polygons.len(), 1);
        assert_eq!(projection.instances.len(), 1);
        assert_eq!(
            projection.instances[0].mesh_id,
            projection.meshes[0].mesh_id
        );
        assert_eq!(projection.diagnostics.missing_instances, 0);
        assert!(projection.diagnostics.is_complete());

        let empty = write_circuit(
            vec![library_parts(&[], prop, "Empty")],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&empty).unwrap();
        let raw = decode_raw(&parsed, &empty);
        let sources = [SourceArticle {
            source: MeshSource::Library,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
        }];
        let projection = project_geometry(&sources, &[object]).unwrap();
        assert!(projection.meshes.is_empty());
        assert!(projection.instances.is_empty());
        assert_eq!(projection.diagnostics.missing_instances, 1);
        assert!(!projection.diagnostics.is_complete());
    }

    #[test]
    fn collision_only_generated_road_is_not_visual() {
        let circuit = banked_circuit();
        let slices = circuit.slices().unwrap();
        let road = road_crp(&template(), &slices, &circuit.id, &vec![1; slices.len()], 0).unwrap();
        let (staged, placements) = static_circuit(&road, "collision_road", &[], false).unwrap();
        assert!(placements.is_empty());
        let parsed = Crp::parse(&staged).unwrap();
        let (articles, skipped) = decode_articles(&parsed, &staged);
        assert_eq!(skipped, 0);
        let raw = decode_raw(&parsed, &staged);
        let sources = source_articles(MeshSource::World, &articles, &raw);
        let projection = project_geometry(&sources, &[]).unwrap();
        assert!(projection.diagnostics.is_complete());

        let collision = projection
            .meshes
            .iter()
            .find(|mesh| is_generated_road(&mesh.name, mesh.tag))
            .unwrap();
        assert!(collision.collision);
        assert!(!collision.visual);
        assert!(
            projection
                .polygons
                .iter()
                .any(|polygon| polygon.mesh_id == collision.mesh_id)
        );
        let collision_raw = &raw[collision.article_index];
        assert!(!collision_raw.primitives.is_empty());
        assert!(
            collision_raw
                .primitives
                .iter()
                .all(|primitive| primitive.flags & ROAD_DRAW_FLAGS == 0)
        );

        let visual = projection
            .meshes
            .iter()
            .find(|mesh| mesh.name.starts_with("Circuit surface "))
            .unwrap();
        assert!(visual.visual);
        assert!(
            projection
                .polygons
                .iter()
                .any(|polygon| polygon.mesh_id == visual.mesh_id)
        );
    }

    #[test]
    fn skipped_primitives_are_reported_as_incomplete() {
        let supported = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 1,
            key_hi: 0x8000,
            sphere: [2.0, 0.0, 2.0, 3.0],
            positions: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [4.0, 0.0, 4.0],
                [0.0, 0.0, 4.0],
            ],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 6],
            vertex_indices: vec![0, 1, 2, 0, 2, 3],
            uv_indices: vec![0, 1, 2, 0, 2, 3],
            vt_first: 0,
        };
        let mut unsupported = supported.clone();
        unsupported.prim_type = 2;
        let mut parts = vec![NewPart::level(tags::NAME, b"Mixed\0".to_vec())];
        parts.extend(primitive_parts(&[supported, unsupported]).unwrap());
        sort_parts(&mut parts[1..]);
        let bytes = write_circuit(
            vec![parts],
            vec![NewPart::level(tags::NAME, b"Mixed\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
        }];

        let projection = project_geometry(&sources, &[]).unwrap();
        assert_eq!(projection.vertices.len(), 4);
        assert_eq!(projection.polygons.len(), 2);
        assert!(
            projection
                .polygons
                .iter()
                .all(|polygon| polygon.primitive_index == 0)
        );
        assert_eq!(projection.diagnostics.skipped_primitives, 1);
        assert_eq!(projection.diagnostics.missing_instances, 0);
        assert!(!projection.diagnostics.is_complete());
        assert!(projection.meshes[0].visual);
        assert!(projection.meshes[0].collision);

        let positions: HashMap<_, _> = projection
            .vertices
            .iter()
            .map(|vertex| (vertex.vertex_id, vertex.position))
            .collect();
        let reconstructed = projection
            .polygons
            .iter()
            .map(|polygon| {
                polygon
                    .vertex_ids
                    .iter()
                    .map(|vertex_id| positions[vertex_id])
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            reconstructed,
            [
                [
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(4.0, 0.0, 0.0),
                    Vec3::new(4.0, 0.0, 4.0),
                ],
                [
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(4.0, 0.0, 4.0),
                    Vec3::new(0.0, 0.0, 4.0),
                ],
            ]
        );
    }
}
