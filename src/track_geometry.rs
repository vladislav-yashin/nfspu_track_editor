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
    crp::{
        Article, ArticleGeometry, BundleKind, Crp, NO_SLOT, Primitive, PrimitiveRecord, prim_type,
        stream_kind, tags,
    },
    refpack::maybe_decompress,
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
    /// Whether the article contributes collision geometry in the editor's
    /// collision model. Only Instance and Static bundles rank, and library-base
    /// articles never do.
    pub collision: bool,
}

/// One mesh vertex in the article's local coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct VertexRecord {
    pub mesh_id: usize,
    /// Source vertex ID, assigned in first-use order per selected `vt` part.
    /// The same part identity and vertex index always share this ID; equal
    /// `vt_first` windows in different `vt` parts never do.
    pub vertex_id: usize,
    pub position: Vec3,
}

/// One source polygon with its ordered corner IDs and optional per-corner UVs.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PolygonRecord {
    pub mesh_id: usize,
    pub polygon_id: usize,
    /// Source vertex IDs in the primitive's own corner order: three for a
    /// triangle or four for a quad. Winding is not flipped.
    pub vertex_ids: Vec<usize>,
    /// Per-corner UVs parallel to `vertex_ids`; `None` when the source
    /// primitive carries no UV stream or any corner's UV is unavailable.
    pub uvs: Option<Vec<[f32; 2]>>,
    pub material: u16,
    /// The primitive's position in the source article's primitive list.
    pub primitive_index: usize,
    /// Whether this polygon is in the renderer's draw list. Generated road
    /// polygons only draw when their primitive keeps [`ROAD_DRAW_FLAGS`].
    pub visual: bool,
    /// Whether this polygon belongs to the article's collision bundle. Uses
    /// the same Instance/Static, non-library rule as
    /// [`crate::collision_probe::probe`].
    pub collision: bool,
}

/// The selected `vt` part of every primitive in an article, parallel to
/// [`ArticleGeometry::primitives`].
///
/// The pinned decoder resolves each primitive's vertex stream to the `vt`
/// part named by its stream descriptor, with a fallback to the part at the
/// primitive's own LOD (`nfs-formats::crp` `stream_bytes`). [`Primitive::vt_first`]
/// is only an offset inside the selected part, so equal first vertices in two
/// different parts are different source identities.
pub(crate) fn article_vertex_parts(
    crp: &Crp,
    data: &[u8],
    article: &Article,
) -> Result<Vec<Option<u32>>> {
    let mut parts = Vec::new();
    for part in article.parts.iter().filter(|part| part.is_part(tags::PR)) {
        let bytes = crp
            .entry_data(data, part)
            .context("Primitive record lies outside the track geometry")?;
        let record = PrimitiveRecord::parse(bytes, part.data_offset())
            .context("Cannot parse a track primitive record")?;
        let stream = record
            .streams
            .iter()
            .find(|stream| stream.kind == stream_kind::VT && stream.slot != NO_SLOT);
        let vertex_part = match stream {
            Some(stream) => {
                let selected = article.find(tags::VT, stream.lod).or_else(|| {
                    article.parts.iter().find(|candidate| {
                        candidate.is_part(tags::VT) && candidate.lod() == part.lod()
                    })
                });
                Some(
                    selected
                        .context("A primitive vertex stream has no source vt part")?
                        .entry_index(),
                )
            }
            // No vertex stream: positions are empty, so this identity is
            // never used by an emitted vertex.
            None => None,
        };
        parts.push(vertex_part);
    }
    Ok(parts)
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
    /// Whether the article's bundle contributes collision geometry in the
    /// editor's collision model.
    pub collides: bool,
    pub geometry: &'a ArticleGeometry,
    /// The source `vt` part of each primitive, parallel to
    /// `geometry.primitives`; see [`article_vertex_parts`].
    pub vertex_parts: &'a [Option<u32>],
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
    /// Corners that complete indexed triangle lists could not use because
    /// they did not form a whole triangle.
    pub omitted_corners: usize,
    /// Emitted polygons whose UV stream was incomplete; their `uvs` is `None`
    /// rather than an invented value.
    pub omitted_uv_polygons: usize,
}

impl ProjectionDiagnostics {
    pub(crate) fn is_complete(self) -> bool {
        self.skipped_primitives == 0
            && self.missing_instances == 0
            && self.omitted_corners == 0
            && self.omitted_uv_polygons == 0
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

/// Where the slice table in a [`TrackSnapshot`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceAvailability {
    /// Route order from a generated circuit.
    Authored,
    /// Native `SimD` order with edges derived from the side widths.
    Native,
    /// Neither an authored route nor a native slice table is present.
    Unavailable,
}

/// Every effective geometry section from one document revision.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TrackSnapshot {
    pub slices: Vec<SliceProjection>,
    pub slice_availability: SliceAvailability,
    pub projection: GeometryProjection,
}

/// Projects the effective slices, meshes and object placements from one
/// snapshot. Generated circuits keep their route order; installed tracks use
/// the native table. Missing native slices are reported as unavailable rather
/// than confused with an empty track.
pub(crate) fn project_track<'a>(
    route: Option<&Circuit>,
    geometry: &[u8],
    objects: &'a [&'a Object],
) -> Result<TrackSnapshot> {
    let source = if geometry.is_empty() {
        None
    } else {
        Some(maybe_decompress(geometry).context("Cannot decompress track geometry")?)
    };
    let (slices, slice_availability) = match route {
        Some(route) => {
            let slices = route.slices()?;
            let start = route.gameplay.start_slice(&slices);
            (project_authored(route, start)?, SliceAvailability::Authored)
        }
        None => match source.as_deref() {
            None => (Vec::new(), SliceAvailability::Unavailable),
            Some(data) => {
                let crp = Crp::parse(data).context("Cannot parse track geometry")?;
                if crp.level.iter().any(|entry| entry.is_level(b"SimD")) {
                    (project_native(&crp, data)?, SliceAvailability::Native)
                } else {
                    (Vec::new(), SliceAvailability::Unavailable)
                }
            }
        },
    };
    let projection = match source.as_deref() {
        Some(data) => project_source_geometry(data, objects)?,
        None => project_geometry(&[], objects.iter().copied())?,
    };
    Ok(TrackSnapshot {
        slices,
        slice_availability,
        projection,
    })
}

fn project_source_geometry<'a>(
    data: &[u8],
    objects: &'a [&'a Object],
) -> Result<GeometryProjection> {
    let crp = Crp::parse(data).context("Cannot parse track geometry")?;
    let articles = crp.articles(data).context("Cannot list track articles")?;
    let mut geometries = Vec::with_capacity(articles.len());
    let mut vertex_parts = Vec::with_capacity(articles.len());
    let mut metadata = Vec::with_capacity(articles.len());
    for (article_index, article) in articles.iter().enumerate() {
        let geometry = crp
            .article_geometry(data, article)
            .context("Cannot decode a track article")?;
        let parts = article_vertex_parts(&crp, data, article)?;
        let library = geometry.base.as_ref().is_some_and(|base| base.is_library());
        let source = if library {
            MeshSource::Library
        } else {
            MeshSource::World
        };
        // Mirror the editor's collision model in `collision_probe::probe`: only
        // Instance and Static bundles are ranked, and library-base articles are
        // excluded even from those. Generated road articles stay Static here
        // and remain colliding when they are collision-only.
        let bundle = crp
            .bundle_of(data, article)
            .context("Cannot classify a track article")?;
        let collides = matches!(bundle, BundleKind::Instance | BundleKind::Static) && !library;
        geometries.push(geometry);
        vertex_parts.push(parts);
        metadata.push((source, article_index, collides));
    }
    let sources: Vec<_> = metadata
        .iter()
        .enumerate()
        .map(
            |(index, &(source, article_index, collides))| SourceArticle {
                source,
                article_index,
                collides,
                geometry: &geometries[index],
                vertex_parts: &vertex_parts[index],
            },
        )
        .collect();
    project_geometry(&sources, objects.iter().copied())
}

/// Projects the effective source meshes and every committed object placement.
///
/// Mesh IDs follow the source order: world articles first, then library
/// articles, preserving the input order within each group. Vertices and
/// polygons keep their source identities and numbering within a mesh. Library
/// meshes are stored once and referenced by every placed instance. Repeated
/// library tags resolve to the first article that actually carries polygons,
/// mirroring [`crate::import::drawable_articles`].
pub(crate) fn project_geometry<'a>(
    articles: &[SourceArticle<'_>],
    objects: impl IntoIterator<Item = &'a Object>,
) -> Result<GeometryProjection> {
    let mut meshes = Vec::with_capacity(articles.len());
    let mut vertices = Vec::new();
    let mut polygons = Vec::new();
    let mut diagnostics = ProjectionDiagnostics::default();
    for source in [MeshSource::World, MeshSource::Library] {
        for article in articles.iter().filter(|article| article.source == source) {
            project_article(
                article,
                &mut meshes,
                &mut vertices,
                &mut polygons,
                &mut diagnostics,
            )?;
        }
    }

    let drawable_meshes: HashSet<_> = polygons.iter().map(|polygon| polygon.mesh_id).collect();
    let mut world_meshes = HashMap::new();
    let mut library_meshes = HashMap::new();
    for mesh in &meshes {
        // Empty and wholly degenerate articles cannot host an addressable
        // instance. This is the viewport's `drawable_articles` test too: an
        // article whose effective LOD produced no complete triangle is not a
        // candidate, so the first drawable library article wins.
        if !drawable_meshes.contains(&mesh.mesh_id) {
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
    for object in objects.into_iter().filter(|object| !object.deleted) {
        let mesh_id = match object.source {
            MeshKey::Crp(article_index) => world_meshes.get(&article_index).copied(),
            MeshKey::Scn(tag) => library_meshes.get(&tag).copied(),
            MeshKey::Knockable(_) | MeshKey::Retired => None,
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
            None => diagnostics.missing_instances += 1,
        }
    }

    Ok(GeometryProjection {
        meshes,
        vertices,
        polygons,
        instances,
        diagnostics,
    })
}

fn project_article(
    input: &SourceArticle<'_>,
    meshes: &mut Vec<MeshRecord>,
    vertices: &mut Vec<VertexRecord>,
    polygons: &mut Vec<PolygonRecord>,
    diagnostics: &mut ProjectionDiagnostics,
) -> Result<()> {
    ensure!(
        input.vertex_parts.len() == input.geometry.primitives.len(),
        "Article {} has {} primitives but {} source vertex parts",
        input.article_index,
        input.geometry.primitives.len(),
        input.vertex_parts.len()
    );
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
    let mut source_vertices = HashMap::<(Option<u32>, usize), usize>::new();
    let mut next_vertex_id = 0;
    let mut polygon_count = 0;
    let mut visual_polygons = 0;
    let mut collision_polygons = 0;
    for (primitive_index, primitive) in input
        .geometry
        .primitives
        .iter()
        .enumerate()
        .filter(|(_, primitive)| primitive.lod == lod)
    {
        let Some(corners) = source_corners(primitive, diagnostics) else {
            continue;
        };
        let part = input.vertex_parts[primitive_index];
        let window = usize::try_from(primitive.vt_first)
            .context("Source vertex window is not addressable")?;
        for (local, position) in primitive.positions.iter().enumerate() {
            let source_index = window
                .checked_add(local)
                .context("Source vertex index overflows")?;
            if let std::collections::hash_map::Entry::Vacant(entry) =
                source_vertices.entry((part, source_index))
            {
                let vertex_id = next_vertex_id;
                next_vertex_id += 1;
                vertices.push(VertexRecord {
                    mesh_id,
                    vertex_id,
                    position: Vec3::from(*position),
                });
                entry.insert(vertex_id);
            }
        }
        let visual = !generated_road || primitive.flags & ROAD_DRAW_FLAGS != 0;
        let collision = input.collides;
        let corners_per_polygon = if primitive.prim_type == prim_type::QUADS {
            4
        } else {
            3
        };
        for corners in corners.chunks_exact(corners_per_polygon) {
            let mut vertex_ids = Vec::with_capacity(corners_per_polygon);
            let mut uvs =
                (!primitive.uvs.is_empty()).then(|| Vec::with_capacity(corners_per_polygon));
            let mut complete_uvs = true;
            for &corner in corners {
                let local = primitive
                    .vertex_indices
                    .get(corner)
                    .map_or(corner, |&index| usize::from(index));
                let source_index = window
                    .checked_add(local)
                    .context("Source vertex index overflows")?;
                let Some(&vertex_id) = source_vertices.get(&(part, source_index)) else {
                    anyhow::bail!(
                        "Article {} primitive {primitive_index} references source vertex {source_index} outside its window",
                        input.article_index
                    );
                };
                vertex_ids.push(vertex_id);
                if let Some(uvs) = uvs.as_mut() {
                    let uv_index = primitive
                        .uv_indices
                        .get(corner)
                        .map_or(corner, |&index| usize::from(index));
                    match primitive.uvs.get(uv_index) {
                        Some(uv) => uvs.push(*uv),
                        // A partial UV stream keeps the polygon geometry but
                        // omits its UVs instead of inventing a corner value.
                        None => complete_uvs = false,
                    }
                }
            }
            let uvs = if complete_uvs {
                uvs
            } else {
                diagnostics.omitted_uv_polygons += 1;
                None
            };
            if visual {
                visual_polygons += 1;
            }
            if collision {
                collision_polygons += 1;
            }
            polygons.push(PolygonRecord {
                mesh_id,
                polygon_id: polygon_count,
                vertex_ids,
                uvs,
                material: primitive.material,
                primitive_index,
                visual,
                collision,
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
        visual: visual_polygons > 0,
        collision: collision_polygons > 0,
    });
    Ok(())
}

/// Raw corner positions of a primitive's expanded polygons, in the primitive's
/// own index-array positions. Quads stay a single four-corner polygon.
fn source_corners(
    primitive: &Primitive,
    diagnostics: &mut ProjectionDiagnostics,
) -> Option<Vec<usize>> {
    let sequence = if primitive.colors.is_empty() {
        primitive.positions.len()
    } else {
        primitive.colors.len().min(primitive.positions.len())
    };
    let corners = match (primitive.prim_type, primitive.vertex_indices.is_empty()) {
        // The decoder and the viewport consume whole triangles from an
        // indexed list and ignore an unusable trailing corner. Keep those
        // triangles and report the tail instead of dropping the primitive.
        (prim_type::LIST, false) => {
            let count = primitive.vertex_indices.len();
            let complete = count - count % 3;
            diagnostics.omitted_corners += count - complete;
            (0..complete).collect()
        }
        (prim_type::LIST, true) if sequence.is_multiple_of(3) => (0..sequence).collect(),
        (prim_type::STRIP, false) => strip_corners(primitive.vertex_indices.len(), |index| {
            usize::from(primitive.vertex_indices[index])
        }),
        (prim_type::STRIP, true) => strip_corners(sequence, |index| index),
        (prim_type::QUADS, true) if sequence.is_multiple_of(4) => (0..sequence).collect(),
        _ => {
            diagnostics.skipped_primitives += 1;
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

pub(crate) fn decode_article(
    geometry: &nfs_formats::crp::ArticleGeometry,
    index: usize,
    skipped: &mut usize,
) -> nfs_assets::track::ArticleMeshes {
    let mut lod_numbers: Vec<_> = geometry
        .primitives
        .iter()
        .map(|primitive| primitive.lod)
        .collect();
    lod_numbers.sort_unstable();
    lod_numbers.dedup();
    let lods = lod_numbers
        .into_iter()
        .map(|lod| (lod, nfs_assets::mesh::article_parts(geometry, lod, skipped)))
        .collect();
    nfs_assets::track::ArticleMeshes {
        name: geometry.name.clone(),
        lods,
        transform: geometry
            .transform
            .as_ref()
            .map(Mat4::from_cols_array)
            .unwrap_or(Mat4::IDENTITY),
        tag: geometry.base.as_ref().map_or(0, |base| base.tag_u32()),
        animation: None,
        index,
        collides: true,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        circuit::{ROAD_DRAW_FLAGS, is_generated_road, road_crp},
        crp_export::{NewPart, sort_parts, static_circuit, write_circuit},
        objects::{Object, Transform, read_crp, read_scn},
        stream_binding::fixtures::opaque_parts as primitive_parts,
    };
    use nfs_assets::track::{ArticleMeshes, TrackGeometry};
    use nfs_formats::crp::{ArticleGeometry, Primitive, prim_type, stream_kind, tags};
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
        use crate::stream_binding::fixtures;
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        write_circuit(
            vec![
                vec![NewPart::level(tags::NAME, b"Template\0".to_vec())],
                fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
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

    pub(crate) fn decode_articles(crp: &Crp, data: &[u8]) -> (Vec<ArticleMeshes>, usize) {
        let articles = crp.articles(data).unwrap();
        let mut skipped = 0;
        let mut decoded = Vec::with_capacity(articles.len());
        for (index, article) in articles.iter().enumerate() {
            let geometry = crp.article_geometry(data, article).unwrap();
            decoded.push(decode_article(&geometry, index, &mut skipped));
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

    fn vertex_parts(crp: &Crp, data: &[u8]) -> Vec<Vec<Option<u32>>> {
        crp.articles(data)
            .unwrap()
            .iter()
            .map(|article| article_vertex_parts(crp, data, article).unwrap())
            .collect()
    }

    fn source_articles<'a>(
        source: MeshSource,
        articles: &'a [ArticleMeshes],
        raw: &'a [ArticleGeometry],
        parts: &'a [Vec<Option<u32>>],
    ) -> Vec<SourceArticle<'a>> {
        assert_eq!(articles.len(), raw.len());
        assert_eq!(articles.len(), parts.len());
        articles
            .iter()
            .zip(raw)
            .zip(parts)
            .map(|((article, geometry), vertex_parts)| SourceArticle {
                source,
                article_index: article.index,
                collides: article.collides,
                geometry,
                vertex_parts,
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

    fn vertex_bytes(positions: &[[f32; 3]]) -> Vec<u8> {
        positions
            .iter()
            .flat_map(|position| position.iter().copied().chain([1.0]))
            .flat_map(f32::to_le_bytes)
            .collect()
    }

    /// Builds one `pr` record whose `vt` stream is the whole of `vt_part` and
    /// whose UV stream is the whole of `uv_part`. Both streams start at byte 0.
    fn indexed_primitive_bytes(primitive: &Primitive, vt_part: u16, uv_part: u16) -> Vec<u8> {
        let mut data = vec![0; 48];
        data[..2].copy_from_slice(&primitive.prim_type.to_le_bytes());
        data[2..4].copy_from_slice(&primitive.flags.to_le_bytes());
        data[4..6].copy_from_slice(&primitive.material.to_le_bytes());
        data[6..8].copy_from_slice(&primitive.key_hi.to_le_bytes());
        for (word, value) in primitive.sphere.iter().enumerate() {
            data[8 + word * 4..12 + word * 4].copy_from_slice(&value.to_le_bytes());
        }
        let streams = [
            (
                11u32,
                primitive.positions.len() * 16,
                stream_kind::VT,
                vt_part,
                0u16,
            ),
            (10, primitive.uvs.len() * 8, stream_kind::UV, uv_part, 1),
        ];
        let stream_count = streams.iter().filter(|stream| stream.1 != 0).count() as u32;
        data[40..44].copy_from_slice(&stream_count.to_le_bytes());
        data[44..48].copy_from_slice(&2u32.to_le_bytes());
        for (slot, size, kind, lod, format) in streams {
            if size == 0 {
                continue;
            }
            data.extend(slot.to_le_bytes());
            data.extend(0u32.to_le_bytes());
            data.extend(u16::try_from(size).unwrap().to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(lod.to_le_bytes());
            data.extend(format.to_le_bytes());
        }
        data.extend(b"\x01\x00vI\0\0\0\0");
        data.extend(b"\x01\x00uI");
        data.extend(
            u32::try_from(primitive.vertex_indices.len())
                .unwrap()
                .to_le_bytes(),
        );
        data.extend_from_slice(&primitive.vertex_indices);
        if primitive.uv_indices.is_empty() && !primitive.vertex_indices.is_empty() {
            data.extend(std::iter::repeat_n(0, primitive.vertex_indices.len()));
        } else {
            data.extend_from_slice(&primitive.uv_indices);
        }
        data
    }

    fn named_article(name: &str, primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = vec![NewPart::level(tags::NAME, format!("{name}\0").into_bytes())];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[1..]);
        parts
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
        let world_parts = vertex_parts(&road_parsed, &road);

        let prop = u32::from_le_bytes(*b"PROP");
        let library = library_crp(&world_raw[0], prop);
        let library_parsed = Crp::parse(&library).unwrap();
        let (library_articles, skipped) = decode_articles(&library_parsed, &library);
        assert_eq!(library_articles.len(), 1);
        assert_eq!(skipped, 0);
        let library_raw = decode_raw(&library_parsed, &library);
        let library_vertex_parts = vertex_parts(&library_parsed, &library);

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

        let mut sources =
            source_articles(MeshSource::World, &geometry.world, &world_raw, &world_parts);
        sources.extend(source_articles(
            MeshSource::Library,
            &geometry.library,
            &library_raw,
            &library_vertex_parts,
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
                MeshKey::Knockable(_) | MeshKey::Retired => {
                    unreachable!("Fixture has no retired objects")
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
        let parts = vertex_parts(&parsed, &bytes);
        assert_eq!(raw.len(), 1);
        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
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
        let parts = vertex_parts(&parsed, &bytes);
        let sources = [SourceArticle {
            source: MeshSource::Library,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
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
    fn distinct_vertex_streams_keep_equal_windows_apart() {
        let near = [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 0.0, 1.0]];
        let far = [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0], [10.0, 0.0, 1.0]];
        let primitive = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 1,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: near.to_vec(),
            normals: vec![],
            uvs: vec![],
            colors: vec![],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        };
        let mut far_primitive = primitive.clone();
        far_primitive.material = 2;
        far_primitive.positions = far.to_vec();
        let mut shared = primitive.clone();
        shared.material = 3;
        shared.vertex_indices = vec![1, 2, 0];
        shared.uv_indices = vec![1, 2, 0];

        // Both `vt` parts start at byte 0, so both primitives decode with
        // `vt_first == 0` while reading different source streams.
        let mut parts = vec![NewPart::level(tags::NAME, b"Streams\0".to_vec())];
        parts.push(NewPart::part(
            tags::PR,
            0,
            3,
            indexed_primitive_bytes(&primitive, 1, 0),
        ));
        parts.push(NewPart::part(
            tags::PR,
            1,
            3,
            indexed_primitive_bytes(&far_primitive, 0, 0),
        ));
        parts.push(NewPart::part(
            tags::PR,
            2,
            3,
            indexed_primitive_bytes(&shared, 1, 0),
        ));
        parts.push(NewPart::part(tags::VT, 0, 3, vertex_bytes(&far)).with_metadata(0x03, 3));
        parts.push(NewPart::part(tags::VT, 1, 3, vertex_bytes(&near)).with_metadata(0x0B, 3));
        sort_parts(&mut parts[1..]);
        let bytes = write_circuit(
            vec![parts],
            vec![NewPart::level(tags::NAME, b"Streams\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        let parts = vertex_parts(&parsed, &bytes);
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].primitives.len(), 3);
        assert!(
            raw[0]
                .primitives
                .iter()
                .all(|primitive| primitive.vt_first == 0)
        );

        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
        }];
        let projection = project_geometry(&sources, &[]).unwrap();
        assert_eq!(projection.vertices.len(), 6);
        assert_eq!(projection.polygons.len(), 3);
        assert!(projection.diagnostics.is_complete());
        let positions: HashMap<_, _> = projection
            .vertices
            .iter()
            .map(|vertex| (vertex.vertex_id, vertex.position))
            .collect();
        assert_eq!(projection.polygons[0].vertex_ids, [0, 1, 2]);
        assert_eq!(projection.polygons[1].vertex_ids, [3, 4, 5]);
        // The third primitive selects the same part as the first, so its
        // vertices are shared even though it reads them in another order.
        assert_eq!(projection.polygons[2].vertex_ids, [1, 2, 0]);
        for (polygon, expected) in
            projection
                .polygons
                .iter()
                .zip([near, far, [near[1], near[2], near[0]]])
        {
            for (corner, expected) in polygon.vertex_ids.iter().zip(expected) {
                assert_eq!(positions[corner], Vec3::from(expected));
            }
        }
    }

    #[test]
    fn partial_uv_stream_keeps_geometry_and_reports_omission() {
        let far = [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0], [10.0, 0.0, 1.0]];
        let triangle = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 1,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        };
        let mut partial = triangle.clone();
        partial.material = 2;
        partial.positions = far.to_vec();
        partial.uvs = vec![[2.0, 0.0], [3.0, 0.0], [2.0, 1.0]];
        // The decoder accepts this stream; a missing corner must only omit
        // the polygon's UVs, not abort the whole projection.
        partial.uv_indices = vec![0, 1, 9];

        let bytes = write_circuit(
            vec![named_article("Partial UVs", &[triangle, partial])],
            vec![NewPart::level(tags::NAME, b"Partial UVs\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        let parts = vertex_parts(&parsed, &bytes);
        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
        }];
        let projection = project_geometry(&sources, &[]).unwrap();
        assert_eq!(projection.vertices.len(), 6);
        assert_eq!(projection.polygons.len(), 2);
        assert_eq!(
            projection.polygons[0].uvs,
            Some(vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]])
        );
        assert_eq!(projection.polygons[1].uvs, None);
        assert_eq!(projection.polygons[1].material, 2);
        assert_eq!(projection.diagnostics.skipped_primitives, 0);
        assert_eq!(projection.diagnostics.omitted_uv_polygons, 1);
        assert!(!projection.diagnostics.is_complete());
        let positions: HashMap<_, _> = projection
            .vertices
            .iter()
            .map(|vertex| (vertex.vertex_id, vertex.position))
            .collect();
        for (corner, expected) in projection.polygons[1].vertex_ids.iter().zip(far) {
            assert_eq!(positions[corner], Vec3::from(expected));
        }
    }

    #[test]
    fn first_drawable_library_article_keeps_trailing_indexed_triangle() {
        let prop = u32::from_le_bytes(*b"PROP");
        let trailing = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 1,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [2.0, 0.0, 2.0],
                [0.0, 0.0, 2.0],
            ],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 4],
            vertex_indices: vec![0, 1, 2, 0],
            uv_indices: vec![0, 1, 2, 0],
            vt_first: 0,
        };
        let mut unsupported = trailing.clone();
        unsupported.prim_type = 2;
        let degenerate_strip = Primitive {
            lod: 0,
            prim_type: prim_type::STRIP,
            flags: 0x0202,
            material: 2,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[5.0, 0.0, 0.0], [6.0, 0.0, 0.0]],
            normals: vec![],
            uvs: vec![],
            colors: vec![],
            vertex_indices: vec![0, 1],
            uv_indices: vec![0, 1],
            vt_first: 0,
        };
        let full = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 3,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[10.0, 0.0, 0.0], [11.0, 0.0, 0.0], [10.0, 0.0, 1.0]],
            normals: vec![],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![0xffff_ffff; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        };
        let bytes = write_circuit(
            vec![
                library_parts(std::slice::from_ref(&unsupported), prop, "Skipped"),
                library_parts(std::slice::from_ref(&degenerate_strip), prop, "Degenerate"),
                library_parts(std::slice::from_ref(&trailing), prop, "Trailing"),
                library_parts(std::slice::from_ref(&full), prop, "Full"),
            ],
            vec![NewPart::level(tags::NAME, b"Library\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let (articles, skipped) = decode_articles(&parsed, &bytes);
        assert_eq!(articles.len(), 4);
        assert_eq!(skipped, 1);
        let raw = decode_raw(&parsed, &bytes);
        let parts = vertex_parts(&parsed, &bytes);
        let sources = source_articles(MeshSource::Library, &articles, &raw, &parts);
        let object = Object::scene_placement(
            0,
            "Prop".into(),
            "Prop".into(),
            prop,
            Transform::new([4.0, 5.0, 6.0]),
        );
        let projection = project_geometry(&sources, std::slice::from_ref(&object)).unwrap();
        assert_eq!(projection.meshes.len(), 4);
        let mesh = projection
            .meshes
            .iter()
            .find(|mesh| mesh.article_index == 2)
            .unwrap();
        assert_eq!(mesh.name, "Trailing");
        assert_eq!(projection.instances.len(), 1);
        assert_eq!(projection.instances[0].mesh_id, mesh.mesh_id);
        let polygons: Vec<_> = projection
            .polygons
            .iter()
            .filter(|polygon| polygon.mesh_id == mesh.mesh_id)
            .collect();
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].vertex_ids.len(), 3);
        assert!(!projection.meshes[0].visual);
        assert!(!projection.meshes[1].visual);
        assert_eq!(projection.diagnostics.skipped_primitives, 1);
        assert_eq!(projection.diagnostics.omitted_corners, 1);
        assert!(!projection.diagnostics.is_complete());
    }

    #[test]
    fn generated_road_roles_follow_each_emitted_polygon() {
        let collision = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0,
            material: 1,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            normals: vec![],
            uvs: vec![],
            colors: vec![0xffff_ffff; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        };
        let empty_strip = Primitive {
            lod: 0,
            prim_type: prim_type::STRIP,
            flags: ROAD_DRAW_FLAGS,
            material: 2,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[5.0, 0.0, 0.0], [6.0, 0.0, 0.0]],
            normals: vec![],
            uvs: vec![],
            colors: vec![],
            vertex_indices: vec![0, 1],
            uv_indices: vec![0, 1],
            vt_first: 0,
        };
        let mut visual = collision.clone();
        visual.flags = ROAD_DRAW_FLAGS;
        visual.material = 3;
        visual.positions = vec![[10.0, 0.0, 0.0], [11.0, 0.0, 0.0], [10.0, 0.0, 1.0]];

        let bytes = write_circuit(
            vec![
                named_article("Road 1", &[collision.clone(), empty_strip]),
                named_article("Road 2", &[visual, collision.clone()]),
                named_article("Plain", &[collision]),
            ],
            vec![NewPart::level(tags::NAME, b"Roads\0".to_vec())],
        )
        .unwrap();
        let parsed = Crp::parse(&bytes).unwrap();
        let raw = decode_raw(&parsed, &bytes);
        let parts = vertex_parts(&parsed, &bytes);
        assert_eq!(raw.len(), 3);
        let sources = [
            SourceArticle {
                source: MeshSource::World,
                article_index: 0,
                collides: true,
                geometry: &raw[0],
                vertex_parts: &parts[0],
            },
            SourceArticle {
                source: MeshSource::World,
                article_index: 1,
                collides: true,
                geometry: &raw[1],
                vertex_parts: &parts[1],
            },
            SourceArticle {
                source: MeshSource::World,
                article_index: 2,
                collides: false,
                geometry: &raw[2],
                vertex_parts: &parts[2],
            },
        ];
        let projection = project_geometry(&sources, &[]).unwrap();
        assert!(projection.diagnostics.is_complete());

        let road1 = &projection.meshes[0];
        assert_eq!(road1.name, "Road 1");
        let road1_polygons: Vec<_> = projection
            .polygons
            .iter()
            .filter(|polygon| polygon.mesh_id == road1.mesh_id)
            .collect();
        assert_eq!(road1_polygons.len(), 1);
        assert!(!road1.visual);
        assert!(road1.collision);
        assert!(!road1_polygons[0].visual);
        assert!(road1_polygons[0].collision);

        let road2 = &projection.meshes[1];
        assert_eq!(road2.name, "Road 2");
        let road2_polygons: Vec<_> = projection
            .polygons
            .iter()
            .filter(|polygon| polygon.mesh_id == road2.mesh_id)
            .collect();
        assert_eq!(road2_polygons.len(), 2);
        assert!(road2.visual);
        assert!(road2.collision);
        assert!(road2_polygons[0].visual);
        assert!(!road2_polygons[1].visual);
        assert!(road2_polygons.iter().all(|polygon| polygon.collision));

        let plain = &projection.meshes[2];
        assert_eq!(plain.name, "Plain");
        assert!(plain.visual);
        assert!(!plain.collision);
        assert!(
            projection
                .polygons
                .iter()
                .filter(|polygon| polygon.mesh_id == plain.mesh_id)
                .all(|polygon| polygon.visual && !polygon.collision)
        );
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
        let parts = vertex_parts(&parsed, &bytes);
        assert_eq!(raw.len(), 2);
        let sources = [
            SourceArticle {
                source: MeshSource::Library,
                article_index: 0,
                collides: true,
                geometry: &raw[0],
                vertex_parts: &parts[0],
            },
            SourceArticle {
                source: MeshSource::Library,
                article_index: 1,
                collides: true,
                geometry: &raw[1],
                vertex_parts: &parts[1],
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
        let parts = vertex_parts(&parsed, &empty);
        let sources = [SourceArticle {
            source: MeshSource::Library,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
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
        let (staged, placements) =
            static_circuit(&road, &template(), "collision_road", &[], false).unwrap();
        assert!(placements.is_empty());
        let parsed = Crp::parse(&staged).unwrap();
        let (articles, skipped) = decode_articles(&parsed, &staged);
        assert_eq!(skipped, 0);
        let raw = decode_raw(&parsed, &staged);
        let parts = vertex_parts(&parsed, &staged);
        let sources = source_articles(MeshSource::World, &articles, &raw, &parts);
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
    fn collision_labels_match_the_editor_collision_model() {
        let quad = quad_primitive(1);
        let prop = u32::from_le_bytes(*b"PROP");
        let bytes = write_circuit(
            vec![
                named_article("World static", std::slice::from_ref(&quad)),
                library_parts(std::slice::from_ref(&quad), prop, "Library static"),
            ],
            vec![NewPart::level(tags::NAME, b"Roles\0".to_vec())],
        )
        .unwrap();
        let projection = project_track(None, &bytes, &[]).unwrap().projection;
        let world = projection
            .meshes
            .iter()
            .find(|mesh| mesh.name == "World static")
            .unwrap();
        assert!(world.collision);
        let library = projection
            .meshes
            .iter()
            .find(|mesh| mesh.name == "Library static")
            .unwrap();
        assert!(library.visual);
        assert!(
            !library.collision,
            "library articles never rank in the editor collision model"
        );

        // The editor still ranks the Static bundle of a collision-only
        // generated road, so its mesh must stay labeled colliding.
        let circuit = banked_circuit();
        let slices = circuit.slices().unwrap();
        let road = road_crp(&template(), &slices, &circuit.id, &vec![1; slices.len()], 0).unwrap();
        let (staged, placements) =
            static_circuit(&road, &template(), "collision_road", &[], false).unwrap();
        assert!(placements.is_empty());
        let projection = project_track(None, &staged, &[]).unwrap().projection;
        let collision_road = projection
            .meshes
            .iter()
            .find(|mesh| is_generated_road(&mesh.name, mesh.tag))
            .unwrap();
        assert!(collision_road.collision);
        assert!(!collision_road.visual);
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
        let parts = vertex_parts(&parsed, &bytes);
        let sources = [SourceArticle {
            source: MeshSource::World,
            article_index: 0,
            collides: true,
            geometry: &raw[0],
            vertex_parts: &parts[0],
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
