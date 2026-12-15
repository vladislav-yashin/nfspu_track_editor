//! Revision-scoped mesh addresses for placed visual library articles.
//!
//! `edit_mesh` needs to name individual positions, triangles and corners of a
//! placed SCN visual without exposing the whole track projection. This module
//! decodes one placement's library article into dense source-order IDs and
//! serves bounded inspection pages over them. IDs are valid only for the
//! snapshot they were decoded from; any document edit changes the revision and
//! requires fresh inspection.
//!
//! A position identity is the source `vt` part plus the source vertex index, so
//! adjacent faces that reference one vertex share its ID even across a UV seam,
//! while equal index windows in different parts stay distinct. UVs are stored
//! per corner, not per position, so a seam can give one shared position several
//! corner values. Polygon IDs follow the source primitive and corner order;
//! corner IDs are the polygon ID times three plus the ordered corner index.
//!
//! Only placed visual library articles are addressable. CRP world articles
//! (including generated road, collision and other gameplay geometry), animated
//! articles, articles with more than one LOD, non-triangle streams and
//! non-identity article transforms are rejected with structured errors.
//!
//! Write operations validate the complete batch against the decoded snapshot
//! before any mesh structure is changed, then return a working copy. Vertex
//! normals are not source data: they are recomputed from the edited triangles
//! with CRP's clockwise winding, and a position whose incident faces cancel is
//! not given a fabricated normal.
//!
//! The private writer repacks triangles by material, so source primitive
//! attributes that the decoded snapshot does not carry are not preserved:
//! `flags`, view-list keys (`key_hi`) and the `DF` colour stream are replaced
//! by the import profile's defaults (`0x0202`, `0x8000`, opaque white),
//! matching the imported primitives in `object_import`. Positions, per-corner
//! UVs, material slots and recomputed normals are kept. Preserving the dropped
//! attributes would require a decode-layer change, so the loss is documented
//! here.
//!
//! Packing requires a UV stream on every source primitive: articles without
//! UVs and chunks that would mix textured and untextured triangles are
//! rejected as unsupported layouts, because the writer only emits the
//! documented indexed `vI`+`uI` shape.

use crate::{
    crp_export::{self, NewPart},
    objects::{MeshKey, Object},
    stream_binding::{PrimitiveBindings, SourceBindings},
    track_geometry::article_vertex_parts,
};
use anyhow::{Context, Result, ensure};
use glam::{Mat4, Vec3};
use nfs_assets::{mesh::article_parts, track::ArticleMeshes};
use nfs_formats::crp::{
    ArticleGeometry, Base, Crp, Material, Primitive, prim_type, stream_kind, tags,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
};

/// Largest number of entries in one inspection page, matching
/// `get_track_geometry`'s bound.
pub const MAX_MESH_PAGE_ENTRIES: u64 = 256;
/// Largest serialized inspection page, matching `get_track_geometry`'s bound.
pub const MAX_MESH_PAGE_BYTES: usize = 256 * 1024;
/// Space reserved for page metadata inside [`MAX_MESH_PAGE_BYTES`].
const PAGE_METADATA_RESERVE: usize = 4 * 1024;

/// Imported assets are limited to 262,144 vertices per group.
pub const MAX_MESH_VERTICES: usize = 262_144;
/// The import profile permits 786,432 corners per group. A mesh edit face is a
/// triangle, so the polygon cap is one third of that corner budget.
pub const MAX_MESH_POLYGONS: usize = MAX_MESH_VERTICES;
/// Imported assets are limited to 4,096 primitives per group.
pub const MAX_MESH_PRIMITIVES: usize = 4_096;
/// Largest number of operations accepted in one working-copy batch.
pub const MAX_MESH_OPERATIONS: usize = 4_096;
/// Largest absolute asset-local coordinate accepted by a vertex move, matching
/// the imported-object profile.
pub const MAX_MESH_COORDINATE: f32 = 100_000.0;
const CORNERS_PER_POLYGON: usize = 3;
/// Degeneracy floor for an edited triangle.
///
/// `area_squared` below is the squared corner cross product,
/// `|(b - a) × (c - a)|²`, which is `(2 × triangle area)²`; `longest_squared`
/// is `L²` for the longest edge `L`. The accepted condition is
/// `area_squared > (L² × 1e-6)²`, i.e. `|cross| > 1e-6 × L²`. Since the cross
/// product on the longest edge equals `L × h`, the enforced minimum relative
/// height is `h / L > 1e-6` (`area / L² > 0.5e-6`). Reading `area_squared` as
/// a literal squared area would label the floor `2e-6`, but this field holds
/// `(2 × area)²`, so the factor of two is already inside the comparison. The
/// test is scale-independent, so tiny and large assets share one rule.
const MIN_TRIANGLE_HEIGHT_RATIO: f32 = 1e-6;
/// Most positions one packed primitive can address through its `u8` indices.
const MAX_PRIMITIVE_VERTICES: usize = u8::MAX as usize;
/// Most distinct UVs one packed primitive can address through its `u8` indices.
const MAX_PRIMITIVE_UVS: usize = u8::MAX as usize;
/// Most corners one packed primitive may carry. It bounds the per-primitive
/// colour stream below the format's `u16` byte count.
const MAX_PRIMITIVE_CORNERS: usize = 4_096;

/// Structured decoder, address or page failure.
///
/// `code`, `message` and the optional fields are serialized directly so an MCP
/// handler can return the identified target or limit without translation.
#[derive(Clone, Debug, Serialize)]
pub struct MeshError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub article_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primitive_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertex_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub polygon_id: Option<usize>,
}

impl MeshError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            object_id: None,
            mesh_id: None,
            article_index: None,
            primitive_index: None,
            reason: None,
            limit: None,
            max: None,
            found: None,
            offset: None,
            total: None,
            operation: None,
            vertex_id: None,
            polygon_id: None,
        }
    }

    /// Attaches the document and working-copy operation to a write failure so
    /// an MCP handler can return the exact failed operation without parsing
    /// the message.
    fn edit(
        code: &'static str,
        operation: &'static str,
        object_id: usize,
        mesh_id: usize,
        message: impl Into<String>,
    ) -> Self {
        Self {
            object_id: Some(object_id),
            mesh_id: Some(mesh_id),
            operation: Some(operation),
            ..Self::new(code, message)
        }
    }

    pub(crate) fn invalid_object(object_id: usize, message: impl Into<String>) -> Self {
        Self {
            object_id: Some(object_id),
            ..Self::new("invalid_object", message)
        }
    }

    fn unsupported_target(
        object_id: usize,
        article_index: Option<usize>,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            object_id: Some(object_id),
            article_index,
            reason: Some(reason),
            ..Self::new("unsupported_target", message)
        }
    }

    fn unsupported_layout(
        article_index: usize,
        primitive_index: Option<usize>,
        reason: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            article_index: Some(article_index),
            primitive_index,
            reason: Some(reason),
            ..Self::new("unsupported_layout", message)
        }
    }

    fn limit_exceeded(article_index: usize, limit: &'static str, max: usize, found: usize) -> Self {
        Self {
            article_index: Some(article_index),
            limit: Some(limit),
            max: Some(max as u64),
            found: Some(found as u64),
            ..Self::new(
                "limit_exceeded",
                format!("{limit} count {found} exceeds the {max}-entry mesh limit"),
            )
        }
    }

    fn invalid_bounds(offset: u64, total: u64, message: impl Into<String>) -> Self {
        Self {
            offset: Some(offset),
            total: Some(total),
            ..Self::new("invalid_bounds", message)
        }
    }

    fn page_too_large(section: &'static str, offset: u64, bytes: usize) -> Self {
        Self {
            offset: Some(offset),
            limit: Some("page_bytes"),
            max: Some(MAX_MESH_PAGE_BYTES as u64),
            found: Some(bytes as u64),
            ..Self::new(
                "page_too_large",
                format!(
                    "A single {section} entry at offset {offset} exceeds the {MAX_MESH_PAGE_BYTES}-byte page limit and cannot be returned"
                ),
            )
        }
    }
}

impl fmt::Display for MeshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for MeshError {}

/// Inspection sections exposed by `edit_mesh` in inspect mode.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InspectionSection {
    Meshes,
    Vertices,
    Polygons,
    Corners,
}

impl InspectionSection {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "meshes" => Some(Self::Meshes),
            "vertices" => Some(Self::Vertices),
            "polygons" => Some(Self::Polygons),
            "corners" => Some(Self::Corners),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Meshes => "meshes",
            Self::Vertices => "vertices",
            Self::Polygons => "polygons",
            Self::Corners => "corners",
        }
    }

    fn count(self, mesh: &DecodedMesh) -> usize {
        match self {
            Self::Meshes => 1,
            Self::Vertices => mesh.vertices.len(),
            Self::Polygons => mesh.polygons.len(),
            Self::Corners => mesh.polygons.len() * CORNERS_PER_POLYGON,
        }
    }
}

/// One decoded position in asset-local metres.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshVertex {
    pub vertex_id: usize,
    pub position: Vec3,
    /// Source `vt` part identity and vertex index inside that part.
    pub vertex_part: Option<u32>,
    pub source_index: usize,
}

/// One decoded triangle in source corner order.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshPolygon {
    pub polygon_id: usize,
    pub vertex_ids: [usize; CORNERS_PER_POLYGON],
    /// Per-corner UVs parallel to `vertex_ids`; `None` when the source
    /// primitive has no UV stream.
    pub uvs: Option<[[f32; 2]; CORNERS_PER_POLYGON]>,
    pub material: u16,
    pub primitive_index: usize,
}

/// One placed visual article decoded into stable source-order identities.
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedMesh {
    pub mesh_id: usize,
    pub article_index: usize,
    pub name: String,
    pub tag: u32,
    pub vertices: Vec<MeshVertex>,
    pub polygons: Vec<MeshPolygon>,
    /// Material slots used by this mesh, with their CRP texture names when the
    /// material references a printable four-character name.
    pub materials: BTreeMap<u16, Option<String>>,
}

impl DecodedMesh {
    /// Reports the source UV layout that prevents the private asset writer
    /// from packing this mesh, with the first offending primitive index.
    ///
    /// Inspection uses this to advertise writability before a client builds a
    /// batch; `pack_primitives` applies the same rule before it writes.
    pub fn write_blocker(&self) -> Option<(&'static str, Option<usize>)> {
        let untextured = self
            .polygons
            .iter()
            .filter(|polygon| polygon.uvs.is_none())
            .count();
        if untextured == 0 {
            return None;
        }
        let reason = if untextured == self.polygons.len() {
            "no_uvs"
        } else {
            "mixed_uvs"
        };
        let primitive = self
            .polygons
            .iter()
            .find(|polygon| polygon.uvs.is_none())
            .map(|polygon| polygon.primitive_index);
        Some((reason, primitive))
    }
}

/// Every mesh article reached by one placed SCN visual.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacementMesh {
    pub object_id: usize,
    pub asset_tag: u32,
    pub meshes: Vec<DecodedMesh>,
}

impl PlacementMesh {
    fn total(&self, section: InspectionSection) -> usize {
        self.meshes.iter().map(|mesh| section.count(mesh)).sum()
    }

    fn locate(
        &self,
        section: InspectionSection,
        mut index: usize,
    ) -> Option<(&DecodedMesh, usize)> {
        for mesh in &self.meshes {
            let count = section.count(mesh);
            if index < count {
                return Some((mesh, index));
            }
            index -= count;
        }
        None
    }

    fn entry(&self, section: InspectionSection, index: usize) -> Value {
        match section {
            InspectionSection::Meshes => {
                let mesh = &self.meshes[index];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "article_index": mesh.article_index,
                    "name": mesh.name,
                    "vertex_count": mesh.vertices.len(),
                    "polygon_count": mesh.polygons.len(),
                    "materials": mesh.materials.iter().map(|(&slot, texture)| json!({
                        "slot": slot,
                        "texture": texture,
                    })).collect::<Vec<_>>(),
                })
            }
            InspectionSection::Vertices => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let vertex = &mesh.vertices[local];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "vertex_id": vertex.vertex_id,
                    "position": vertex.position.to_array(),
                })
            }
            InspectionSection::Polygons => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let polygon = &mesh.polygons[local];
                json!({
                    "mesh_id": mesh.mesh_id,
                    "polygon_id": polygon.polygon_id,
                    "vertex_ids": polygon.vertex_ids,
                    "uvs": polygon.uvs,
                    "material": polygon.material,
                    "texture": mesh.materials.get(&polygon.material).and_then(Option::as_deref),
                    "primitive_id": polygon.primitive_index,
                })
            }
            InspectionSection::Corners => {
                let (mesh, local) = self
                    .locate(section, index)
                    .expect("page index within mesh total");
                let polygon = &mesh.polygons[local / CORNERS_PER_POLYGON];
                let corner = local % CORNERS_PER_POLYGON;
                // `decode_scn_placement` returns exactly one mesh per placement,
                // so a mesh-local corner index is also the placement-global ID
                // and equals `polygon_id * 3 + corner`. A future multi-mesh
                // decode would repeat corner IDs across meshes; give corners
                // placement-global IDs before relaxing the single-mesh
                // guarantee.
                debug_assert_eq!(
                    self.meshes.len(),
                    1,
                    "corner IDs are mesh-local; decode one mesh per placement"
                );
                debug_assert_eq!(
                    polygon.polygon_id * CORNERS_PER_POLYGON + corner,
                    local,
                    "dense polygon and corner IDs are derived from source order"
                );
                json!({
                    "mesh_id": mesh.mesh_id,
                    "polygon_id": polygon.polygon_id,
                    "corner_id": local,
                    "corner": corner,
                    "vertex_id": polygon.vertex_ids[corner],
                    "uv": polygon.uvs.map(|uvs| uvs[corner]),
                })
            }
        }
    }

    /// Serves one bounded page. The IDs in every entry are decoded from the
    /// snapshot, never renumbered from `offset`, so pages from separate calls
    /// name the same source identities.
    pub fn page(
        &self,
        section: InspectionSection,
        offset: u64,
        limit: u64,
    ) -> Result<InspectionPage> {
        let total_entries = self.total(section);
        let total = u64::try_from(total_entries).context("Mesh page total is not addressable")?;
        if limit == 0 {
            return Err(
                MeshError::invalid_bounds(offset, total, "limit must be at least 1").into(),
            );
        }
        if limit > MAX_MESH_PAGE_ENTRIES {
            return Err(MeshError {
                limit: Some("page_entries"),
                max: Some(MAX_MESH_PAGE_ENTRIES),
                found: Some(limit),
                ..MeshError::new(
                    "limit_exceeded",
                    format!("limit must not exceed {MAX_MESH_PAGE_ENTRIES} entries per page"),
                )
            }
            .into());
        }
        if offset > total {
            return Err(MeshError::invalid_bounds(
                offset,
                total,
                format!(
                    "offset {offset} is outside the {total} entries in {}",
                    section.name()
                ),
            )
            .into());
        }
        let offset_index = usize::try_from(offset).context("Page offset is not addressable")?;
        let limit_index = usize::try_from(limit).context("Page limit is not addressable")?;
        let end = total_entries.min(offset_index.saturating_add(limit_index));
        let mut entries = Vec::new();
        let mut entry_bytes = 0usize;
        for index in offset_index..end {
            let entry = self.entry(section, index);
            let size = serde_json::to_vec(&entry)
                .context("Cannot size a mesh inspection entry")?
                .len();
            if !entries.is_empty()
                && entry_bytes.saturating_add(size) > MAX_MESH_PAGE_BYTES - PAGE_METADATA_RESERVE
            {
                break;
            }
            entry_bytes = entry_bytes.saturating_add(size);
            entries.push(entry);
        }
        loop {
            let next = offset_index
                .checked_add(entries.len())
                .context("Mesh page offset overflows")?;
            let next_offset = if next < total_entries {
                Some(u64::try_from(next).context("Mesh page offset is not addressable")?)
            } else {
                None
            };
            let page = InspectionPage {
                section: section.name(),
                offset,
                limit,
                total,
                entries: entries.clone(),
                next_offset,
                max_limit: MAX_MESH_PAGE_ENTRIES,
                max_bytes: MAX_MESH_PAGE_BYTES,
            };
            let bytes = serde_json::to_vec(&page).context("Cannot size a mesh inspection page")?;
            if bytes.len() <= MAX_MESH_PAGE_BYTES {
                return Ok(page);
            }
            if entries.len() <= 1 {
                return Err(MeshError::page_too_large(section.name(), offset, bytes.len()).into());
            }
            entries.pop();
        }
    }
}

/// One bounded inspection page, without document or revision metadata.
#[derive(Clone, Debug, Serialize)]
pub struct InspectionPage {
    pub section: &'static str,
    pub offset: u64,
    pub limit: u64,
    pub total: u64,
    pub entries: Vec<Value>,
    pub next_offset: Option<u64>,
    pub max_limit: u64,
    pub max_bytes: usize,
}

/// One absolute move of an existing position, in asset-local metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshVertexMove {
    pub vertex_id: usize,
    pub position: [f32; 3],
}

/// One triangle's ordered corners and attributes.
///
/// UVs are per corner, so one shared position can keep distinct seam values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshTriangleFace {
    pub vertex_ids: [usize; CORNERS_PER_POLYGON],
    /// A material slot already used by the inspected mesh.
    pub material: u16,
    pub uvs: [[f32; 2]; CORNERS_PER_POLYGON],
}

/// One working-copy edit. Every reference names the inspected snapshot, not an
/// intermediate state, so an operation cannot target a triangle added by an
/// earlier operation in the same batch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MeshOperation {
    MoveVertex(MeshVertexMove),
    AddTriangle(MeshTriangleFace),
    ReplaceTriangle {
        polygon_id: usize,
        face: MeshTriangleFace,
    },
    RemoveTriangle {
        polygon_id: usize,
    },
}

/// Private asset identity published with one mesh edit.
#[derive(Clone, Debug, Serialize)]
pub struct MeshAssetSummary {
    pub tag: u32,
    pub name: String,
    pub vertices: usize,
    pub polygons: usize,
    pub primitives: usize,
}

/// Result of one undoable mesh edit at the document layer.
#[derive(Debug, Serialize)]
pub struct MeshEditResult {
    pub revision: u64,
    pub object_id: usize,
    pub mesh_id: usize,
    pub changed: bool,
    pub moved_vertices: usize,
    pub added_polygons: usize,
    pub replaced_polygons: usize,
    pub removed_polygons: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<MeshAssetSummary>,
}

impl MeshOperation {
    fn name(&self) -> &'static str {
        match self {
            Self::MoveVertex(_) => "move_vertex",
            Self::AddTriangle(_) => "add_triangle",
            Self::ReplaceTriangle { .. } => "replace_triangle",
            Self::RemoveTriangle { .. } => "remove_triangle",
        }
    }
}

/// A validated working copy of one placement mesh.
///
/// `mesh.polygons` stays dense and in draw order after an effective edit.
/// Positions are neither added nor dropped in the working copy, so a position
/// left unreferenced by a triangle removal keeps its ID and can still be moved
/// later in the same batch. Packing keeps only the positions that the
/// remaining triangles reference, so committed IDs are revision-scoped and the
/// next revision may drop or renumber them.
#[derive(Clone, Debug, PartialEq)]
pub struct EditedPlacement {
    pub object_id: usize,
    pub asset_tag: u32,
    pub mesh: DecodedMesh,
    /// Area-weighted unit vertex normals keyed by position ID. A position is
    /// absent when no non-degenerate triangle references it or when its
    /// incident faces cancel; no placeholder normal is stored.
    pub normals: BTreeMap<usize, Vec3>,
    /// Whether the batch changes anything. A zero-distance move, an empty
    /// batch or a replacement with identical attributes is a successful no-op.
    pub changed: bool,
    pub moved_vertices: usize,
    pub added_polygons: usize,
    pub replaced_polygons: usize,
    pub removed_polygons: usize,
}

/// One material record copied into a private asset's binding set.
///
/// The raw `data` is the complete `mt` payload. A private surface asset keeps a
/// record for every slot its geometry references, including slots that already
/// exist in the source table, so serialization can map each slot by record
/// bytes and reuse an identical source record instead of appending a duplicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateMaterialRecord {
    pub texture: String,
    pub kind: u8,
    pub count: u32,
    pub data: Vec<u8>,
}

/// One immutable private copy-on-write mesh asset created by a document edit.
///
/// The asset owns the edited placement's geometry and receives a tag that is
/// unique across the track's library articles, imports and placements, so
/// retargeting one SCN record never changes a sibling placement that still
/// shares the source asset. Versions are immutable: a later edit under the
/// same tag stores a new value in history while undo restores the previous
/// one. A surface edit stores material records alongside the geometry; a mesh
/// edit stores the source records its geometry still references.
#[derive(Clone, Debug, PartialEq)]
pub struct PrivateMeshAsset {
    tag: u32,
    name: String,
    geometry: ArticleGeometry,
    vertices: usize,
    polygons: usize,
    primitives: usize,
    materials: BTreeMap<u16, PrivateMaterialRecord>,
}

impl PrivateMeshAsset {
    /// Packs one edited placement into a private library article.
    ///
    /// The article reuses the source CRP material slots, so it adds no
    /// textures or material rows. Every referenced source record is captured
    /// so a later surface edit can remap it without re-reading a source that no
    /// longer exists. The packed article is written into an isolated CRP and
    /// decoded again before it is returned; a mismatch is an internal failure
    /// rather than a user-facing edit error.
    pub fn from_edit(edited: &EditedPlacement, tag: u32, crp: &Crp, source: &[u8]) -> Result<Self> {
        ensure!(tag != 0, "A private mesh asset needs a nonzero tag");
        let mesh = &edited.mesh;
        if mesh.vertices.len() > MAX_MESH_VERTICES {
            return Err(MeshError::limit_exceeded(
                mesh.article_index,
                "vertices",
                MAX_MESH_VERTICES,
                mesh.vertices.len(),
            )
            .into());
        }
        if mesh.polygons.len() > MAX_MESH_POLYGONS {
            return Err(MeshError::limit_exceeded(
                mesh.article_index,
                "polygons",
                MAX_MESH_POLYGONS,
                mesh.polygons.len(),
            )
            .into());
        }
        let packed = pack_primitives(mesh, &edited.normals)?;
        let geometry = ArticleGeometry {
            name: mesh.name.clone(),
            base: None,
            transform: Some(Mat4::IDENTITY.to_cols_array()),
            transforms: Vec::new(),
            primitives: packed.primitives,
        };
        let materials = geometry
            .primitives
            .iter()
            .map(|primitive| primitive.material)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|slot| Ok((slot, source_material_record(crp, source, slot)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        let asset = Self {
            tag,
            name: mesh.name.clone(),
            vertices: geometry
                .primitives
                .iter()
                .map(|primitive| primitive.positions.len())
                .sum(),
            polygons: mesh.polygons.len(),
            primitives: geometry.primitives.len(),
            materials,
            geometry,
        };
        let materials = crp
            .material_entries
            .iter()
            .map(|entry| NewPart::copy(crp, source, entry))
            .collect::<Result<Vec<_>>>()?;
        let bindings = SourceBindings::resolve(crp, source)?;
        asset.validate_roundtrip(&materials, &bindings.table())?;
        Ok(asset)
    }

    /// Wraps one edited surface article into a private library asset.
    ///
    /// The geometry already references absolute material slots and is not
    /// repacked. `materials` must contain one record for every slot the
    /// geometry references; serialization maps those records onto the
    /// effective table, reusing identical source rows and appending the rest.
    pub fn from_surface(
        edited: &DecodedMesh,
        tag: u32,
        geometry: ArticleGeometry,
        materials: BTreeMap<u16, PrivateMaterialRecord>,
    ) -> Result<Self> {
        ensure!(tag != 0, "A private mesh asset needs a nonzero tag");
        ensure!(
            !geometry.primitives.is_empty(),
            "A private surface article needs at least one primitive"
        );
        ensure!(
            geometry.name == edited.name,
            "The private surface article changed the source name"
        );
        for primitive in &geometry.primitives {
            ensure!(
                materials.contains_key(&primitive.material),
                "The private surface article references material {} without a record",
                primitive.material
            );
        }
        Ok(Self {
            tag,
            name: edited.name.clone(),
            vertices: geometry
                .primitives
                .iter()
                .map(|primitive| primitive.positions.len())
                .sum(),
            polygons: edited.polygons.len(),
            primitives: geometry.primitives.len(),
            materials,
            geometry,
        })
    }

    pub fn tag(&self) -> u32 {
        self.tag
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Positions as written into the private article. Packing can repeat a
    /// position at a primitive boundary, so this can exceed the decoded
    /// placement's position count.
    pub fn vertices(&self) -> usize {
        self.vertices
    }

    pub fn polygons(&self) -> usize {
        self.polygons
    }

    pub fn primitives(&self) -> usize {
        self.primitives
    }

    /// Material records referenced by this asset's geometry, keyed by the
    /// slot values stored in the article primitives.
    pub fn material_records(&self) -> &BTreeMap<u16, PrivateMaterialRecord> {
        &self.materials
    }

    /// Distinct texture names referenced by this asset, in material-slot order.
    pub fn material_textures(&self) -> impl Iterator<Item = &str> + '_ {
        let mut names = BTreeSet::new();
        self.materials
            .values()
            .map(|material| material.texture.as_str())
            .filter(move |name| names.insert(*name))
    }

    pub(crate) fn parts(&self, bindings: &PrimitiveBindings<'_>) -> Result<Vec<NewPart>> {
        crp_export::private_article_parts(self.tag, &self.name, &self.geometry, bindings)
    }

    /// Writes the article with every primitive material remapped for the
    /// effective material table.
    pub(crate) fn parts_with(
        &self,
        slots: &BTreeMap<u16, u16>,
        bindings: &PrimitiveBindings<'_>,
    ) -> Result<Vec<NewPart>> {
        let mut geometry = self.geometry.clone();
        for primitive in &mut geometry.primitives {
            primitive.material = *slots.get(&primitive.material).with_context(|| {
                format!(
                    "Private article material {} has no effective slot",
                    primitive.material
                )
            })?;
        }
        crp_export::private_article_parts(self.tag, &self.name, &geometry, bindings)
    }

    /// Decoded drawable article for the viewport.
    ///
    /// The private asset keeps the source CRP material slots, so the caller
    /// must pass the same material table the effective geometry was assembled
    /// with. The geometry was round-trip verified when the asset was built.
    pub fn article(&self) -> ArticleMeshes {
        ArticleMeshes {
            name: self.name.clone(),
            lods: vec![(0, article_parts(&self.geometry, 0, &mut 0))],
            transform: Mat4::IDENTITY,
            tag: self.tag,
            animation: None,
            index: 0,
            collides: false,
        }
    }

    fn validate_roundtrip(
        &self,
        materials: &[NewPart],
        bindings: &PrimitiveBindings<'_>,
    ) -> Result<()> {
        let parts = self.parts(bindings)?;
        let bytes = crp_export::write_circuit(vec![parts], materials.to_vec())
            .context("Cannot assemble the private mesh article")?;
        let crp = Crp::parse(&bytes).context("Cannot parse the private mesh article")?;
        let articles = crp
            .articles(&bytes)
            .context("Cannot list the private mesh article")?;
        ensure!(
            articles.len() == 1,
            "The private mesh asset produced {} articles",
            articles.len()
        );
        let decoded = crp
            .article_geometry(&bytes, &articles[0])
            .context("Cannot decode the private mesh article")?;
        let base = decoded
            .base
            .as_ref()
            .context("The private mesh article has no Base record")?;
        ensure!(
            base.is_library() && base.tag_u32() == self.tag,
            "The private mesh article lost its library tag"
        );
        ensure!(
            decoded.primitives.len() == self.geometry.primitives.len(),
            "The private mesh article did not keep its primitive count"
        );
        let mut window = 0usize;
        for (index, (actual, expected)) in decoded
            .primitives
            .iter()
            .zip(&self.geometry.primitives)
            .enumerate()
        {
            let streams = bindings.resolve(expected, index)?;
            ensure!(
                actual.lod == expected.lod
                    && actual.prim_type == expected.prim_type
                    && actual.flags == expected.flags
                    && actual.material == expected.material
                    && actual.key_hi == expected.key_hi
                    && actual.sphere == expected.sphere
                    && actual.positions == expected.positions
                    && actual.uvs == expected.uvs
                    && if streams.bound(stream_kind::NM) {
                        actual.normals == expected.normals
                    } else {
                        actual.normals.is_empty()
                    }
                    && if streams.bound(stream_kind::DF) {
                        actual.colors == expected.colors
                    } else {
                        actual.colors.is_empty()
                    }
                    && actual.vertex_indices == expected.vertex_indices
                    && actual.uv_indices == expected.uv_indices,
                "The private mesh article changed a primitive"
            );
            ensure!(
                actual.vt_first as usize == window,
                "The private mesh article lost its packed vertex window"
            );
            window += actual.positions.len();
        }
        ensure!(
            window == self.vertices,
            "The private mesh article changed its packed position count"
        );
        Ok(())
    }
}

/// Packs one working copy into triangle-list primitives.
struct PackedPrimitives {
    primitives: Vec<Primitive>,
    /// Source position ID of every packed primitive position, parallel to
    /// `primitives[i].positions`. Encoding drops these identities, so
    /// verification needs them to rebuild the writer's whole-mesh normal
    /// aggregate from the decoded article.
    source_positions: Vec<Vec<usize>>,
}

/// Source position identities of the primitives the private writer would emit.
///
/// The writer stores one whole-mesh area-weighted normal per packed position.
/// Two distinct source positions can share a coordinate (UV seams and creases)
/// and one source position can appear in several primitives (material chunks),
/// so an encoded normal can only be rebuilt by identity.
pub(crate) fn packed_source_positions(edited: &EditedPlacement) -> Result<Vec<Vec<usize>>> {
    Ok(pack_primitives(&edited.mesh, &edited.normals)?.source_positions)
}

/// Copies one effective material record for a private asset binding set.
///
/// Slots are numbered among `mt` level entries, matching `Crp::materials` and
/// primitive material references.
fn source_material_record(crp: &Crp, source: &[u8], slot: u16) -> Result<PrivateMaterialRecord> {
    let entry = crp
        .material_entries
        .iter()
        .filter(|entry| entry.is_part(tags::MT))
        .nth(usize::from(slot))
        .with_context(|| {
            format!(
                "Private article references material {slot}, but the CRP material table has no matching record"
            )
        })?;
    let data = crp.entry_data(source, entry)?.to_vec();
    let material = Material::parse(&data, entry.data_offset())?;
    Ok(PrivateMaterialRecord {
        texture: material.texture_name(),
        kind: entry.kind_byte(),
        count: entry.b(),
        data,
    })
}

/// Packs the working-copy triangles into triangle-list primitives.
///
/// Triangles are grouped by material and split whenever a primitive would
/// exceed the `u8` index range or the per-primitive corner budget. Every packed
/// primitive needs per-corner UVs, so untextured or mixed meshes are rejected
/// before packing. Normals are emitted only when every position in a primitive
/// has one; otherwise the stream is omitted instead of inventing an attribute.
fn pack_primitives(
    mesh: &DecodedMesh,
    normals: &BTreeMap<usize, Vec3>,
) -> Result<PackedPrimitives> {
    if let Some((reason, primitive_index)) = mesh.write_blocker() {
        return Err(MeshError::unsupported_layout(
            mesh.article_index,
            primitive_index,
            reason,
            "Mesh packing needs per-corner UVs on every source primitive; the private writer only emits indexed vI+uI primitives",
        )
        .into());
    }
    let positions: HashMap<usize, Vec3> = mesh
        .vertices
        .iter()
        .map(|vertex| (vertex.vertex_id, vertex.position))
        .collect();
    let mut by_material = BTreeMap::<u16, Vec<&MeshPolygon>>::new();
    for polygon in &mesh.polygons {
        by_material
            .entry(polygon.material)
            .or_default()
            .push(polygon);
    }
    let mut primitives = Vec::new();
    let mut source_positions = Vec::new();
    let mut packed_vertices = 0usize;
    for (material, polygons) in by_material {
        let mut chunk = Vec::new();
        let mut chunk_vertices = BTreeSet::new();
        let mut chunk_uvs = BTreeSet::<[u32; 2]>::new();
        let mut chunk_corners = 0usize;
        for polygon in polygons {
            let added = polygon
                .vertex_ids
                .iter()
                .filter(|vertex_id| !chunk_vertices.contains(*vertex_id))
                .count();
            let uvs = polygon
                .uvs
                .as_ref()
                .context("Packing lost a validated corner UV")?;
            let added_uvs = uvs
                .iter()
                .filter(|uv| !chunk_uvs.contains(&uv.map(f32::to_bits)))
                .count();
            if !chunk.is_empty()
                && (chunk_vertices.len().saturating_add(added) > MAX_PRIMITIVE_VERTICES
                    || chunk_uvs.len().saturating_add(added_uvs) > MAX_PRIMITIVE_UVS
                    || chunk_corners.saturating_add(CORNERS_PER_POLYGON) > MAX_PRIMITIVE_CORNERS)
            {
                let (primitive, ids) = packed_primitive(material, &chunk, &positions, normals)?;
                packed_vertices = packed_vertices.saturating_add(primitive.positions.len());
                primitives.push(primitive);
                source_positions.push(ids);
                chunk.clear();
                chunk_vertices.clear();
                chunk_uvs.clear();
                chunk_corners = 0;
            }
            chunk.push(polygon);
            chunk_vertices.extend(polygon.vertex_ids);
            chunk_uvs.extend(uvs.iter().map(|uv| uv.map(f32::to_bits)));
            chunk_corners += CORNERS_PER_POLYGON;
        }
        if !chunk.is_empty() {
            let (primitive, ids) = packed_primitive(material, &chunk, &positions, normals)?;
            packed_vertices = packed_vertices.saturating_add(primitive.positions.len());
            primitives.push(primitive);
            source_positions.push(ids);
        }
    }
    if primitives.len() > MAX_MESH_PRIMITIVES {
        return Err(MeshError::limit_exceeded(
            mesh.article_index,
            "primitives",
            MAX_MESH_PRIMITIVES,
            primitives.len(),
        )
        .into());
    }
    if packed_vertices > MAX_MESH_VERTICES {
        return Err(MeshError::limit_exceeded(
            mesh.article_index,
            "vertices",
            MAX_MESH_VERTICES,
            packed_vertices,
        )
        .into());
    }
    Ok(PackedPrimitives {
        primitives,
        source_positions,
    })
}

fn packed_primitive(
    material: u16,
    chunk: &[&MeshPolygon],
    positions: &HashMap<usize, Vec3>,
    normals: &BTreeMap<usize, Vec3>,
) -> Result<(Primitive, Vec<usize>)> {
    let mut local_positions = Vec::new();
    let mut local_position_ids = Vec::new();
    let mut local_index = HashMap::<usize, u8>::new();
    let mut local_uvs = Vec::new();
    let mut local_uv_index = HashMap::<[u32; 2], u8>::new();
    let mut vertex_indices = Vec::with_capacity(chunk.len() * CORNERS_PER_POLYGON);
    let mut uv_indices = Vec::with_capacity(chunk.len() * CORNERS_PER_POLYGON);
    let mut colors = Vec::with_capacity(chunk.len() * CORNERS_PER_POLYGON);
    for polygon in chunk {
        for (corner, vertex_id) in polygon.vertex_ids.iter().enumerate() {
            let local = match local_index.get(vertex_id) {
                Some(&local) => local,
                None => {
                    let local = u8::try_from(local_positions.len())
                        .context("Packed primitive exceeds its vertex window")?;
                    local_index.insert(*vertex_id, local);
                    local_positions.push(
                        *positions
                            .get(vertex_id)
                            .context("Packed primitive references a missing position")?,
                    );
                    local_position_ids.push(*vertex_id);
                    local
                }
            };
            vertex_indices.push(local);
            let uv = polygon
                .uvs
                .as_ref()
                .and_then(|uvs| uvs.get(corner))
                .context("Packed primitive lost a corner UV")?;
            let key = uv.map(f32::to_bits);
            let local = match local_uv_index.get(&key) {
                Some(&local) => local,
                None => {
                    let local = u8::try_from(local_uvs.len())
                        .context("Packed primitive exceeds its UV window")?;
                    local_uv_index.insert(key, local);
                    local_uvs.push(*uv);
                    local
                }
            };
            uv_indices.push(local);
            colors.push(u32::MAX);
        }
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for position in &local_positions {
        min = min.min(*position);
        max = max.max(*position);
    }
    let sphere = if local_positions.is_empty() {
        [0.0; 4]
    } else {
        let centre = (min + max) * 0.5;
        [centre.x, centre.y, centre.z, max.distance(centre)]
    };
    let with_normals = local_position_ids
        .iter()
        .all(|vertex_id| normals.contains_key(vertex_id));
    let local_normals = if with_normals {
        local_position_ids
            .iter()
            .map(|vertex_id| normals[vertex_id].to_array())
            .collect()
    } else {
        Vec::new()
    };
    Ok((
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material,
            key_hi: 0x8000,
            sphere,
            positions: local_positions
                .iter()
                .map(|position| position.to_array())
                .collect(),
            normals: local_normals,
            uvs: local_uvs,
            colors,
            vertex_indices,
            uv_indices,
            vt_first: 0,
        },
        local_position_ids,
    ))
}

/// The source primitive recorded for triangles added by an operation.
///
/// A working copy is a triangle list; the private-asset writer packs triangles
/// into primitives by material, so this value is provenance only.
const ADDED_TRIANGLE_PRIMITIVE: usize = 0;

impl PlacementMesh {
    /// Applies one bounded batch to a single mesh and returns a validated
    /// working copy without changing this placement.
    ///
    /// Each operation's references, repeated targets, coordinate bounds, UVs
    /// and material slot are validated against this snapshot before the
    /// working copy is built. Degeneracy, normal consistency and the final
    /// count and empty-result checks run inside `finish` on per-polygon
    /// working clones, before the returned snapshot is cloned. Nothing
    /// escapes on failure and the snapshot is cloned only after every check
    /// has passed.
    pub fn apply(&self, mesh_id: usize, operations: &[MeshOperation]) -> Result<EditedPlacement> {
        let mesh = self
            .meshes
            .iter()
            .find(|mesh| mesh.mesh_id == mesh_id)
            .ok_or_else(|| MeshError {
                reason: Some("mesh_id"),
                ..MeshError::edit(
                    "invalid_reference",
                    "apply",
                    self.object_id,
                    mesh_id,
                    format!(
                        "Object {} has no editable mesh {mesh_id}; inspect the placement again",
                        self.object_id
                    ),
                )
            })?;
        if operations.len() > MAX_MESH_OPERATIONS {
            return Err(MeshError {
                object_id: Some(self.object_id),
                mesh_id: Some(mesh_id),
                operation: Some("apply"),
                ..MeshError::limit_exceeded(
                    mesh.article_index,
                    "operations",
                    MAX_MESH_OPERATIONS,
                    operations.len(),
                )
            }
            .into());
        }
        let mut plan = EditPlan::new(self.object_id, mesh);
        for operation in operations {
            plan.validate(operation)?;
        }
        plan.finish(self.asset_tag)
    }
}

struct EditPlan<'a> {
    object_id: usize,
    mesh: &'a DecodedMesh,
    vertex_positions: HashMap<usize, Vec3>,
    polygons: HashMap<usize, &'a MeshPolygon>,
    moved: BTreeMap<usize, Vec3>,
    moved_targets: BTreeSet<usize>,
    replaced: BTreeMap<usize, MeshTriangleFace>,
    removed: BTreeSet<usize>,
    polygon_targets: BTreeSet<usize>,
    added: Vec<MeshTriangleFace>,
}

impl<'a> EditPlan<'a> {
    fn new(object_id: usize, mesh: &'a DecodedMesh) -> Self {
        Self {
            object_id,
            mesh,
            vertex_positions: mesh
                .vertices
                .iter()
                .map(|vertex| (vertex.vertex_id, vertex.position))
                .collect(),
            polygons: mesh
                .polygons
                .iter()
                .map(|polygon| (polygon.polygon_id, polygon))
                .collect(),
            moved: BTreeMap::new(),
            moved_targets: BTreeSet::new(),
            replaced: BTreeMap::new(),
            removed: BTreeSet::new(),
            polygon_targets: BTreeSet::new(),
            added: Vec::new(),
        }
    }

    fn validate(&mut self, operation: &MeshOperation) -> Result<()> {
        let name = operation.name();
        match operation {
            MeshOperation::MoveVertex(movement) => self.validate_move(name, movement),
            MeshOperation::AddTriangle(face) => {
                self.vertex(name, face.vertex_ids)?;
                self.face(name, face)?;
                self.added.push(*face);
                Ok(())
            }
            MeshOperation::ReplaceTriangle { polygon_id, face } => {
                self.polygon(name, *polygon_id)?;
                if !self.polygon_targets.insert(*polygon_id) {
                    return Err(MeshError {
                        polygon_id: Some(*polygon_id),
                        reason: Some("polygon_id"),
                        ..MeshError::edit(
                            "duplicate_target",
                            name,
                            self.object_id,
                            self.mesh.mesh_id,
                            format!(
                                "Operation {name} targets polygon {polygon_id} more than once; apply distinct targets against one snapshot"
                            ),
                        )
                    }
                    .into());
                }
                self.vertex(name, face.vertex_ids)?;
                self.face(name, face)?;
                self.replaced.insert(*polygon_id, *face);
                Ok(())
            }
            MeshOperation::RemoveTriangle { polygon_id } => {
                self.polygon(name, *polygon_id)?;
                if !self.polygon_targets.insert(*polygon_id) {
                    return Err(MeshError {
                        polygon_id: Some(*polygon_id),
                        reason: Some("polygon_id"),
                        ..MeshError::edit(
                            "duplicate_target",
                            name,
                            self.object_id,
                            self.mesh.mesh_id,
                            format!(
                                "Operation {name} targets polygon {polygon_id} more than once; apply distinct targets against one snapshot"
                            ),
                        )
                    }
                    .into());
                }
                self.removed.insert(*polygon_id);
                Ok(())
            }
        }
    }

    fn validate_move(&mut self, name: &'static str, movement: &MeshVertexMove) -> Result<()> {
        self.existing_vertex(name, movement.vertex_id)?;
        if !self.moved_targets.insert(movement.vertex_id) {
            return Err(MeshError {
                vertex_id: Some(movement.vertex_id),
                reason: Some("vertex_id"),
                ..MeshError::edit(
                    "duplicate_target",
                    name,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!(
                        "Operation {name} targets vertex {} more than once; apply distinct targets against one snapshot",
                        movement.vertex_id
                    ),
                )
            }
            .into());
        }
        let position = Vec3::from_array(movement.position);
        if !position.is_finite() {
            return Err(MeshError {
                vertex_id: Some(movement.vertex_id),
                reason: Some("position"),
                ..MeshError::edit(
                    "invalid_attribute",
                    name,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!(
                        "Operation {name} moves vertex {} to a non-finite position",
                        movement.vertex_id
                    ),
                )
            }
            .into());
        }
        if position.abs().max_element() > MAX_MESH_COORDINATE {
            return Err(MeshError {
                vertex_id: Some(movement.vertex_id),
                reason: Some("position"),
                ..MeshError::edit(
                    "invalid_attribute",
                    name,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!(
                        "Operation {name} moves vertex {} outside the ±{MAX_MESH_COORDINATE} metre coordinate bound",
                        movement.vertex_id
                    ),
                )
            }
            .into());
        }
        self.moved.insert(movement.vertex_id, position);
        Ok(())
    }

    fn face(&self, name: &'static str, face: &MeshTriangleFace) -> Result<()> {
        if !self.mesh.materials.contains_key(&face.material) {
            return Err(MeshError {
                reason: Some("material"),
                ..MeshError::edit(
                    "invalid_reference",
                    name,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!(
                        "Operation {name} references material {}, which mesh {} does not use",
                        face.material, self.mesh.mesh_id
                    ),
                )
            }
            .into());
        }
        if !face.uvs.iter().flatten().all(|value| value.is_finite()) {
            return Err(MeshError {
                reason: Some("uv"),
                ..MeshError::edit(
                    "invalid_attribute",
                    name,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!("Operation {name} has a non-finite UV"),
                )
            }
            .into());
        }
        Ok(())
    }

    fn vertex(&self, name: &'static str, ids: [usize; CORNERS_PER_POLYGON]) -> Result<()> {
        for id in ids {
            self.existing_vertex(name, id)?;
        }
        Ok(())
    }

    fn existing_vertex(&self, name: &'static str, vertex_id: usize) -> Result<()> {
        if self.vertex_positions.contains_key(&vertex_id) {
            return Ok(());
        }
        Err(MeshError {
            vertex_id: Some(vertex_id),
            reason: Some("vertex_id"),
            ..MeshError::edit(
                "invalid_reference",
                name,
                self.object_id,
                self.mesh.mesh_id,
                format!(
                    "Operation {name} references vertex {vertex_id}, which is outside the {} positions of mesh {}",
                    self.vertex_positions.len(),
                    self.mesh.mesh_id
                ),
            )
        }
        .into())
    }

    fn polygon(&self, name: &'static str, polygon_id: usize) -> Result<()> {
        if self.polygons.contains_key(&polygon_id) {
            return Ok(());
        }
        Err(MeshError {
            polygon_id: Some(polygon_id),
            reason: Some("polygon_id"),
            ..MeshError::edit(
                "invalid_reference",
                name,
                self.object_id,
                self.mesh.mesh_id,
                format!(
                    "Operation {name} targets polygon {polygon_id}, which is outside the {} polygons of mesh {}",
                    self.polygons.len(),
                    self.mesh.mesh_id
                ),
            )
        }
        .into())
    }

    fn finish(self, asset_tag: u32) -> Result<EditedPlacement> {
        let removed = self.removed.len();
        let added = self.added.len();
        let final_count = self.mesh.polygons.len() - removed + added;
        if final_count == 0 {
            let operation = if removed > 0 {
                "remove_triangle"
            } else {
                "apply"
            };
            return Err(MeshError {
                reason: Some("last_triangle"),
                ..MeshError::edit(
                    "empty_mesh",
                    operation,
                    self.object_id,
                    self.mesh.mesh_id,
                    format!(
                        "The batch would remove the last triangle of mesh {}; a visual mesh needs at least one triangle",
                        self.mesh.mesh_id
                    ),
                )
            }
            .into());
        }
        if final_count > MAX_MESH_POLYGONS {
            let operation = if added > 0 { "add_triangle" } else { "apply" };
            return Err(MeshError {
                object_id: Some(self.object_id),
                mesh_id: Some(self.mesh.mesh_id),
                operation: Some(operation),
                ..MeshError::limit_exceeded(
                    self.mesh.article_index,
                    "polygons",
                    MAX_MESH_POLYGONS,
                    final_count,
                )
            }
            .into());
        }

        // Only effective zero-distance moves and identical replacements are
        // skipped; they must not revalidate or alter pre-existing geometry.
        let mut effective_moves = BTreeMap::new();
        for (&vertex_id, &position) in &self.moved {
            if self
                .vertex_positions
                .get(&vertex_id)
                .is_some_and(|source| *source != position)
            {
                effective_moves.insert(vertex_id, position);
            }
        }

        let mut final_polygons = Vec::with_capacity(final_count);
        let mut touched = BTreeMap::<usize, &'static str>::new();
        let mut replaced_polygons = 0usize;
        for polygon in &self.mesh.polygons {
            if self.removed.contains(&polygon.polygon_id) {
                for vertex_id in polygon.vertex_ids {
                    touched.entry(vertex_id).or_insert("remove_triangle");
                }
                continue;
            }
            let mut edited = polygon.clone();
            let moved_vertices = edited
                .vertex_ids
                .iter()
                .any(|vertex_id| effective_moves.contains_key(vertex_id));
            let mut touched_polygon = moved_vertices;
            let mut operation = if moved_vertices {
                "move_vertex"
            } else {
                "apply"
            };
            if let Some(face) = self.replaced.get(&polygon.polygon_id) {
                let effective = polygon.vertex_ids != face.vertex_ids
                    || polygon.material != face.material
                    || polygon.uvs != Some(face.uvs);
                if effective {
                    replaced_polygons += 1;
                    touched_polygon = true;
                    operation = "replace_triangle";
                    for vertex_id in polygon.vertex_ids {
                        touched.entry(vertex_id).or_insert("replace_triangle");
                    }
                }
                edited.vertex_ids = face.vertex_ids;
                edited.material = face.material;
                edited.uvs = Some(face.uvs);
                if edited
                    .vertex_ids
                    .iter()
                    .any(|vertex_id| effective_moves.contains_key(vertex_id))
                {
                    touched_polygon = true;
                }
            }
            if touched_polygon {
                validate_triangle(
                    operation,
                    self.object_id,
                    self.mesh.mesh_id,
                    Some(polygon.polygon_id),
                    &edited.vertex_ids,
                    &effective_moves,
                    &self.vertex_positions,
                )?;
                for vertex_id in edited.vertex_ids {
                    touched.entry(vertex_id).or_insert(operation);
                }
            }
            final_polygons.push(edited);
        }
        for face in &self.added {
            let polygon = MeshPolygon {
                polygon_id: final_polygons.len(),
                vertex_ids: face.vertex_ids,
                uvs: Some(face.uvs),
                material: face.material,
                primitive_index: ADDED_TRIANGLE_PRIMITIVE,
            };
            validate_triangle(
                "add_triangle",
                self.object_id,
                self.mesh.mesh_id,
                None,
                &polygon.vertex_ids,
                &effective_moves,
                &self.vertex_positions,
            )?;
            for vertex_id in polygon.vertex_ids {
                touched.entry(vertex_id).or_insert("add_triangle");
            }
            final_polygons.push(polygon);
        }

        let normals = recompute_normals(&final_polygons, &effective_moves, &self.vertex_positions);
        let referenced: BTreeSet<_> = final_polygons
            .iter()
            .flat_map(|polygon| polygon.vertex_ids)
            .collect();
        for (&vertex_id, &operation) in &touched {
            if referenced.contains(&vertex_id) && !normals.contains_key(&vertex_id) {
                return Err(MeshError {
                    vertex_id: Some(vertex_id),
                    reason: Some("normal"),
                    ..MeshError::edit(
                        "inconsistent_normals",
                        operation,
                        self.object_id,
                        self.mesh.mesh_id,
                        format!(
                            "Editing would leave vertex {vertex_id} without a consistent normal; the incident triangles cancel"
                        ),
                    )
                }
                .into());
            }
        }

        let moved_vertices = effective_moves.len();
        let changed = moved_vertices > 0
            || replaced_polygons > 0
            || !self.added.is_empty()
            || !self.removed.is_empty();
        let mut mesh = self.mesh.clone();
        if changed {
            for vertex in &mut mesh.vertices {
                if let Some(position) = effective_moves.get(&vertex.vertex_id) {
                    vertex.position = *position;
                }
            }
            for (index, polygon) in final_polygons.iter_mut().enumerate() {
                polygon.polygon_id = index;
            }
            mesh.polygons = final_polygons;
        }
        Ok(EditedPlacement {
            object_id: self.object_id,
            asset_tag,
            mesh,
            normals,
            changed,
            moved_vertices,
            added_polygons: added,
            replaced_polygons,
            removed_polygons: removed,
        })
    }
}

fn validate_triangle(
    operation: &'static str,
    object_id: usize,
    mesh_id: usize,
    polygon_id: Option<usize>,
    vertex_ids: &[usize; CORNERS_PER_POLYGON],
    moved: &BTreeMap<usize, Vec3>,
    vertex_positions: &HashMap<usize, Vec3>,
) -> Result<()> {
    if vertex_ids[0] == vertex_ids[1]
        || vertex_ids[1] == vertex_ids[2]
        || vertex_ids[2] == vertex_ids[0]
    {
        return Err(degenerate_error(
            operation,
            object_id,
            mesh_id,
            polygon_id,
            vertex_ids,
            "duplicate_vertex",
            "a triangle cannot repeat a vertex",
        ));
    }
    let positions = vertex_ids.map(|vertex_id| {
        moved
            .get(&vertex_id)
            .copied()
            .unwrap_or_else(|| vertex_positions[&vertex_id])
    });
    if positions[0] == positions[1] || positions[1] == positions[2] || positions[2] == positions[0]
    {
        return Err(degenerate_error(
            operation,
            object_id,
            mesh_id,
            polygon_id,
            vertex_ids,
            "coincident_vertices",
            "two corners occupy the same position",
        ));
    }
    let edges = [
        positions[1] - positions[0],
        positions[2] - positions[1],
        positions[0] - positions[2],
    ];
    let longest_squared = edges
        .iter()
        .map(|edge| edge.length_squared())
        .fold(0.0f32, f32::max);
    let area_squared = (positions[1] - positions[0])
        .cross(positions[2] - positions[0])
        .length_squared();
    let floor = longest_squared * MIN_TRIANGLE_HEIGHT_RATIO;
    if !area_squared.is_finite() || area_squared <= floor * floor {
        return Err(degenerate_error(
            operation,
            object_id,
            mesh_id,
            polygon_id,
            vertex_ids,
            "zero_area",
            "the corners are collinear or too close to collinear",
        ));
    }
    Ok(())
}

fn degenerate_error(
    operation: &'static str,
    object_id: usize,
    mesh_id: usize,
    polygon_id: Option<usize>,
    vertex_ids: &[usize; CORNERS_PER_POLYGON],
    reason: &'static str,
    detail: &'static str,
) -> anyhow::Error {
    MeshError {
        polygon_id,
        reason: Some(reason),
        ..MeshError::edit(
            "degenerate_triangle",
            operation,
            object_id,
            mesh_id,
            format!(
                "Operation {operation} would create a degenerate triangle from vertices {vertex_ids:?}: {detail}"
            ),
        )
    }
    .into()
}

/// Recomputes area-weighted unit normals with CRP's clockwise winding:
/// `(c - a) × (b - a)` points out of the visible face, matching the
/// winding reversal applied by the import pipeline. Faces with invalid or zero
/// area contribute nothing, and a position with no remaining contribution or a
/// cancelling sum is reported as absent rather than as a zero normal.
fn recompute_normals(
    polygons: &[MeshPolygon],
    moved: &BTreeMap<usize, Vec3>,
    vertex_positions: &HashMap<usize, Vec3>,
) -> BTreeMap<usize, Vec3> {
    let mut sums = BTreeMap::<usize, Vec3>::new();
    for polygon in polygons {
        let [a, b, c] = polygon.vertex_ids.map(|vertex_id| {
            moved
                .get(&vertex_id)
                .copied()
                .unwrap_or_else(|| vertex_positions[&vertex_id])
        });
        let normal = (c - a).cross(b - a);
        if !normal.is_finite() || normal.length_squared() == 0.0 {
            continue;
        }
        for vertex_id in polygon.vertex_ids {
            *sums.entry(vertex_id).or_insert(Vec3::ZERO) += normal;
        }
    }
    sums.into_iter()
        .filter_map(|(vertex_id, sum)| {
            let length = sum.length();
            (length.is_finite() && length > 0.0).then(|| (vertex_id, sum / length))
        })
        .collect()
}

/// Decodes the mesh articles of one placed visual.
///
/// `object` must be a live SCN placement. World CRP articles (including road
/// and physics geometry) and retired sources are rejected rather than treated
/// as visual assets.
pub fn decode_placement(crp: &Crp, data: &[u8], object: &Object) -> Result<PlacementMesh> {
    if object.deleted {
        return Err(MeshError::invalid_object(object.id, "Object does not exist").into());
    }
    match object.source {
        MeshKey::Scn(tag) => decode_scn_placement(crp, data, object, tag),
        MeshKey::Crp(article_index) => Err(MeshError::unsupported_target(
            object.id,
            Some(article_index),
            "world_article",
            format!(
                "Object {} targets CRP world article {article_index}, which may contain road, collision, or gameplay geometry; mesh editing supports placed visual library articles only",
                object.id
            ),
        )
        .into()),
        MeshKey::Knockable(_) | MeshKey::Retired => Err(MeshError::unsupported_target(
            object.id,
            None,
            "retired_object",
            format!("Object {} is retired and has no editable mesh", object.id),
        )
        .into()),
    }
}

fn decode_scn_placement(
    crp: &Crp,
    data: &[u8],
    object: &Object,
    tag: u32,
) -> Result<PlacementMesh> {
    if tag == 0 {
        return Err(MeshError {
            object_id: Some(object.id),
            ..MeshError::new(
                "missing_mesh",
                format!("Object {} has no visual asset tag", object.id),
            )
        }
        .into());
    }
    let articles = crp.articles(data).context("Cannot list CRP articles")?;
    let mut library = Vec::new();
    let mut world = None;
    for (article_index, article) in articles.iter().enumerate() {
        let Some(base_entry) = article.level(tags::BASE) else {
            continue;
        };
        let base = Base::parse(crp.entry_data(data, base_entry)?, base_entry.data_offset())
            .with_context(|| {
                format!("Cannot parse the Base record of CRP article {article_index}")
            })?;
        if base.tag_u32() != tag {
            continue;
        }
        if base.is_library() {
            library.push(article_index);
        } else if world.is_none() {
            world = Some(article_index);
        }
    }
    if library.is_empty() {
        return Err(match world {
            Some(article_index) => MeshError::unsupported_target(
                object.id,
                Some(article_index),
                "physics_article",
                format!(
                    "Object {} references CRP article {article_index} with world or physics geometry; mesh editing supports placed visual library articles only",
                    object.id
                ),
            ),
            None => MeshError {
                object_id: Some(object.id),
                ..MeshError::new(
                    "missing_mesh",
                    format!(
                        "Object {} references visual tag {:?}, but the CRP has no matching library article",
                        object.id,
                        tag_text(tag)
                    ),
                )
            },
        }
        .into());
    }
    let first_library = library.first().copied();
    let materials = crp.materials(data).context("Cannot decode CRP materials")?;
    for &article_index in &library {
        let article = &articles[article_index];
        let geometry = crp
            .article_geometry(data, article)
            .with_context(|| format!("Cannot decode CRP article {article_index}"))?;
        if !has_drawable_polygons(&geometry) {
            continue;
        }
        let vertex_parts = article_vertex_parts(crp, data, article).with_context(|| {
            format!("Cannot resolve vertex streams of CRP article {article_index}")
        })?;
        let base = geometry
            .base
            .as_ref()
            .context("A selected library article lost its Base record")?;
        let animated =
            article.level(tags::ANQT).is_some() || base.anim != 0 || base.anim_frames != 0;
        let mesh = decode_mesh(
            0,
            article_index,
            base.tag_u32(),
            &geometry,
            &vertex_parts,
            &materials,
            animated,
        )?;
        // Single-mesh guarantee: `PlacementMesh::locate` and the corner ID
        // formula in `entry` assume one mesh per placement. Keep a multi-mesh
        // decode from silently reintroducing mesh-local IDs; change that
        // accounting first.
        return Ok(PlacementMesh {
            object_id: object.id,
            asset_tag: tag,
            meshes: vec![mesh],
        });
    }
    Err(MeshError {
        object_id: Some(object.id),
        article_index: first_library.or(world),
        ..MeshError::new(
            "empty_mesh",
            format!(
                "Object {} references visual tag {:?}, but no matching library article has triangles",
                object.id,
                tag_text(tag)
            ),
        )
    }
    .into())
}

fn tag_text(tag: u32) -> String {
    String::from_utf8_lossy(&tag.to_le_bytes()).into_owned()
}

fn has_drawable_polygons(geometry: &ArticleGeometry) -> bool {
    geometry.primitives.iter().any(|primitive| {
        let sequence = if primitive.colors.is_empty() {
            primitive.positions.len()
        } else {
            primitive.colors.len().min(primitive.positions.len())
        };
        match (primitive.prim_type, primitive.vertex_indices.is_empty()) {
            (prim_type::LIST, false) => primitive.vertex_indices.len() >= CORNERS_PER_POLYGON,
            (prim_type::LIST, true) => {
                sequence >= CORNERS_PER_POLYGON && sequence.is_multiple_of(CORNERS_PER_POLYGON)
            }
            (prim_type::STRIP, false) => primitive.vertex_indices.len() >= CORNERS_PER_POLYGON,
            (prim_type::STRIP, true) => sequence >= CORNERS_PER_POLYGON,
            (prim_type::QUADS, true) => sequence >= 4 && sequence.is_multiple_of(4),
            _ => false,
        }
    })
}

fn identity_transform(matrix: &[f32; 16]) -> bool {
    *matrix == Mat4::IDENTITY.to_cols_array()
}

fn decode_mesh(
    mesh_id: usize,
    article_index: usize,
    tag: u32,
    geometry: &ArticleGeometry,
    vertex_parts: &[Option<u32>],
    materials: &[Material],
    animated: bool,
) -> Result<DecodedMesh> {
    ensure!(
        geometry.primitives.len() == vertex_parts.len(),
        "Article {article_index} has {} primitives but {} source vertex parts",
        geometry.primitives.len(),
        vertex_parts.len()
    );
    if animated {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "animated_article",
            "Animated visual articles are unsupported by mesh editing",
        )
        .into());
    }
    if geometry
        .transform
        .is_some_and(|matrix| !identity_transform(&matrix))
        || !geometry
            .transforms
            .iter()
            .all(|(_, matrix)| identity_transform(matrix))
    {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "article_transform",
            "A visual article with a non-identity transform cannot be addressed in asset-local metres",
        )
        .into());
    }
    if geometry.primitives.len() > MAX_MESH_PRIMITIVES {
        return Err(MeshError::limit_exceeded(
            article_index,
            "primitives",
            MAX_MESH_PRIMITIVES,
            geometry.primitives.len(),
        )
        .into());
    }
    let lods: BTreeSet<_> = geometry
        .primitives
        .iter()
        .map(|primitive| primitive.lod)
        .collect();
    if lods.len() > 1 {
        return Err(MeshError::unsupported_layout(
            article_index,
            None,
            "multiple_lods",
            "Visual articles with more than one LOD are unsupported by mesh editing",
        )
        .into());
    }
    let mut vertices = Vec::new();
    let mut source_vertices = HashMap::<(Option<u32>, usize), usize>::new();
    let mut polygons = Vec::new();
    let mut used_materials = BTreeSet::new();
    for (primitive_index, primitive) in geometry.primitives.iter().enumerate() {
        let corners = validate_primitive(primitive, article_index, primitive_index, materials)?;
        let part = vertex_parts[primitive_index];
        if !primitive.positions.is_empty() && part.is_none() {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "missing_vertex_stream",
                format!("Primitive {primitive_index} has positions without a source vt part"),
            )
            .into());
        }
        let window = usize::try_from(primitive.vt_first)
            .context("Source vertex window is not addressable")?;
        for (local, position) in primitive.positions.iter().enumerate() {
            let source_index = window
                .checked_add(local)
                .context("Source vertex index overflows")?;
            if let std::collections::hash_map::Entry::Vacant(entry) =
                source_vertices.entry((part, source_index))
            {
                if vertices.len() >= MAX_MESH_VERTICES {
                    return Err(MeshError::limit_exceeded(
                        article_index,
                        "vertices",
                        MAX_MESH_VERTICES,
                        vertices.len() + 1,
                    )
                    .into());
                }
                let position = Vec3::from_array(*position);
                if !position.is_finite() {
                    return Err(MeshError::unsupported_layout(
                        article_index,
                        Some(primitive_index),
                        "invalid_attribute",
                        format!("Primitive {primitive_index} has a non-finite position"),
                    )
                    .into());
                }
                let vertex_id = vertices.len();
                entry.insert(vertex_id);
                vertices.push(MeshVertex {
                    vertex_id,
                    position,
                    vertex_part: part,
                    source_index,
                });
            }
        }
        let mut corner_vertices = Vec::with_capacity(corners);
        let mut corner_uvs = (!primitive.uvs.is_empty()).then(|| Vec::with_capacity(corners));
        for corner in 0..corners {
            let local = primitive
                .vertex_indices
                .get(corner)
                .map_or(corner, |&index| usize::from(index));
            let source_index = window
                .checked_add(local)
                .context("Source vertex index overflows")?;
            let Some(&vertex_id) = source_vertices.get(&(part, source_index)) else {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "vertex_index",
                    format!(
                        "Primitive {primitive_index} corner {corner} references source vertex {source_index} outside its window"
                    ),
                )
                .into());
            };
            corner_vertices.push(vertex_id);
            if let Some(uvs) = corner_uvs.as_mut() {
                uvs.push(corner_uv(primitive, corner));
            }
        }
        used_materials.insert(primitive.material);
        for triangle in 0..corners / CORNERS_PER_POLYGON {
            if polygons.len() >= MAX_MESH_POLYGONS {
                return Err(MeshError::limit_exceeded(
                    article_index,
                    "polygons",
                    MAX_MESH_POLYGONS,
                    polygons.len() + 1,
                )
                .into());
            }
            let start = triangle * CORNERS_PER_POLYGON;
            let vertex_ids = if let Some(ids) = corner_vertices.get(start..start + 3) {
                [ids[0], ids[1], ids[2]]
            } else {
                unreachable!("corner count is a multiple of three")
            };
            let uvs = corner_uvs.as_ref().map(|uvs| {
                // The corner vector has one entry per validated corner.
                [uvs[start], uvs[start + 1], uvs[start + 2]]
            });
            polygons.push(MeshPolygon {
                polygon_id: polygons.len(),
                vertex_ids,
                uvs,
                material: primitive.material,
                primitive_index,
            });
        }
    }
    if polygons.is_empty() {
        return Err(MeshError {
            article_index: Some(article_index),
            ..MeshError::new(
                "empty_mesh",
                format!("Visual article {article_index} has no complete triangles"),
            )
        }
        .into());
    }
    let materials = used_materials
        .into_iter()
        .map(|slot| {
            let material = &materials[usize::from(slot)];
            let texture = material.texture.iter().all(u8::is_ascii_graphic).then(|| {
                material
                    .texture
                    .iter()
                    .map(|&byte| char::from(byte))
                    .collect()
            });
            (slot, texture)
        })
        .collect();
    Ok(DecodedMesh {
        mesh_id,
        article_index,
        name: geometry.name.clone(),
        tag,
        vertices,
        polygons,
        materials,
    })
}

fn validate_primitive(
    primitive: &Primitive,
    article_index: usize,
    primitive_index: usize,
    materials: &[Material],
) -> Result<usize> {
    if primitive.positions.len() > MAX_MESH_VERTICES {
        return Err(MeshError::limit_exceeded(
            article_index,
            "vertices",
            MAX_MESH_VERTICES,
            primitive.positions.len(),
        )
        .into());
    }
    if primitive.vertex_indices.len() > MAX_MESH_POLYGONS * CORNERS_PER_POLYGON {
        return Err(MeshError::limit_exceeded(
            article_index,
            "polygons",
            MAX_MESH_POLYGONS,
            primitive.vertex_indices.len() / CORNERS_PER_POLYGON,
        )
        .into());
    }
    if primitive.uvs.len() > MAX_MESH_POLYGONS * CORNERS_PER_POLYGON {
        return Err(MeshError::limit_exceeded(
            article_index,
            "uvs",
            MAX_MESH_POLYGONS * CORNERS_PER_POLYGON,
            primitive.uvs.len(),
        )
        .into());
    }
    if primitive.prim_type != prim_type::LIST {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "primitive_type",
            format!(
                "Primitive {primitive_index} uses type {}, but mesh editing requires triangle lists",
                primitive.prim_type
            ),
        )
        .into());
    }
    let corners = if primitive.vertex_indices.is_empty() {
        if primitive.colors.is_empty() {
            primitive.positions.len()
        } else {
            primitive.colors.len().min(primitive.positions.len())
        }
    } else {
        primitive.vertex_indices.len()
    };
    if corners == 0 || !corners.is_multiple_of(CORNERS_PER_POLYGON) {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "triangle_list",
            format!(
                "Primitive {primitive_index} has {corners} corners, which do not form whole triangles"
            ),
        )
        .into());
    }
    for (corner, &index) in primitive.vertex_indices.iter().enumerate() {
        if usize::from(index) >= primitive.positions.len() {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "vertex_index",
                format!(
                    "Primitive {primitive_index} corner {corner} has vertex index {index} outside its {} positions",
                    primitive.positions.len()
                ),
            )
            .into());
        }
    }
    if !primitive
        .positions
        .iter()
        .flatten()
        .all(|value| value.is_finite())
    {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "invalid_attribute",
            format!("Primitive {primitive_index} has a non-finite position"),
        )
        .into());
    }
    if !primitive.uvs.is_empty() {
        if primitive.uv_indices.is_empty() {
            if primitive.uvs.len() < corners {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "incomplete_uvs",
                    format!(
                        "Primitive {primitive_index} has {} UVs for {corners} corners",
                        primitive.uvs.len()
                    ),
                )
                .into());
            }
        } else if primitive.uv_indices.len() != corners {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "incomplete_uvs",
                format!(
                    "Primitive {primitive_index} has {} UV indices for {corners} corners",
                    primitive.uv_indices.len()
                ),
            )
            .into());
        }
        for (corner, &index) in primitive.uv_indices.iter().enumerate() {
            if usize::from(index) >= primitive.uvs.len() {
                return Err(MeshError::unsupported_layout(
                    article_index,
                    Some(primitive_index),
                    "uv_index",
                    format!(
                        "Primitive {primitive_index} corner {corner} has UV index {index} outside its {} UVs",
                        primitive.uvs.len()
                    ),
                )
                .into());
            }
        }
        if !primitive
            .uvs
            .iter()
            .flatten()
            .all(|value| value.is_finite())
        {
            return Err(MeshError::unsupported_layout(
                article_index,
                Some(primitive_index),
                "invalid_attribute",
                format!("Primitive {primitive_index} has a non-finite UV"),
            )
            .into());
        }
    }
    if materials.get(usize::from(primitive.material)).is_none() {
        return Err(MeshError::unsupported_layout(
            article_index,
            Some(primitive_index),
            "material_index",
            format!(
                "Primitive {primitive_index} references material {}, but the CRP has {} materials",
                primitive.material,
                materials.len()
            ),
        )
        .into());
    }
    Ok(corners)
}

fn corner_uv(primitive: &Primitive, corner: usize) -> [f32; 2] {
    let index = primitive
        .uv_indices
        .get(corner)
        .map_or(corner, |&index| usize::from(index));
    primitive.uvs[index]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crp_export::{NewPart, floats, sort_parts, write_circuit},
        objects::{Transform, read_crp},
        stream_binding::fixtures::opaque_parts as primitive_parts,
        track_geometry::decode_article,
    };
    use nfs_assets::track::TrackGeometry;
    use nfs_formats::crp::Primitive;
    use serde_json::json;

    fn base_data(flags: u32, tag: &[u8; 4]) -> Vec<u8> {
        let mut base = vec![0; 112];
        base[0..4].copy_from_slice(&flags.to_le_bytes());
        base[68..72].copy_from_slice(tag);
        base
    }

    fn material_data(texture: &[u8; 4]) -> Vec<u8> {
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(texture);
        material
    }

    fn library_parts(tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(0x8000, tag)),
            NewPart::level(tags::NAME, b"Mesh fixture\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
        ];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[2..]);
        parts
    }

    fn animated_parts(tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = library_parts(tag, primitives);
        parts.push(NewPart::level(tags::ANQT, vec![0; 52]));
        parts
    }

    fn crp(articles: Vec<Vec<NewPart>>, textures: &[[u8; 4]]) -> Vec<u8> {
        let mut level = vec![crate::stream_binding::fixtures::method(
            "Opaque",
            &crate::stream_binding::fixtures::OPAQUE_OPS,
        )];
        level.extend(textures.iter().enumerate().map(|(index, texture)| {
            NewPart::part(
                tags::MT,
                u16::try_from(index).unwrap(),
                1,
                material_data(texture),
            )
        }));
        let mut articles = articles;
        articles.push(crate::stream_binding::fixtures::native_opaque_article(
            "Native fixture",
        ));
        write_circuit(articles, level).unwrap()
    }

    /// The packed article parts and the bindings they were packed with.
    fn packed_parts(
        asset: &PrivateMeshAsset,
        crp: &Crp,
        bytes: &[u8],
    ) -> (Vec<NewPart>, SourceBindings) {
        let bindings = SourceBindings::resolve(crp, bytes).unwrap();
        let parts = asset.parts(&bindings.table()).unwrap();
        (parts, bindings)
    }

    fn triangle_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 0.0, 2.0],
                [2.0, 0.0, 2.0],
            ],
            normals: Vec::new(),
            uvs: vec![
                [0.0, 0.0],
                [0.0, 1.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.25, 0.5],
                [0.75, 0.5],
            ],
            colors: vec![0xffff_ffff; 6],
            vertex_indices: vec![0, 1, 2, 1, 3, 2],
            uv_indices: vec![0, 1, 2, 3, 4, 5],
            vt_first: 0,
        }
    }

    fn seam_placement() -> (Vec<u8>, PlacementMesh) {
        let tag = b"TEST";
        let bytes = crp(
            vec![library_parts(tag, &[triangle_primitive()])],
            &[*b"test"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            7,
            "Seam prop".into(),
            "Seam prop".into(),
            u32::from_le_bytes(*tag),
            Transform::new([4.0, 5.0, 6.0]),
        );
        let placement = decode_placement(&parsed, &bytes, &object).unwrap();
        (bytes, placement)
    }

    #[test]
    fn seams_share_positions_and_keep_per_corner_uvs() {
        let (_bytes, placement) = seam_placement();
        let mesh = &placement.meshes[0];
        assert_eq!(placement.object_id, 7);
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.polygons.len(), 2);
        assert_eq!(
            mesh.vertices
                .iter()
                .map(|vertex| vertex.vertex_id)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(mesh.polygons[0].vertex_ids, [0, 1, 2]);
        assert_eq!(mesh.polygons[1].vertex_ids, [1, 3, 2]);
        assert_eq!(
            mesh.polygons[0].uvs,
            Some([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]])
        );
        assert_eq!(
            mesh.polygons[1].uvs,
            Some([[1.0, 1.0], [0.25, 0.5], [0.75, 0.5]])
        );
        // Positions 1 and 2 are shared across both faces even though their
        // corner UVs differ at the seam.
        assert_eq!(
            mesh.polygons[0].vertex_ids[1],
            mesh.polygons[1].vertex_ids[0]
        );
        assert_eq!(
            mesh.polygons[0].vertex_ids[2],
            mesh.polygons[1].vertex_ids[2]
        );
        assert_ne!(
            mesh.polygons[0].uvs.unwrap()[1],
            mesh.polygons[1].uvs.unwrap()[0]
        );

        let corners = placement
            .page(InspectionSection::Corners, 0, MAX_MESH_PAGE_ENTRIES)
            .unwrap();
        assert_eq!(corners.total, 6);
        let entries = corners.entries;
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry["corner_id"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        for (index, entry) in entries.iter().enumerate() {
            assert_eq!(entry["mesh_id"], 0);
            assert_eq!(entry["polygon_id"], index / 3);
            assert_eq!(entry["corner"], index % 3);
            assert_eq!(entry["corner_id"], index);
        }
        assert_eq!(entries[1]["vertex_id"], 1);
        assert_eq!(entries[4]["vertex_id"], 3);
        assert_eq!(entries[1]["uv"], json!([0.0, 1.0]));
        assert_eq!(entries[3]["uv"], json!([1.0, 1.0]));

        let polygons = placement.page(InspectionSection::Polygons, 0, 2).unwrap();
        assert_eq!(polygons.total, 2);
        assert_eq!(polygons.entries[0]["material"], 0);
        assert_eq!(polygons.entries[0]["texture"], "test");
        assert_eq!(polygons.entries[0]["primitive_id"], 0);
    }

    #[test]
    fn pages_repeat_identical_ids_across_offsets_and_limits() {
        let (_bytes, placement) = seam_placement();
        let all = |section| {
            placement
                .page(section, 0, MAX_MESH_PAGE_ENTRIES)
                .unwrap()
                .entries
                .into_iter()
                .map(|entry| entry.to_string())
                .collect::<Vec<_>>()
        };
        let expected = [
            (InspectionSection::Meshes, all(InspectionSection::Meshes)),
            (
                InspectionSection::Vertices,
                all(InspectionSection::Vertices),
            ),
            (
                InspectionSection::Polygons,
                all(InspectionSection::Polygons),
            ),
            (InspectionSection::Corners, all(InspectionSection::Corners)),
        ];
        for (section, expected) in expected {
            for limit in 1..=3 {
                let mut collected = Vec::new();
                let mut offset = 0;
                loop {
                    let page = placement.page(section, offset, limit).unwrap();
                    assert_eq!(page.section, section.name());
                    assert_eq!(page.offset, offset);
                    assert_eq!(page.limit, limit);
                    assert_eq!(page.total, expected.len() as u64);
                    collected.extend(page.entries.iter().map(ToString::to_string));
                    match page.next_offset {
                        Some(next) => {
                            assert_eq!(next, offset + page.entries.len() as u64);
                            offset = next;
                        }
                        None => break,
                    }
                }
                assert_eq!(collected, expected, "section {}", section.name());
            }
            let empty = placement.page(section, expected.len() as u64, 1).unwrap();
            assert!(empty.entries.is_empty());
            assert_eq!(empty.next_offset, None);
        }

        let again = {
            let bytes = seam_placement().0;
            let parsed = Crp::parse(&bytes).unwrap();
            let object = Object::scene_placement(
                7,
                "Seam prop".into(),
                "Seam prop".into(),
                u32::from_le_bytes(*b"TEST"),
                Transform::new([4.0, 5.0, 6.0]),
            );
            decode_placement(&parsed, &bytes, &object).unwrap()
        };
        assert_eq!(again, placement);
    }

    #[test]
    fn duplicate_source_positions_keep_distinct_addresses() {
        let mut primitive = triangle_primitive();
        primitive.positions = vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            // Same coordinates as position 1, but a distinct source entry.
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
        ];
        primitive.uvs = vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [2.0, 0.0],
            [2.0, 1.0],
            [3.0, 0.0],
        ];
        primitive.colors = vec![0xffff_ffff; 6];
        primitive.vertex_indices = vec![0, 1, 2, 3, 4, 2];
        primitive.uv_indices = vec![0, 1, 2, 3, 4, 5];
        let bytes = crp(vec![library_parts(b"DUPL", &[primitive])], &[*b"dupl"]);
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            11,
            "Duplicate".into(),
            "Duplicate".into(),
            u32::from_le_bytes(*b"DUPL"),
            Transform::new([0.0; 3]),
        );
        let placement = decode_placement(&parsed, &bytes, &object).unwrap();
        let mesh = &placement.meshes[0];
        assert_eq!(mesh.vertices.len(), 5);
        assert_eq!(mesh.vertices[1].position, mesh.vertices[3].position);
        assert_ne!(mesh.vertices[1].vertex_id, mesh.vertices[3].vertex_id);
        assert_eq!(mesh.polygons[0].vertex_ids, [0, 1, 2]);
        assert_eq!(mesh.polygons[1].vertex_ids, [3, 4, 2]);
        // The shared source index 2 keeps one address between both faces even
        // though the duplicate position next to it does not.
        assert_eq!(
            mesh.polygons[0].vertex_ids[2],
            mesh.polygons[1].vertex_ids[2]
        );
    }

    #[test]
    fn non_triangle_layouts_are_rejected() {
        let mut primitive = triangle_primitive();
        primitive.prim_type = prim_type::STRIP;
        let bytes = crp(vec![library_parts(b"STRP", &[primitive])], &[*b"strp"]);
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            12,
            "Strip".into(),
            "Strip".into(),
            u32::from_le_bytes(*b"STRP"),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("primitive_type"));
        assert_eq!(error.primitive_index, Some(0));
    }

    #[test]
    fn rejects_world_physics_and_animated_articles() {
        let tag = b"PHYS";
        let bytes = crp(
            vec![{
                let mut parts = vec![
                    NewPart::level(tags::BASE, base_data(0, tag)),
                    NewPart::level(tags::NAME, b"Physics\0".to_vec()),
                ];
                parts.extend(primitive_parts(&[triangle_primitive()]).unwrap());
                sort_parts(&mut parts[1..]);
                parts
            }],
            &[*b"phys"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            9,
            "Physics".into(),
            "Physics".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_target");
        assert_eq!(error.reason, Some("physics_article"));
        assert_eq!(error.article_index, Some(0));

        let animated_tag = b"ANIM";
        let bytes = crp(
            vec![animated_parts(animated_tag, &[triangle_primitive()])],
            &[*b"anim"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            10,
            "Animated".into(),
            "Animated".into(),
            u32::from_le_bytes(*animated_tag),
            Transform::new([0.0; 3]),
        );
        let error = decode_placement(&parsed, &bytes, &object).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("animated_article"));

        let world_geometry = parsed
            .article_geometry(&bytes, &parsed.articles(&bytes).unwrap()[0])
            .unwrap();
        let mut skipped = 0;
        let article = decode_article(&world_geometry, 0, &mut skipped);
        let mut objects = Vec::new();
        read_crp(
            &parsed,
            &bytes,
            &TrackGeometry {
                world: vec![article],
                library: Vec::new(),
                instances: Vec::new(),
                skipped_primitives: 0,
            },
            &mut objects,
        )
        .unwrap();
        let error = decode_placement(&parsed, &bytes, &objects[0]).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "unsupported_target");
        assert_eq!(error.reason, Some("world_article"));
    }

    fn fabricated_primitive(positions: usize, corners: usize) -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0]; positions],
            normals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            vertex_indices: (0..corners).map(|corner| (corner % 3) as u8).collect(),
            uv_indices: Vec::new(),
            vt_first: 0,
        }
    }

    fn fabricated_geometry(primitive: Primitive) -> ArticleGeometry {
        ArticleGeometry {
            name: "Fabricated".into(),
            base: Some(Base::parse(&base_data(0x8000, b"FABR"), 0).unwrap()),
            transform: None,
            transforms: Vec::new(),
            primitives: vec![primitive],
        }
    }

    #[test]
    fn count_and_page_limits_are_enforced() {
        let materials = [Material::parse(&material_data(b"test"), 0).unwrap()];
        let too_many = fabricated_geometry(fabricated_primitive(
            MAX_MESH_VERTICES + 1,
            CORNERS_PER_POLYGON,
        ));
        let error = decode_mesh(
            0,
            0,
            u32::from_le_bytes(*b"FABR"),
            &too_many,
            &[Some(1)],
            &materials,
            false,
        )
        .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("vertices"));
        assert_eq!(error.max, Some(MAX_MESH_VERTICES as u64));

        let too_many_polygons = fabricated_geometry(fabricated_primitive(
            3,
            (MAX_MESH_POLYGONS + 1) * CORNERS_PER_POLYGON,
        ));
        let error = decode_mesh(
            0,
            0,
            u32::from_le_bytes(*b"FABR"),
            &too_many_polygons,
            &[Some(1)],
            &materials,
            false,
        )
        .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("polygons"));
        assert_eq!(error.max, Some(MAX_MESH_POLYGONS as u64));

        let (_bytes, placement) = seam_placement();
        let error = placement
            .page(InspectionSection::Vertices, 0, 0)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<MeshError>().unwrap().code,
            "invalid_bounds"
        );
        let error = placement
            .page(InspectionSection::Vertices, 0, MAX_MESH_PAGE_ENTRIES + 1)
            .unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("page_entries"));
        let error = placement
            .page(InspectionSection::Vertices, 99, 1)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<MeshError>().unwrap().code,
            "invalid_bounds"
        );
        assert!(InspectionSection::parse("faces").is_none());
        assert_eq!(
            InspectionSection::parse("corners"),
            Some(InspectionSection::Corners)
        );
    }

    #[test]
    fn an_oversized_page_entry_reports_the_byte_limit() {
        let placement = PlacementMesh {
            object_id: 1,
            asset_tag: 0,
            meshes: vec![DecodedMesh {
                mesh_id: 0,
                article_index: 0,
                name: "x".repeat(MAX_MESH_PAGE_BYTES),
                tag: 0,
                vertices: Vec::new(),
                polygons: Vec::new(),
                materials: BTreeMap::new(),
            }],
        };
        let error = placement.page(InspectionSection::Meshes, 0, 1).unwrap_err();
        let error = error.downcast_ref::<MeshError>().unwrap();
        assert_eq!(error.code, "page_too_large");
        assert_eq!(error.limit, Some("page_bytes"));
        assert_eq!(error.max, Some(MAX_MESH_PAGE_BYTES as u64));
    }

    fn mesh_error(error: anyhow::Error) -> MeshError {
        error.downcast::<MeshError>().unwrap()
    }

    fn simple_placement(
        positions: &[[f32; 3]],
        polygons: &[[usize; CORNERS_PER_POLYGON]],
    ) -> PlacementMesh {
        PlacementMesh {
            object_id: 1,
            asset_tag: 0,
            meshes: vec![DecodedMesh {
                mesh_id: 0,
                article_index: 0,
                name: "Operation fixture".into(),
                tag: 0,
                vertices: positions
                    .iter()
                    .enumerate()
                    .map(|(index, position)| MeshVertex {
                        vertex_id: index,
                        position: Vec3::from_array(*position),
                        vertex_part: Some(1),
                        source_index: index,
                    })
                    .collect(),
                polygons: polygons
                    .iter()
                    .enumerate()
                    .map(|(index, vertex_ids)| MeshPolygon {
                        polygon_id: index,
                        vertex_ids: *vertex_ids,
                        uvs: Some([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]]),
                        material: 0,
                        primitive_index: 0,
                    })
                    .collect(),
                materials: BTreeMap::from([(0, None)]),
            }],
        }
    }

    fn valid_face(vertex_ids: [usize; CORNERS_PER_POLYGON]) -> MeshTriangleFace {
        MeshTriangleFace {
            vertex_ids,
            material: 0,
            uvs: [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
        }
    }

    fn existing_face(placement: &PlacementMesh, polygon_index: usize) -> MeshTriangleFace {
        let polygon = &placement.meshes[0].polygons[polygon_index];
        MeshTriangleFace {
            vertex_ids: polygon.vertex_ids,
            material: polygon.material,
            uvs: polygon.uvs.unwrap(),
        }
    }

    fn apply_error(placement: &PlacementMesh, operations: &[MeshOperation]) -> MeshError {
        mesh_error(placement.apply(0, operations).unwrap_err())
    }

    #[test]
    fn unsupported_article_layouts_are_rejected() {
        let materials = [Material::parse(&material_data(b"test"), 0).unwrap()];
        let tag = u32::from_le_bytes(*b"FABR");

        let mut geometry = fabricated_geometry(fabricated_primitive(3, 3));
        let mut second = fabricated_primitive(3, 3);
        second.lod = 1;
        geometry.primitives.push(second);
        let error = mesh_error(
            decode_mesh(0, 0, tag, &geometry, &[Some(1), Some(2)], &materials, false).unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("multiple_lods"));
        assert_eq!(error.article_index, Some(0));

        let mut geometry = fabricated_geometry(fabricated_primitive(3, 3));
        geometry.transform = Some(Mat4::from_translation(Vec3::X).to_cols_array());
        let error = mesh_error(
            decode_mesh(0, 0, tag, &geometry, &[Some(1)], &materials, false).unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("article_transform"));

        let mut geometry = fabricated_geometry(fabricated_primitive(3, 3));
        geometry.transforms = vec![(0, Mat4::from_translation(Vec3::X).to_cols_array())];
        let error = mesh_error(
            decode_mesh(0, 0, tag, &geometry, &[Some(1)], &materials, false).unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("article_transform"));
    }

    #[test]
    fn primitive_attribute_guards_are_rejected() {
        let materials = [Material::parse(&material_data(b"test"), 0).unwrap()];
        let tag = u32::from_le_bytes(*b"FABR");
        let decode = |primitive: Primitive, vertex_parts: &[Option<u32>]| {
            let geometry = fabricated_geometry(primitive);
            mesh_error(
                decode_mesh(0, 0, tag, &geometry, vertex_parts, &materials, false).unwrap_err(),
            )
        };

        let error = decode(fabricated_primitive(3, 3), &[None]);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("missing_vertex_stream"));
        assert_eq!(error.primitive_index, Some(0));

        let mut primitive = fabricated_primitive(3, 6);
        primitive.uvs = vec![[0.0, 0.0]; 3];
        let error = decode(primitive, &[Some(1)]);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("incomplete_uvs"));
        assert_eq!(error.primitive_index, Some(0));

        let mut primitive = fabricated_primitive(3, 6);
        primitive.uvs = vec![[0.0, 0.0]; 6];
        primitive.uv_indices = vec![0, 1, 2];
        let error = decode(primitive, &[Some(1)]);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("incomplete_uvs"));
        assert_eq!(error.primitive_index, Some(0));

        let mut primitive = fabricated_primitive(3, 6);
        primitive.uvs = vec![[0.0, 0.0]; 6];
        primitive.uv_indices = vec![0, 1, 2, 3, 4, 6];
        let error = decode(primitive, &[Some(1)]);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("uv_index"));
        assert_eq!(error.primitive_index, Some(0));

        let mut primitive = fabricated_primitive(3, 3);
        primitive.material = 1;
        let error = decode(primitive, &[Some(1)]);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("material_index"));
        assert_eq!(error.primitive_index, Some(0));
    }

    #[test]
    fn zero_distance_moves_and_identical_replacements_are_noops() {
        let placement = seam_placement().1;
        let snapshot = placement.clone();
        let position = placement.meshes[0].vertices[0].position.to_array();
        let edited = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position,
                })],
            )
            .unwrap();
        assert!(!edited.changed);
        assert_eq!(edited.moved_vertices, 0);
        assert_eq!(edited.added_polygons, 0);
        assert_eq!(edited.replaced_polygons, 0);
        assert_eq!(edited.removed_polygons, 0);
        assert_eq!(edited.mesh, placement.meshes[0]);

        let empty = placement.apply(0, &[]).unwrap();
        assert!(!empty.changed);
        assert_eq!(empty.mesh, placement.meshes[0]);

        let face = existing_face(&placement, 0);
        let replaced = placement
            .apply(
                0,
                &[MeshOperation::ReplaceTriangle {
                    polygon_id: 0,
                    face,
                }],
            )
            .unwrap();
        assert!(!replaced.changed);
        assert_eq!(replaced.replaced_polygons, 0);
        assert_eq!(placement, snapshot);
    }

    #[test]
    fn vertex_moves_update_positions_and_recompute_normals() {
        let placement = seam_placement().1;
        let snapshot = placement.clone();
        let edited = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 1.0, 0.0],
                })],
            )
            .unwrap();
        assert!(edited.changed);
        assert_eq!(edited.moved_vertices, 1);
        assert_eq!(edited.mesh.vertices[0].position, Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(edited.mesh.polygons, placement.meshes[0].polygons);
        for normal in edited.normals.values() {
            assert!(normal.is_finite());
            assert!((normal.length() - 1.0).abs() < 1e-5);
        }
        let expected = Vec3::new(1.0, 2.0, 1.0).normalize();
        assert!((edited.normals[&0] - expected).length() < 1e-5);
        assert_eq!(placement, snapshot);
    }

    #[test]
    fn add_triangle_extends_dense_ids_and_normals() {
        let placement = seam_placement().1;
        let face = valid_face([0, 3, 2]);
        let edited = placement
            .apply(0, &[MeshOperation::AddTriangle(face)])
            .unwrap();
        assert!(edited.changed);
        assert_eq!(edited.added_polygons, 1);
        assert_eq!(edited.moved_vertices, 0);
        assert_eq!(edited.replaced_polygons, 0);
        assert_eq!(edited.removed_polygons, 0);
        assert_eq!(
            edited
                .mesh
                .polygons
                .iter()
                .map(|polygon| polygon.polygon_id)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );
        let added = &edited.mesh.polygons[2];
        assert_eq!(added.vertex_ids, face.vertex_ids);
        assert_eq!(added.uvs, Some(face.uvs));
        assert_eq!(added.material, face.material);
        assert_eq!(added.primitive_index, ADDED_TRIANGLE_PRIMITIVE);
        for vertex_id in 0..4 {
            let normal = edited.normals.get(&vertex_id).unwrap();
            assert!((normal.length() - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn replace_triangle_changes_topology_and_attributes() {
        let mut placement = seam_placement().1;
        placement.meshes[0]
            .materials
            .insert(1, Some("other".into()));
        let face = MeshTriangleFace {
            vertex_ids: [1, 3, 0],
            material: 1,
            uvs: [[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]],
        };
        let edited = placement
            .apply(
                0,
                &[MeshOperation::ReplaceTriangle {
                    polygon_id: 0,
                    face,
                }],
            )
            .unwrap();
        assert!(edited.changed);
        assert_eq!(edited.replaced_polygons, 1);
        assert_eq!(edited.mesh.polygons[0].vertex_ids, face.vertex_ids);
        assert_eq!(edited.mesh.polygons[0].uvs, Some(face.uvs));
        assert_eq!(edited.mesh.polygons[0].material, 1);
        assert_eq!(edited.mesh.polygons[0].polygon_id, 0);
        assert_eq!(edited.mesh.polygons[1], placement.meshes[0].polygons[1]);
        for normal in edited.normals.values() {
            assert!(normal.is_finite());
            assert!((normal.length() - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn remove_triangle_renumbers_ids_and_drops_orphan_normals() {
        let placement = seam_placement().1;
        let edited = placement
            .apply(0, &[MeshOperation::RemoveTriangle { polygon_id: 0 }])
            .unwrap();
        assert!(edited.changed);
        assert_eq!(edited.removed_polygons, 1);
        assert_eq!(edited.mesh.polygons.len(), 1);
        assert_eq!(edited.mesh.polygons[0].polygon_id, 0);
        assert_eq!(edited.mesh.polygons[0].vertex_ids, [1, 3, 2]);
        assert_eq!(edited.mesh.vertices.len(), 4);
        assert!(!edited.normals.contains_key(&0));
        for vertex_id in [1, 2, 3] {
            assert!(edited.normals.contains_key(&vertex_id));
        }
    }

    #[test]
    fn removing_the_last_triangle_is_rejected() {
        let mut placement = seam_placement().1;
        placement.meshes[0].polygons.truncate(1);
        let snapshot = placement.clone();
        let error = apply_error(
            &placement,
            &[MeshOperation::RemoveTriangle { polygon_id: 0 }],
        );
        assert_eq!(error.code, "empty_mesh");
        assert_eq!(error.reason, Some("last_triangle"));
        assert_eq!(error.operation, Some("remove_triangle"));
        assert_eq!(placement, snapshot);
    }

    #[test]
    fn invalid_references_and_attributes_are_rejected() {
        let placement = seam_placement().1;
        let snapshot = placement.clone();
        let errors = [
            placement.apply(7, &[]).unwrap_err(),
            placement
                .apply(
                    0,
                    &[MeshOperation::MoveVertex(MeshVertexMove {
                        vertex_id: 99,
                        position: [0.0, 0.0, 0.0],
                    })],
                )
                .unwrap_err(),
            placement
                .apply(0, &[MeshOperation::RemoveTriangle { polygon_id: 99 }])
                .unwrap_err(),
            placement
                .apply(
                    0,
                    &[MeshOperation::ReplaceTriangle {
                        polygon_id: 99,
                        face: valid_face([0, 1, 2]),
                    }],
                )
                .unwrap_err(),
            placement
                .apply(0, &[MeshOperation::AddTriangle(valid_face([0, 1, 99]))])
                .unwrap_err(),
            placement
                .apply(
                    0,
                    &[MeshOperation::AddTriangle(MeshTriangleFace {
                        material: 7,
                        ..valid_face([0, 1, 2])
                    })],
                )
                .unwrap_err(),
            placement
                .apply(
                    0,
                    &[MeshOperation::AddTriangle(MeshTriangleFace {
                        uvs: [[f32::NAN, 0.0], [0.0, 0.0], [0.0, 0.0]],
                        ..valid_face([0, 1, 2])
                    })],
                )
                .unwrap_err(),
        ];
        let expected = [
            ("invalid_reference", "mesh_id", None, None),
            ("invalid_reference", "vertex_id", Some(99), None),
            ("invalid_reference", "polygon_id", None, Some(99)),
            ("invalid_reference", "polygon_id", None, Some(99)),
            ("invalid_reference", "vertex_id", Some(99), None),
            ("invalid_reference", "material", None, None),
            ("invalid_attribute", "uv", None, None),
        ];
        for (error, (code, reason, vertex_id, polygon_id)) in errors.into_iter().zip(expected) {
            let error = mesh_error(error);
            assert_eq!(error.code, code);
            assert_eq!(error.reason, Some(reason));
            assert_eq!(error.vertex_id, vertex_id);
            assert_eq!(error.polygon_id, polygon_id);
            assert_eq!(error.object_id, Some(7));
            assert!(error.operation.is_some());
        }
        assert_eq!(placement, snapshot);
    }

    #[test]
    fn duplicate_targets_are_rejected() {
        let placement = seam_placement().1;
        let movement = MeshVertexMove {
            vertex_id: 0,
            position: [0.0, 1.0, 0.0],
        };
        let error = apply_error(
            &placement,
            &[
                MeshOperation::MoveVertex(movement),
                MeshOperation::MoveVertex(movement),
            ],
        );
        assert_eq!(error.code, "duplicate_target");
        assert_eq!(error.reason, Some("vertex_id"));
        assert_eq!(error.vertex_id, Some(0));
        assert_eq!(error.operation, Some("move_vertex"));

        let face = existing_face(&placement, 0);
        let error = apply_error(
            &placement,
            &[
                MeshOperation::RemoveTriangle { polygon_id: 0 },
                MeshOperation::ReplaceTriangle {
                    polygon_id: 0,
                    face,
                },
            ],
        );
        assert_eq!(error.code, "duplicate_target");
        assert_eq!(error.reason, Some("polygon_id"));
        assert_eq!(error.polygon_id, Some(0));
    }

    #[test]
    fn out_of_bound_and_non_finite_moves_are_rejected() {
        let placement = seam_placement().1;
        for position in [
            [MAX_MESH_COORDINATE + 1.0, 0.0, 0.0],
            [f32::NAN, 0.0, 0.0],
            [f32::INFINITY, 0.0, 0.0],
        ] {
            let error = apply_error(
                &placement,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position,
                })],
            );
            assert_eq!(error.code, "invalid_attribute");
            assert_eq!(error.reason, Some("position"));
            assert_eq!(error.vertex_id, Some(0));
        }
        let edited = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [MAX_MESH_COORDINATE, 0.0, 0.0],
                })],
            )
            .unwrap();
        assert!(edited.changed);
    }

    #[test]
    fn degenerate_triangles_are_rejected() {
        let collinear = simple_placement(
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            &[[0, 2, 3]],
        );
        let error = apply_error(
            &collinear,
            &[MeshOperation::AddTriangle(valid_face([0, 1, 2]))],
        );
        assert_eq!(error.code, "degenerate_triangle");
        assert_eq!(error.reason, Some("zero_area"));
        assert_eq!(error.operation, Some("add_triangle"));
        assert_eq!(error.object_id, Some(1));

        let error = apply_error(
            &collinear,
            &[MeshOperation::AddTriangle(valid_face([0, 0, 3]))],
        );
        assert_eq!(error.code, "degenerate_triangle");
        assert_eq!(error.reason, Some("duplicate_vertex"));

        let coincident = simple_placement(
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            &[[0, 3, 1]],
        );
        let error = apply_error(
            &coincident,
            &[MeshOperation::AddTriangle(valid_face([0, 1, 2]))],
        );
        assert_eq!(error.code, "degenerate_triangle");
        assert_eq!(error.reason, Some("coincident_vertices"));

        let seam = seam_placement().1;
        let error = apply_error(
            &seam,
            &[MeshOperation::MoveVertex(MeshVertexMove {
                vertex_id: 2,
                position: [1.0, 0.0, 0.0],
            })],
        );
        assert_eq!(error.code, "degenerate_triangle");
        assert_eq!(error.reason, Some("zero_area"));
        assert_eq!(error.operation, Some("move_vertex"));
        assert_eq!(error.polygon_id, Some(0));

        let error = apply_error(
            &collinear,
            &[MeshOperation::ReplaceTriangle {
                polygon_id: 0,
                face: valid_face([0, 1, 2]),
            }],
        );
        assert_eq!(error.code, "degenerate_triangle");
        assert_eq!(error.operation, Some("replace_triangle"));
    }

    #[test]
    fn operations_use_the_snapshot_ids_only() {
        let placement = seam_placement().1;
        let added = valid_face([0, 2, 3]);
        let error = apply_error(
            &placement,
            &[
                MeshOperation::AddTriangle(added),
                MeshOperation::RemoveTriangle { polygon_id: 2 },
            ],
        );
        assert_eq!(error.code, "invalid_reference");
        assert_eq!(error.reason, Some("polygon_id"));
        assert_eq!(error.polygon_id, Some(2));

        let face = existing_face(&placement, 1);
        let edited = placement
            .apply(
                0,
                &[
                    MeshOperation::MoveVertex(MeshVertexMove {
                        vertex_id: 0,
                        position: [0.0, 1.0, 0.0],
                    }),
                    MeshOperation::ReplaceTriangle {
                        polygon_id: 1,
                        face,
                    },
                ],
            )
            .unwrap();
        assert!(edited.changed);
        assert_eq!(edited.moved_vertices, 1);
        assert_eq!(edited.replaced_polygons, 0);
        assert_eq!(edited.mesh.polygons[1], placement.meshes[0].polygons[1]);
    }

    #[test]
    fn operation_and_polygon_limits_are_enforced() {
        let placement = seam_placement().1;
        let operations =
            vec![MeshOperation::RemoveTriangle { polygon_id: 0 }; MAX_MESH_OPERATIONS + 1];
        let error = apply_error(&placement, &operations);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("operations"));
        assert_eq!(error.max, Some(MAX_MESH_OPERATIONS as u64));
        assert_eq!(error.found, Some((MAX_MESH_OPERATIONS + 1) as u64));

        let mut full = simple_placement(
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            &[[0, 1, 2]],
        );
        full.meshes[0].polygons = (0..MAX_MESH_POLYGONS)
            .map(|polygon_id| MeshPolygon {
                polygon_id,
                vertex_ids: [0, 1, 2],
                uvs: Some([[0.0, 0.0]; CORNERS_PER_POLYGON]),
                material: 0,
                primitive_index: 0,
            })
            .collect();
        let error = apply_error(&full, &[MeshOperation::AddTriangle(valid_face([0, 1, 2]))]);
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("polygons"));
        assert_eq!(error.max, Some(MAX_MESH_POLYGONS as u64));
        assert_eq!(error.found, Some((MAX_MESH_POLYGONS + 1) as u64));
    }

    #[test]
    fn cancelling_normals_are_reported_instead_of_stored() {
        let placement = simple_placement(
            &[
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, -1.0, 0.0],
            ],
            &[[0, 1, 2], [0, 1, 3]],
        );
        let no_op = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 0.0, 0.0],
                })],
            )
            .unwrap();
        assert!(!no_op.changed);
        assert!(!no_op.normals.contains_key(&0));
        assert!(!no_op.normals.contains_key(&1));
        assert!(no_op.normals.contains_key(&2));
        assert!(no_op.normals.contains_key(&3));

        let error = apply_error(
            &placement,
            &[MeshOperation::MoveVertex(MeshVertexMove {
                vertex_id: 0,
                position: [0.5, 0.0, 0.0],
            })],
        );
        assert_eq!(error.code, "inconsistent_normals");
        assert_eq!(error.reason, Some("normal"));
        assert_eq!(error.vertex_id, Some(0));
    }

    fn polygon_positions(mesh: &DecodedMesh, ids: [usize; CORNERS_PER_POLYGON]) -> Vec<Vec3> {
        ids.iter()
            .map(|vertex_id| {
                mesh.vertices
                    .iter()
                    .find(|vertex| vertex.vertex_id == *vertex_id)
                    .unwrap()
                    .position
            })
            .collect()
    }

    fn private_asset(edited: &EditedPlacement, tag: &[u8; 4], bytes: &[u8]) -> PrivateMeshAsset {
        let crp = Crp::parse(bytes).unwrap();
        PrivateMeshAsset::from_edit(edited, u32::from_le_bytes(*tag), &crp, bytes).unwrap()
    }

    #[test]
    fn private_asset_packs_the_edited_mesh_without_changing_the_source_article() {
        let (bytes, placement) = seam_placement();
        let edited = placement
            .apply(
                0,
                &[
                    MeshOperation::MoveVertex(MeshVertexMove {
                        vertex_id: 0,
                        position: [0.0, 2.0, 0.0],
                    }),
                    MeshOperation::ReplaceTriangle {
                        polygon_id: 1,
                        face: MeshTriangleFace {
                            vertex_ids: [1, 3, 0],
                            material: 0,
                            uvs: [[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]],
                        },
                    },
                ],
            )
            .unwrap();
        let tag = b"i001";
        let asset = private_asset(&edited, tag, &bytes);
        assert_eq!(asset.tag(), u32::from_le_bytes(*tag));
        assert_eq!(asset.name(), "Mesh fixture");
        assert_eq!(asset.polygons(), edited.mesh.polygons.len());
        assert_eq!(asset.primitives(), 1);
        assert_eq!(asset.vertices(), edited.mesh.vertices.len());

        let (parts, bindings) = packed_parts(&asset, &Crp::parse(&bytes).unwrap(), &bytes);
        let appended = crp_export::append_articles(&bytes, vec![parts], &bindings.table()).unwrap();
        let crp = Crp::parse(&appended).unwrap();
        let articles = crp.articles(&appended).unwrap();
        assert_eq!(articles.len(), 3);
        let original = Object::scene_placement(
            7,
            "Seam prop".into(),
            "Seam prop".into(),
            u32::from_le_bytes(*b"TEST"),
            Transform::new([4.0, 5.0, 6.0]),
        );
        let source_after = decode_placement(&crp, &appended, &original).unwrap();
        // Appending parts renumbers their entry-table indices, which the
        // decoded `vertex_part` records, but the shared article's positions,
        // polygons and materials must not change.
        assert_eq!(
            source_after.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>(),
            placement.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            source_after.meshes[0].polygons,
            placement.meshes[0].polygons
        );
        assert_eq!(
            source_after.meshes[0].materials,
            placement.meshes[0].materials
        );

        let private = Object::scene_placement(
            8,
            "Private mesh".into(),
            "Private mesh".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        let decoded = decode_placement(&crp, &appended, &private).unwrap();
        assert_eq!(decoded.meshes.len(), 1);
        let mesh = &decoded.meshes[0];
        assert_eq!(mesh.polygons.len(), edited.mesh.polygons.len());
        for (actual, expected) in mesh.polygons.iter().zip(&edited.mesh.polygons) {
            assert_eq!(actual.material, expected.material);
            assert_eq!(actual.uvs, expected.uvs);
            assert_eq!(
                polygon_positions(mesh, actual.vertex_ids),
                polygon_positions(&edited.mesh, expected.vertex_ids)
            );
        }
        // The source article's decoded geometry stays byte-equivalent.
        let source_articles = crp.articles(&appended).unwrap();
        let before = Crp::parse(&bytes).unwrap();
        assert_eq!(
            before
                .article_geometry(&bytes, &before.articles(&bytes).unwrap()[0])
                .unwrap(),
            crp.article_geometry(&appended, &source_articles[0])
                .unwrap()
        );
    }

    #[test]
    fn uvless_and_mixed_meshes_are_rejected_before_packing() {
        let (bytes, placement) = seam_placement();
        let crp = Crp::parse(&bytes).unwrap();
        let edited = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        assert!(edited.changed);

        let mut uvless = edited.clone();
        for polygon in &mut uvless.mesh.polygons {
            polygon.uvs = None;
        }
        let error = mesh_error(
            PrivateMeshAsset::from_edit(&uvless, u32::from_le_bytes(*b"i010"), &crp, &bytes)
                .unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("no_uvs"));
        assert_eq!(error.article_index, Some(0));
        assert_eq!(error.primitive_index, Some(0));

        let mut mixed = edited;
        mixed.mesh.polygons[1].uvs = None;
        let error = mesh_error(
            PrivateMeshAsset::from_edit(&mixed, u32::from_le_bytes(*b"i011"), &crp, &bytes)
                .unwrap_err(),
        );
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("mixed_uvs"));
        assert_eq!(error.article_index, Some(0));
    }

    #[test]
    fn private_asset_splits_oversized_primitives_and_keeps_triangle_order() {
        let (bytes, _placement) = seam_placement();
        let mut edited = seam_placement().1.apply(0, &[]).unwrap();
        let triangles = MAX_PRIMITIVE_CORNERS / CORNERS_PER_POLYGON + 1;
        edited.mesh.vertices = (0..3)
            .map(|index| MeshVertex {
                vertex_id: index,
                position: Vec3::new(index as f32, (index % 2) as f32, 0.0),
                vertex_part: Some(1),
                source_index: index,
            })
            .collect();
        edited.mesh.polygons = (0..triangles)
            .map(|polygon_id| MeshPolygon {
                polygon_id,
                vertex_ids: [0, 1, 2],
                uvs: Some([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
                material: 0,
                primitive_index: 0,
            })
            .collect();
        let tag = b"i002";
        let asset = private_asset(&edited, tag, &bytes);
        assert_eq!(asset.primitives(), 2);
        assert_eq!(asset.vertices(), 6);
        assert_eq!(asset.polygons(), triangles);

        let (parts, bindings) = packed_parts(&asset, &Crp::parse(&bytes).unwrap(), &bytes);
        let appended = crp_export::append_articles(&bytes, vec![parts], &bindings.table()).unwrap();
        let crp = Crp::parse(&appended).unwrap();
        let private = Object::scene_placement(
            8,
            "Split".into(),
            "Split".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        let decoded = decode_placement(&crp, &appended, &private).unwrap();
        let mesh = &decoded.meshes[0];
        assert_eq!(mesh.polygons.len(), triangles);
        for polygon in &mesh.polygons {
            assert_eq!(polygon.vertex_ids.len(), CORNERS_PER_POLYGON);
            assert_eq!(polygon.uvs, Some([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]));
        }
    }

    #[test]
    fn private_asset_splits_before_the_u8_uv_window_overflows() {
        let (bytes, _placement) = seam_placement();
        let mut edited = seam_placement().1.apply(0, &[]).unwrap();
        edited.mesh.vertices = (0..3)
            .map(|index| MeshVertex {
                vertex_id: index,
                position: Vec3::new(index as f32, (index % 2) as f32, 0.0),
                vertex_part: Some(1),
                source_index: index,
            })
            .collect();
        let triangles = 100;
        edited.mesh.polygons = (0..triangles)
            .map(|polygon_id| {
                let base = polygon_id as f32 * 3.0;
                MeshPolygon {
                    polygon_id,
                    vertex_ids: [0, 1, 2],
                    uvs: Some([[base, 0.0], [base + 1.0, 0.0], [base, 1.0]]),
                    material: 0,
                    primitive_index: 0,
                }
            })
            .collect();
        let asset = private_asset(&edited, b"i004", &bytes);
        assert_eq!(asset.primitives(), 2);
        assert_eq!(asset.vertices(), 6);
        assert_eq!(asset.polygons(), triangles);
    }

    #[test]
    fn private_asset_keeps_source_material_slots() {
        let tag = b"MULT";
        let mut second = triangle_primitive();
        second.material = 1;
        let bytes = crp(
            vec![library_parts(tag, &[triangle_primitive(), second])],
            &[*b"test", *b"more"],
        );
        let parsed = Crp::parse(&bytes).unwrap();
        let object = Object::scene_placement(
            7,
            "Multi".into(),
            "Multi".into(),
            u32::from_le_bytes(*tag),
            Transform::new([0.0; 3]),
        );
        let placement = decode_placement(&parsed, &bytes, &object).unwrap();
        assert_eq!(placement.meshes[0].polygons.len(), 4);
        let edited = placement
            .apply(
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 1.0, 0.0],
                })],
            )
            .unwrap();
        let private_tag = u32::from_le_bytes(*b"i005");
        let asset = PrivateMeshAsset::from_edit(&edited, private_tag, &parsed, &bytes).unwrap();
        assert_eq!(asset.primitives(), 2);
        let (parts, bindings) = packed_parts(&asset, &parsed, &bytes);
        let appended = crp_export::append_articles(&bytes, vec![parts], &bindings.table()).unwrap();
        let crp = Crp::parse(&appended).unwrap();
        let private = Object::scene_placement(
            8,
            "Private".into(),
            "Private".into(),
            private_tag,
            Transform::new([0.0; 3]),
        );
        let decoded = decode_placement(&crp, &appended, &private).unwrap();
        let materials = decoded.meshes[0]
            .polygons
            .iter()
            .map(|polygon| polygon.material)
            .collect::<Vec<_>>();
        assert_eq!(materials, [0, 0, 1, 1]);
        assert_eq!(
            decoded.meshes[0].materials.get(&1).map(Option::as_deref),
            Some(Some("more"))
        );
    }

    #[test]
    fn private_asset_rechecks_mesh_and_primitive_budgets() {
        let (bytes, _placement) = seam_placement();
        let crp = Crp::parse(&bytes).unwrap();
        let tag = u32::from_le_bytes(*b"i003");

        let mut too_many_vertices = seam_placement().1.apply(0, &[]).unwrap();
        too_many_vertices.mesh.vertices = (0..=MAX_MESH_VERTICES)
            .map(|index| MeshVertex {
                vertex_id: index,
                position: Vec3::ZERO,
                vertex_part: Some(1),
                source_index: index,
            })
            .collect();
        let error = mesh_error(
            PrivateMeshAsset::from_edit(&too_many_vertices, tag, &crp, &bytes).unwrap_err(),
        );
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("vertices"));
        assert_eq!(error.max, Some(MAX_MESH_VERTICES as u64));
        assert_eq!(error.found, Some((MAX_MESH_VERTICES + 1) as u64));

        let count = MAX_MESH_PRIMITIVES + 1;
        let mut too_many_primitives = seam_placement().1.apply(0, &[]).unwrap();
        too_many_primitives.mesh.vertices = (0..count * CORNERS_PER_POLYGON)
            .map(|index| MeshVertex {
                vertex_id: index,
                position: Vec3::new(index as f32, 0.0, 0.0),
                vertex_part: Some(1),
                source_index: index,
            })
            .collect();
        too_many_primitives.mesh.polygons = (0..count)
            .map(|index| MeshPolygon {
                polygon_id: index,
                vertex_ids: [
                    index * CORNERS_PER_POLYGON,
                    index * CORNERS_PER_POLYGON + 1,
                    index * CORNERS_PER_POLYGON + 2,
                ],
                uvs: Some([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
                material: u16::try_from(index).unwrap(),
                primitive_index: 0,
            })
            .collect();
        too_many_primitives.mesh.materials = (0..count)
            .map(|index| (u16::try_from(index).unwrap(), None))
            .collect();
        let error = mesh_error(
            PrivateMeshAsset::from_edit(&too_many_primitives, tag, &crp, &bytes).unwrap_err(),
        );
        assert_eq!(error.code, "limit_exceeded");
        assert_eq!(error.limit, Some("primitives"));
        assert_eq!(error.max, Some(MAX_MESH_PRIMITIVES as u64));
        assert_eq!(error.found, Some(count as u64));
    }
}
