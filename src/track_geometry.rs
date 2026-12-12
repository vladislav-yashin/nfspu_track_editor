//! Read-only projections of authored and native track geometry.
//!
//! Authored slices stay in route order and carry the index they take in the
//! start-rotated native `SimD` table. Native slices keep the table's own order
//! and derive their edges from the independent side widths.
//!
//! Meshes are projected from the effective lowest LOD of every article. Their
//! vertices and indexed polygons keep the source article, primitive, material
//! and transform identities used by the editor and future mesh tools.

use crate::{
    circuit::Circuit,
    objects::{MeshKey, Object},
};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_assets::track::{ArticleMeshes, TrackGeometry};
use nfs_formats::{bytes::read_f32, crp::Crp};
use std::collections::HashMap;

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
    /// Whether the article carries drawable geometry.
    pub visual: bool,
    /// Whether the article contributes collision geometry.
    pub collision: bool,
}

/// One mesh vertex in the article's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct VertexRecord {
    pub mesh_id: usize,
    pub vertex_id: usize,
    pub position: Vec3,
}

/// One indexed triangle with its own corner UVs and material binding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PolygonRecord {
    pub mesh_id: usize,
    pub polygon_id: usize,
    pub vertex_ids: [usize; 3],
    pub uvs: [[f32; 2]; 3],
    pub material: u16,
    /// The primitive's position in the source article's primitive list.
    pub primitive_index: usize,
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
    /// Primitives the track decoder skipped as unsupported.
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
/// articles, each in CRP article order. Vertices and polygons are numbered
/// within their mesh. Library meshes are stored once and referenced by every
/// placed instance.
pub(crate) fn project_geometry(
    geometry: &TrackGeometry,
    objects: &[Object],
) -> Result<GeometryProjection> {
    let mut meshes = Vec::with_capacity(geometry.world.len() + geometry.library.len());
    let mut vertices = Vec::new();
    let mut polygons = Vec::new();
    for (source, articles) in [
        (MeshSource::World, geometry.world.as_slice()),
        (MeshSource::Library, geometry.library.as_slice()),
    ] {
        for article in articles {
            project_article(source, article, &mut meshes, &mut vertices, &mut polygons)?;
        }
    }

    let mut world_meshes = HashMap::new();
    let mut library_meshes = HashMap::new();
    for mesh in &meshes {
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
            skipped_primitives: geometry.skipped_primitives,
            missing_instances,
        },
    })
}

fn project_article(
    source: MeshSource,
    article: &ArticleMeshes,
    meshes: &mut Vec<MeshRecord>,
    vertices: &mut Vec<VertexRecord>,
    polygons: &mut Vec<PolygonRecord>,
) -> Result<()> {
    let mesh_id = meshes.len();
    let (lod, parts) = match article.lods.first() {
        Some((lod, parts)) => (*lod, parts.as_slice()),
        None => (0, article.meshes()),
    };
    let mut vertex_count = 0;
    let mut polygon_count = 0;
    for part in parts {
        ensure!(
            part.prim_index != usize::MAX,
            "Article {} primitive has no source identity",
            article.index
        );
        ensure!(
            part.mesh.indices.len() % 3 == 0,
            "Article {} primitive {} does not contain complete triangles",
            article.index,
            part.prim_index
        );
        let first_vertex = vertex_count;
        for vertex in &part.mesh.vertices {
            vertices.push(VertexRecord {
                mesh_id,
                vertex_id: vertex_count,
                position: Vec3::from(vertex.position),
            });
            vertex_count += 1;
        }
        for triangle in part.mesh.indices.as_chunks::<3>().0 {
            let mut vertex_ids = [0; 3];
            let mut uvs = [[0.0; 2]; 3];
            for (corner, &index) in triangle.iter().enumerate() {
                let local =
                    usize::try_from(index).context("Mesh vertex index is not addressable")?;
                let vertex = part.mesh.vertices.get(local).with_context(|| {
                    format!(
                        "Article {} primitive {} references vertex {local} outside its {} vertices",
                        article.index,
                        part.prim_index,
                        part.mesh.vertices.len()
                    )
                })?;
                vertex_ids[corner] = first_vertex + local;
                uvs[corner] = vertex.uv;
            }
            polygons.push(PolygonRecord {
                mesh_id,
                polygon_id: polygon_count,
                vertex_ids,
                uvs,
                material: part.material,
                primitive_index: part.prim_index,
            });
            polygon_count += 1;
        }
    }
    meshes.push(MeshRecord {
        mesh_id,
        source,
        article_index: article.index,
        lod,
        name: article.name.clone(),
        tag: article.tag,
        visual: polygon_count > 0,
        collision: article.collides,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        circuit::road_crp,
        crp_export::{NewPart, primitive_parts, sort_parts, write_circuit},
        objects::{read_crp, read_scn},
    };
    use nfs_assets::mesh::article_parts;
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

    fn library_crp(source: &ArticleGeometry, tag: u32) -> Vec<u8> {
        let mut base = vec![0; 112];
        base[0..4].copy_from_slice(&0x8000u32.to_le_bytes());
        base[12..16].copy_from_slice(&1u32.to_le_bytes());
        base[16..20].copy_from_slice(&1u32.to_le_bytes());
        base[68..72].copy_from_slice(&tag.to_le_bytes());
        base[100..104].copy_from_slice(&1u32.to_le_bytes());
        base[106..108].copy_from_slice(&0x0fffu16.to_le_bytes());
        base[110..112].copy_from_slice(&u16::MAX.to_le_bytes());
        let primitives = source
            .primitives
            .iter()
            .take(1)
            .cloned()
            .collect::<Vec<_>>();
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, b"Library\0".to_vec()),
        ];
        parts.extend(primitive_parts(&primitives).unwrap());
        sort_parts(&mut parts[2..]);
        write_circuit(
            vec![parts],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap()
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
        let road_crp_parsed = Crp::parse(&road).unwrap();
        let (world, mut skipped) = decode_articles(&road_crp_parsed, &road);
        assert!(!world.is_empty());

        let road_articles = road_crp_parsed.articles(&road).unwrap();
        let source = road_crp_parsed
            .article_geometry(&road, &road_articles[0])
            .unwrap();
        let prop = u32::from_le_bytes(*b"PROP");
        let library = library_crp(&source, prop);
        let library_crp_parsed = Crp::parse(&library).unwrap();
        let (library_articles, library_skipped) = decode_articles(&library_crp_parsed, &library);
        assert_eq!(library_articles.len(), 1);
        skipped += library_skipped;

        let geometry = TrackGeometry {
            world,
            library: library_articles,
            instances: Vec::new(),
            skipped_primitives: skipped,
        };
        assert_eq!(geometry.skipped_primitives, 0);

        let mut objects = Vec::new();
        read_crp(&road_crp_parsed, &road, &geometry, &mut objects).unwrap();
        read_scn(&prop_scene(prop), &mut objects).unwrap();
        assert_eq!(objects.len(), geometry.world.len() + 2);

        let projection = project_geometry(&geometry, &objects).unwrap();
        assert_eq!(
            projection.meshes.len(),
            geometry.world.len() + geometry.library.len()
        );
        assert!(projection.diagnostics.is_complete());

        let sources: Vec<(MeshSource, &ArticleMeshes)> = geometry
            .world
            .iter()
            .map(|article| (MeshSource::World, article))
            .chain(
                geometry
                    .library
                    .iter()
                    .map(|article| (MeshSource::Library, article)),
            )
            .collect();
        let mut positions = HashMap::new();
        let mut seen_vertices = HashSet::new();
        for vertex in &projection.vertices {
            assert!(seen_vertices.insert((vertex.mesh_id, vertex.vertex_id)));
            positions.insert((vertex.mesh_id, vertex.vertex_id), vertex.position);
        }

        let mut used_vertices = HashSet::new();
        let mut expected_triangles = Vec::new();
        let mut next_polygon = HashMap::new();
        for (source, article) in &sources {
            let mesh = projection
                .meshes
                .iter()
                .find(|mesh| mesh.source == *source && mesh.article_index == article.index)
                .unwrap();
            assert_eq!(mesh.name, article.name);
            assert_eq!(mesh.tag, article.tag);
            assert_eq!(mesh.lod, article.lods[0].0);
            assert!(mesh.visual);
            assert!(mesh.collision);
            for part in article.meshes() {
                for triangle in part.mesh.indices.as_chunks::<3>().0 {
                    let mut expected_positions = [Vec3::ZERO; 3];
                    let mut uvs = [[0.0; 2]; 3];
                    for (corner, &index) in triangle.iter().enumerate() {
                        let vertex = part.mesh.vertices[usize::try_from(index).unwrap()];
                        expected_positions[corner] = Vec3::from(vertex.position);
                        uvs[corner] = vertex.uv;
                    }
                    let polygon_id = next_polygon.entry(mesh.mesh_id).or_insert(0);
                    expected_triangles.push((
                        mesh.mesh_id,
                        *polygon_id,
                        expected_positions,
                        uvs,
                        part.material,
                        part.prim_index,
                    ));
                    *polygon_id += 1;
                }
            }
        }
        assert_eq!(projection.polygons.len(), expected_triangles.len());
        for (polygon, expected) in projection.polygons.iter().zip(expected_triangles) {
            assert_eq!(
                (polygon.mesh_id, polygon.polygon_id),
                (expected.0, expected.1)
            );
            let reconstructed = polygon
                .vertex_ids
                .map(|vertex_id| positions[&(polygon.mesh_id, vertex_id)]);
            assert_eq!(reconstructed, expected.2);
            assert_eq!(polygon.uvs, expected.3);
            assert_eq!(polygon.material, expected.4);
            assert_eq!(polygon.primitive_index, expected.5);
            for vertex_id in polygon.vertex_ids {
                assert!(used_vertices.insert((polygon.mesh_id, vertex_id)));
            }
        }
        assert_eq!(used_vertices.len(), projection.vertices.len());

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

        let moved_id = objects
            .iter()
            .find(|object| matches!(object.source, MeshKey::Scn(_)))
            .unwrap()
            .id;
        objects[moved_id].transform.position[0] += 7.0;
        let moved = project_geometry(&geometry, &objects).unwrap();
        let moved_instance = moved
            .instances
            .iter()
            .find(|instance| instance.object_id == moved_id)
            .unwrap();
        assert_eq!(moved_instance.transform, objects[moved_id].model());
        assert_ne!(
            moved_instance.transform,
            projection
                .instances
                .iter()
                .find(|instance| instance.object_id == moved_id)
                .unwrap()
                .transform
        );

        objects[moved_id].deleted = true;
        let filtered = project_geometry(&geometry, &objects).unwrap();
        assert!(
            filtered
                .instances
                .iter()
                .all(|instance| instance.object_id != moved_id)
        );
        assert_eq!(filtered.instances.len(), projection.instances.len() - 1);
        assert_eq!(filtered.meshes.len(), projection.meshes.len());
        assert!(filtered.diagnostics.is_complete());
    }

    #[test]
    fn skipped_primitives_are_reported_as_incomplete() {
        let positions = vec![
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 0.0, 4.0],
            [0.0, 0.0, 4.0],
        ];
        let supported = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 1,
            key_hi: 0x8000,
            sphere: [2.0, 0.0, 2.0, 3.0],
            positions: positions.clone(),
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
        let articles = parsed.articles(&bytes).unwrap();
        let geometry = parsed.article_geometry(&bytes, &articles[0]).unwrap();
        let mut skipped = 0;
        let meshes = article_parts(&geometry, 0, &mut skipped);
        assert_eq!(skipped, 1);
        let article = ArticleMeshes {
            name: geometry.name.clone(),
            lods: vec![(0, meshes)],
            transform: Mat4::IDENTITY,
            tag: 0,
            animation: None,
            index: 0,
            collides: true,
        };
        let track = TrackGeometry {
            world: vec![article],
            library: vec![],
            instances: vec![],
            skipped_primitives: skipped,
        };

        let projection = project_geometry(&track, &[]).unwrap();
        assert_eq!(projection.vertices.len(), 6);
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

        let reconstructed = projection
            .polygons
            .iter()
            .map(|polygon| {
                polygon
                    .vertex_ids
                    .map(|vertex_id| projection.vertices[vertex_id].position)
            })
            .collect::<Vec<_>>();
        assert_eq!(
            reconstructed,
            [
                [
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(4.0, 0.0, 4.0),
                    Vec3::new(4.0, 0.0, 0.0),
                ],
                [
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(0.0, 0.0, 4.0),
                    Vec3::new(4.0, 0.0, 4.0),
                ],
            ]
        );
    }
}
