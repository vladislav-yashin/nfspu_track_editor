//! Read-only terrain eligibility, boundary and world-space vertex exposure.
//!
//! This module is the foundation for the `edit_terrain` tool registered in a
//! later change. It classifies explicitly selected ground tiles, decodes their
//! current visual layouts, projects their vertices into world metres and
//! exposes the boundary edges that *may* join another tile. It never mutates
//! the document, a mesh, history, selection or revision; every function takes
//! the effective geometry and object list by shared reference. Disabled or
//! unsupported layouts are returned as structured read-only results, so no
//! mutation path exists for them.
//!
//! # Positive eligibility
//!
//! Only placed scene visuals whose CRP library articles carry the importer's
//! exact base flags and `I` tag namespace are eligible. That marker is proof
//! that the asset was authored as decorative visual data by this editor, not
//! inferred from a texture name, surface type or a failed collision query.
//! Native library layouts, CRP world articles (where road, collision and
//! gameplay geometry live), animated articles, multi-LOD layouts, non-triangle
//! streams and non-identity article transforms stay read-only with a reason.
//!
//! # World space
//!
//! Vertices are projected with the placement model matrix and converted back
//! with its inverse. A pair of world points is treated as the same point when
//! every component differs by at most
//! [`TERRAIN_WORLD_TOLERANCE_M`] + [`TERRAIN_WORLD_RELATIVE_TOLERANCE`] times
//! the larger magnitude. A placement is supported only when its transform is
//! finite, invertible, unreflected, uniformly scaled, free of shear and leaves
//! the local up axis aligned with world up (yaw rotations are supported). Every
//! vertex must return to its exposed world coordinate after local -> world ->
//! local -> world projection within that tolerance, measured on the world leg
//! so the relative term follows the exposed coordinate magnitude. World
//! coordinates are exposed as `f32`, whose spacing already reaches 7.8 mm near
//! 1e5 m. The relative term keeps the round-trip tolerance above that spacing
//! at every magnitude; at 1e5 m the tolerance is about 10 cm, which bounds the
//! residual local ambiguity at unit placement scale. That +-10 cm bound is
//! inherent to exposing world coordinates as `f32`; the check rejects only
//! placements that deviate further and keeps them read-only.
//!
//! # Boundaries and seams
//!
//! A boundary edge is an undirected triangle edge referenced by exactly one
//! face. An edge is joined only when both endpoints match another boundary
//! edge within the world tolerance; mere proximity or a shared plane is not
//! enough. A boundary with exactly one eligible counterpart on another
//! selected tile is a seam. A boundary joined to a read-only tile is protected.
//! A boundary with more than one counterpart is ambiguous and is excluded from
//! [`TerrainInspection::seams`]. Ambiguity propagates through a cluster, so an
//! edge that only matches the middle of a three-edge cluster is ambiguous too.
//!
//! # Height application
//!
//! [`plan_terrain_heights`] turns a batch of absolute world Y values into
//! validated working copies without mutating the document, meshes or objects.
//! Vertices addressed on a validation seam are grouped into one seam set per
//! coincident boundary position, so one requested height moves every copy of
//! that position across the joined tiles. An interior vertex is its own set.
//! Two requests for one set are accepted only when they name the same height;
//! incompatible heights are rejected before any working copy is built.
//!
//! A boundary vertex that is not part of a validated seam set is rejected as
//! an incomplete neighbor, because either an adjacent tile was omitted from the
//! selection or the matching edge was not a one-to-one seam. Protected and
//! ambiguous vertices, unsupported placements and read-only layouts are
//! rejected by the inspection's own structured reasons before any geometry is
//! built.
//!
//! Each candidate world point keeps its exposed XZ and receives the requested
//! world Y. It is transformed back through the placement inverse in `f64` and
//! bounded by [`mesh_edit::MAX_MESH_COORDINATE`] in both world Y and the
//! resulting asset-local coordinate. The working copies are packed through the
//! same private-asset writer used by mesh edits, decoded again and checked
//! against the requested world points within the documented world tolerance.
//! The returned [`TerrainHeightPlan`] therefore contains only heights that
//! survive encoding; the caller decides whether and how to commit them.
//!
//! # Normals and bounds
//!
//! Height application goes through the shared mesh-editor batch, so vertex
//! normals are recomputed from the edited triangles with CRP's clockwise
//! winding and area weighting, and each packed primitive's bounding sphere is
//! recomputed with the writer's min/max centre and farthest-position radius.
//! The writer aggregates each source position over the whole mesh and copies
//! that normal into every packed primitive, so encoding verification regroups
//! the decoded triangles by the writer's source identities before recomputing
//! normals. Coordinate-keyed grouping would merge seam copies, and per-primitive
//! grouping would drop the other material chunks' contribution to a shared
//! vertex. Verification checks every encoded normal against that whole-mesh
//! winding convention and every encoded sphere against its packed positions. A
//! height therefore cannot be planned with stale normals or bounds, and the
//! viewport-facing buffers stay consistent with the geometry that is eventually
//! committed.

use crate::{
    crp_export::{self, NewPart, imported_asset_tags},
    mesh_edit::{
        self, DecodedMesh, EditedPlacement, MAX_MESH_COORDINATE, MAX_MESH_OPERATIONS, MeshError,
        MeshOperation, MeshVertex, MeshVertexMove, PrivateMeshAsset,
    },
    objects::{MeshKey, Object},
    stream_binding::SourceBindings,
};
use anyhow::Result;
use glam::{DMat4, DVec3, Vec3};
use nfs_formats::crp::{ArticleGeometry, Crp, Primitive};
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// Largest number of explicitly selected tiles accepted by one inspection.
/// Vertex pages are bounded separately by the `edit_terrain` tool.
pub const MAX_TERRAIN_TILES: usize = 256;

/// Largest number of absolute height assignments accepted by one plan.
///
/// One seam assignment can expand into every copy joined by validated edges,
/// so the expanded per-mesh move budget is checked separately.
pub const MAX_TERRAIN_HEIGHTS: usize = 1_024;

/// Absolute part of the documented world-point matching tolerance, in metres.
pub const TERRAIN_WORLD_TOLERANCE_M: f32 = 1e-3;

/// Relative part of the documented world-point matching tolerance.
///
/// Two components `a` and `b` match when `|a - b|` is at most
/// `TERRAIN_WORLD_TOLERANCE_M + TERRAIN_WORLD_RELATIVE_TOLERANCE * max(|a|, |b|)`.
/// The same formula scales the round-trip check by the exposed world-coordinate
/// magnitude, which keeps it above the `f32` spacing at every distance.
pub const TERRAIN_WORLD_RELATIVE_TOLERANCE: f32 = 1e-6;

/// Axis and scale tolerance for a supported placement transform.
const TRANSFORM_AXIS_TOLERANCE: f64 = 1e-4;

/// Structured terrain request, eligibility or adjacency failure.
///
/// `code`, `message` and the optional target fields serialize directly so an
/// MCP handler can return the rejected object, mesh or edge without parsing
/// the message.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertex_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found: Option<u64>,
}

impl TerrainError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            object_id: None,
            mesh_id: None,
            edge_id: None,
            vertex_id: None,
            reason: None,
            limit: None,
            max: None,
            found: None,
        }
    }

    fn invalid_object(object_id: usize) -> Self {
        Self {
            object_id: Some(object_id),
            ..Self::new(
                "invalid_object",
                format!("Object {object_id} does not exist or has no terrain mesh"),
            )
        }
    }

    fn duplicate_target(object_id: usize) -> Self {
        Self {
            object_id: Some(object_id),
            reason: Some("object_id"),
            ..Self::new(
                "duplicate_target",
                format!(
                    "Object {object_id} is selected more than once; select each terrain tile once"
                ),
            )
        }
    }

    fn limit_exceeded(limit: &'static str, max: usize, found: usize) -> Self {
        Self {
            limit: Some(limit),
            max: Some(max as u64),
            found: Some(found as u64),
            ..Self::new(
                "limit_exceeded",
                format!("{limit} count {found} exceeds the {max} limit for this terrain request"),
            )
        }
    }
}

impl fmt::Display for TerrainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TerrainError {}

/// Validation state of one boundary edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundaryStatus {
    /// No selected boundary edge shares both endpoints within tolerance.
    Open,
    /// Exactly one eligible boundary edge on another selected tile matches.
    Seam,
    /// Exactly one matching boundary belongs to a read-only tile.
    Protected,
    /// More than one boundary edge matches, or the edge matches its own tile.
    Ambiguous,
}

/// Revision-scoped address of one boundary edge inside a selected tile.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TerrainEdgeRef {
    pub object_id: usize,
    pub mesh_id: usize,
    pub edge_id: usize,
}

/// One decoded position in local and world metres.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct TerrainVertex {
    pub vertex_id: usize,
    /// Asset-local metres, matching the mesh decoder's addresses.
    pub local: [f32; 3],
    /// World metres after the placement transform.
    pub world: [f32; 3],
    /// Whether exactly one decoded triangle edge uses this position.
    pub boundary: bool,
    /// Whether this position is not protected or ambiguous.
    ///
    /// A boundary position additionally needs a complete validated seam set;
    /// an open outer boundary is rejected as an incomplete neighbor. Interior
    /// positions do not require adjacency.
    pub editable: bool,
    /// Why the position is protected, when it is not editable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protection: Option<&'static str>,
}

/// One decoded triangle-list boundary edge in world metres.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainBoundary {
    /// Dense, source-order edge index inside this mesh.
    pub edge_id: usize,
    /// The two position IDs, ascending.
    pub vertex_ids: [usize; 2],
    /// World endpoints parallel to `vertex_ids`.
    pub world: [[f32; 3]; 2],
    pub status: BoundaryStatus,
    /// Every matching boundary found on another selected tile.
    pub neighbors: Vec<TerrainEdgeRef>,
}

/// One decoded mesh of a selected tile.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainMesh {
    pub mesh_id: usize,
    pub article_index: usize,
    pub vertices: Vec<TerrainVertex>,
    pub boundaries: Vec<TerrainBoundary>,
}

/// One explicitly selected tile with its read-only eligibility result.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainTile {
    pub object_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_tag: Option<u32>,
    /// Whether every exposed position may be moved by a later height edit.
    pub editable: bool,
    /// Structured failure code when `editable` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    /// Stable reason token when `editable` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub meshes: Vec<TerrainMesh>,
    #[serde(skip)]
    frame: Option<PlacementFrame>,
}

impl TerrainTile {
    /// Returns this tile only when it is positively eligible for a later
    /// height edit. Read-only layouts produce a structured error with the
    /// reason recorded during inspection.
    pub fn require_editable(&self) -> Result<&Self> {
        if self.editable {
            return Ok(self);
        }
        Err(TerrainError {
            code: self.code.unwrap_or("unsupported_target"),
            message: self
                .message
                .clone()
                .unwrap_or_else(|| format!("Object {} is read-only terrain", self.object_id)),
            object_id: Some(self.object_id),
            mesh_id: None,
            edge_id: None,
            vertex_id: None,
            reason: self.reason,
            limit: None,
            max: None,
            found: None,
        }
        .into())
    }

    /// Projects one local point with the placement transform. Returns `None`
    /// when the tile has no supported placement transform.
    pub fn local_to_world(&self, local: [f32; 3]) -> Option<[f32; 3]> {
        self.frame
            .map(|frame| frame.world(Vec3::from_array(local)).to_array())
    }

    /// Projects one world point with the placement inverse. Returns `None`
    /// when the tile has no supported placement transform.
    pub fn world_to_local(&self, world: [f32; 3]) -> Option<[f32; 3]> {
        self.frame
            .map(|frame| frame.local(Vec3::from_array(world)).to_array())
    }
}

/// One validated boundary join between two selected tiles.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainSeam {
    /// The two matching boundary addresses, in stable address order.
    pub edges: [TerrainEdgeRef; 2],
    /// World endpoints of the first edge, parallel to its `vertex_ids`.
    pub world: [[f32; 3]; 2],
    pub length: f32,
}

/// Revision-scoped address of one exposed terrain vertex.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct TerrainVertexRef {
    pub object_id: usize,
    pub mesh_id: usize,
    pub vertex_id: usize,
}

/// One absolute world height assigned to one exposed vertex.
///
/// A boundary vertex joins its validated seam set, so this one value moves
/// every copy of the position across the joined tiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TerrainHeightAssignment {
    pub vertex: TerrainVertexRef,
    pub world_y: f32,
}

/// One bounded height batch against an explicit terrain selection.
///
/// `object_ids` may include read-only tiles so their matching boundaries are
/// classified as protected by the inspection. A target on such a tile is
/// rejected when the batch is validated.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainHeightRequest {
    pub object_ids: Vec<usize>,
    pub heights: Vec<TerrainHeightAssignment>,
}

/// One seam set or interior position that received a single world height.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainAppliedHeight {
    pub world_y: f32,
    /// Every addressed copy of the position, in stable address order.
    pub vertices: Vec<TerrainVertexRef>,
}

/// One placement's validated working copy for a height batch.
#[derive(Debug)]
pub struct TerrainMeshEdit {
    pub object_id: usize,
    pub edited: EditedPlacement,
}

/// Validated and encoded height batch without any document mutation.
///
/// `changed` is false when every requested height already matches the current
/// geometry. Such a plan carries no working copies.
#[derive(Debug)]
pub struct TerrainHeightPlan {
    pub changed: bool,
    pub moved_vertices: usize,
    pub applied: Vec<TerrainAppliedHeight>,
    pub meshes: Vec<TerrainMeshEdit>,
}

/// Result of one undoable terrain height edit at the document layer.
#[derive(Debug, Serialize)]
pub struct TerrainEditResult {
    pub revision: u64,
    pub changed: bool,
    pub moved_vertices: usize,
    /// Every affected object, in stable object order.
    pub object_ids: Vec<usize>,
    /// The applied heights, including the seam-set copies each one moved.
    pub applied: Vec<TerrainAppliedHeight>,
    pub assets: Vec<mesh_edit::MeshAssetSummary>,
}

/// Shared document mutation used by the terrain tool and batch tooling.
///
/// The implementation validates and encodes the whole batch before it commits,
/// and records exactly one undoable revision for every changed request.
pub trait TerrainEditDocument {
    fn edit_terrain(&mut self, request: &TerrainHeightRequest) -> Result<TerrainEditResult>;
}

/// Read-only result of selecting terrain tiles.
#[derive(Clone, Debug, Serialize)]
pub struct TerrainInspection {
    pub coordinate_space: &'static str,
    pub tolerance_m: f32,
    pub relative_tolerance: f32,
    pub tiles: Vec<TerrainTile>,
    pub seams: Vec<TerrainSeam>,
}

impl TerrainInspection {
    /// Finds the inspected tile for an object ID.
    pub fn tile(&self, object_id: usize) -> Option<&TerrainTile> {
        self.tiles.iter().find(|tile| tile.object_id == object_id)
    }

    /// Rejects any ambiguous adjacency. Protected boundaries are not errors:
    /// they are exposed with a reason and must simply stay fixed. Ambiguous
    /// joins cannot be assigned one height safely, so a caller planning a
    /// height change asks for this check before it builds a seam set.
    pub fn require_unambiguous(&self) -> Result<()> {
        for tile in &self.tiles {
            for mesh in &tile.meshes {
                for boundary in &mesh.boundaries {
                    if boundary.status != BoundaryStatus::Ambiguous {
                        continue;
                    }
                    return Err(TerrainError {
                        code: "ambiguous_adjacency",
                        message: format!(
                            "Object {} mesh {} boundary edge {} matches {} other boundaries; select distinct adjacent tiles or exclude the ambiguous edge",
                            tile.object_id,
                            mesh.mesh_id,
                            boundary.edge_id,
                            boundary.neighbors.len()
                        ),
                        object_id: Some(tile.object_id),
                        mesh_id: Some(mesh.mesh_id),
                        edge_id: Some(boundary.edge_id),
                        vertex_id: None,
                        reason: Some("ambiguous_adjacency"),
                        limit: None,
                        max: None,
                        found: None,
                    }
                    .into());
                }
            }
        }
        Ok(())
    }
}

/// Validates and applies one bounded batch of absolute world heights.
///
/// The explicit selection is inspected again against the supplied geometry, so
/// every address is revision-scoped to the same snapshot that a caller read.
/// Seam sets are built only from validated one-to-one seam edges. A boundary
/// vertex without a complete seam set is rejected as an incomplete neighbor,
/// and a read-only or protected target is rejected with the inspection's
/// structured reason. Nothing is cloned or mutated until every target, height,
/// transform and conflict has passed; encoding and world-space verification
/// run before the plan is returned.
pub fn plan_terrain_heights(
    crp: &Crp,
    data: &[u8],
    objects: &[Object],
    request: &TerrainHeightRequest,
) -> Result<TerrainHeightPlan> {
    if request.heights.is_empty() {
        return Err(TerrainError::new(
            "invalid_request",
            "Assign at least one absolute world height",
        )
        .into());
    }
    if request.heights.len() > MAX_TERRAIN_HEIGHTS {
        return Err(TerrainError::limit_exceeded(
            "heights",
            MAX_TERRAIN_HEIGHTS,
            request.heights.len(),
        )
        .into());
    }
    for assignment in &request.heights {
        validate_world_height(&assignment.vertex, assignment.world_y)?;
    }

    let inspection = inspect_terrain(crp, data, objects, &request.object_ids)?;
    inspection.require_unambiguous()?;
    let seam_sets = SeamSets::build(&inspection)?;

    let mut groups = BTreeMap::<HeightGroup, ResolvedHeight>::new();
    for assignment in &request.heights {
        let tile = inspection
            .tile(assignment.vertex.object_id)
            .ok_or_else(|| unselected_target(&assignment.vertex))?;
        tile.require_editable()?;
        let vertex = find_vertex(tile, &assignment.vertex)?;
        if !vertex.editable {
            return Err(protected_vertex(tile, &assignment.vertex, vertex.protection).into());
        }
        let (key, vertices) = if vertex.boundary {
            let set = seam_sets
                .set_of(&assignment.vertex)
                .ok_or_else(|| incomplete_neighbor(&assignment.vertex))?;
            (HeightGroup::Seam(set), seam_sets.members(set).to_vec())
        } else {
            (
                HeightGroup::Vertex(assignment.vertex),
                vec![assignment.vertex],
            )
        };
        if let Some(existing) = groups.get(&key) {
            if existing.world_y != assignment.world_y {
                return Err(conflicting_height(
                    &assignment.vertex,
                    assignment.world_y,
                    existing.world_y,
                    matches!(key, HeightGroup::Seam(_)),
                )
                .into());
            }
        } else {
            groups.insert(
                key,
                ResolvedHeight {
                    world_y: assignment.world_y,
                    vertices,
                },
            );
        }
    }

    let mut moves = BTreeMap::<(usize, usize), BTreeMap<usize, Vec3>>::new();
    let mut expected = BTreeMap::<(usize, usize), Vec<[f32; 3]>>::new();
    for resolved in groups.values() {
        for target in &resolved.vertices {
            let tile = inspection
                .tile(target.object_id)
                .ok_or_else(|| unselected_target(target))?;
            tile.require_editable()?;
            let vertex = find_vertex(tile, target)?;
            let local = local_for_world_height(tile, target, vertex, resolved.world_y)?;
            moves
                .entry((target.object_id, target.mesh_id))
                .or_default()
                .insert(target.vertex_id, local);
            expected
                .entry((target.object_id, target.mesh_id))
                .or_default()
                .push([vertex.world[0], resolved.world_y, vertex.world[2]]);
        }
    }

    let mut placements = BTreeMap::new();
    let object_ids: BTreeSet<usize> = moves.keys().map(|(object_id, _)| *object_id).collect();
    for object_id in object_ids {
        let object = objects
            .iter()
            .find(|object| object.id == object_id && !object.deleted)
            .ok_or_else(|| TerrainError::invalid_object(object_id))?;
        let placement = mesh_edit::decode_placement(crp, data, object)
            .map_err(|error| mesh_edit_error(&error, object_id, 0))?;
        placements.insert(object_id, placement);
    }
    for ((object_id, mesh_id), positions) in &moves {
        let placement = placements
            .get(object_id)
            .ok_or_else(|| TerrainError::invalid_object(*object_id))?;
        for vertex_id in positions.keys() {
            let target = TerrainVertexRef {
                object_id: *object_id,
                mesh_id: *mesh_id,
                vertex_id: *vertex_id,
            };
            let mesh = placement
                .meshes
                .iter()
                .find(|mesh| mesh.mesh_id == *mesh_id)
                .ok_or_else(|| {
                    invalid_reference(
                        &target,
                        "mesh_id",
                        format!("Object {object_id} has no editable terrain mesh {mesh_id}"),
                    )
                })?;
            let vertex = mesh
                .vertices
                .iter()
                .find(|vertex| vertex.vertex_id == *vertex_id)
                .ok_or_else(|| {
                    invalid_reference(
                        &target,
                        "vertex_id",
                        format!("Mesh {mesh_id} of object {object_id} has no position {vertex_id}"),
                    )
                })?;
            if !mesh
                .polygons
                .iter()
                .any(|polygon| polygon.vertex_ids.contains(&vertex.vertex_id))
            {
                return Err(invalid_reference(
                    &target,
                    "unreferenced_vertex",
                    format!(
                        "Position {vertex_id} of mesh {mesh_id} is not used by a triangle, so an encoded height would be dropped"
                    ),
                )
                .into());
            }
        }
    }

    let mut meshes = Vec::new();
    for ((object_id, mesh_id), positions) in moves {
        if positions.len() > MAX_MESH_OPERATIONS {
            return Err(TerrainError {
                object_id: Some(object_id),
                mesh_id: Some(mesh_id),
                ..TerrainError::limit_exceeded("moves", MAX_MESH_OPERATIONS, positions.len())
            }
            .into());
        }
        let placement = placements
            .get(&object_id)
            .ok_or_else(|| TerrainError::invalid_object(object_id))?;
        let operations: Vec<MeshOperation> = positions
            .iter()
            .map(|(&vertex_id, position)| {
                MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id,
                    position: position.to_array(),
                })
            })
            .collect();
        let edited = placement
            .apply(mesh_id, &operations)
            .map_err(|error| mesh_edit_error(&error, object_id, mesh_id))?;
        if !edited.changed {
            continue;
        }
        let tile = inspection
            .tile(object_id)
            .ok_or_else(|| TerrainError::invalid_object(object_id))?;
        let expected_points = expected
            .get(&(object_id, mesh_id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        verify_encoded_heights(&edited, tile, expected_points, crp, data)?;
        meshes.push(TerrainMeshEdit { object_id, edited });
    }

    let moved_vertices = meshes.iter().map(|mesh| mesh.edited.moved_vertices).sum();
    Ok(TerrainHeightPlan {
        changed: !meshes.is_empty(),
        moved_vertices,
        applied: groups
            .values()
            .map(|group| TerrainAppliedHeight {
                world_y: group.world_y,
                vertices: group.vertices.clone(),
            })
            .collect(),
        meshes,
    })
}

/// One validated group that must receive one absolute world height.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum HeightGroup {
    Seam(usize),
    Vertex(TerrainVertexRef),
}

struct ResolvedHeight {
    world_y: f32,
    vertices: Vec<TerrainVertexRef>,
}

/// Coincident boundary vertices joined by validated one-to-one seam edges.
#[derive(Debug)]
struct SeamSets {
    set_of: BTreeMap<TerrainVertexRef, usize>,
    members: Vec<Vec<TerrainVertexRef>>,
}

impl SeamSets {
    fn build(inspection: &TerrainInspection) -> Result<Self> {
        let mut adjacency = BTreeMap::<TerrainVertexRef, BTreeSet<TerrainVertexRef>>::new();
        for seam in &inspection.seams {
            let left_ref = seam.edges[0];
            let right_ref = seam.edges[1];
            let left = boundary_for(inspection, &left_ref)
                .ok_or_else(|| seam_edge_error(&left_ref, "missing_seam_edge"))?;
            let right = boundary_for(inspection, &right_ref)
                .ok_or_else(|| seam_edge_error(&right_ref, "missing_seam_edge"))?;
            if left.status != BoundaryStatus::Seam
                || right.status != BoundaryStatus::Seam
                || left.neighbors.len() != 1
                || left.neighbors[0] != right_ref
                || right.neighbors.len() != 1
                || right.neighbors[0] != left_ref
            {
                return Err(seam_edge_error(&left_ref, "seam_mismatch").into());
            }
            let pairs = paired_seam_endpoints(left, right)
                .ok_or_else(|| seam_edge_error(&left_ref, "seam_mismatch"))?;
            for (left_vertex, right_vertex) in pairs {
                let left = TerrainVertexRef {
                    object_id: left_ref.object_id,
                    mesh_id: left_ref.mesh_id,
                    vertex_id: left_vertex,
                };
                let right = TerrainVertexRef {
                    object_id: right_ref.object_id,
                    mesh_id: right_ref.mesh_id,
                    vertex_id: right_vertex,
                };
                if left.object_id == right.object_id && left.mesh_id == right.mesh_id {
                    return Err(seam_edge_error(&left_ref, "seam_mismatch").into());
                }
                adjacency.entry(left).or_default().insert(right);
                adjacency.entry(right).or_default().insert(left);
            }
        }

        let mut set_of = BTreeMap::new();
        let mut members = Vec::new();
        for &start in adjacency.keys() {
            if set_of.contains_key(&start) {
                continue;
            }
            let set = members.len();
            let mut component = Vec::new();
            let mut pending = vec![start];
            set_of.insert(start, set);
            while let Some(current) = pending.pop() {
                component.push(current);
                for &next in adjacency.get(&current).into_iter().flatten() {
                    if set_of.insert(next, set).is_none() {
                        pending.push(next);
                    }
                }
            }
            component.sort();
            let objects: BTreeSet<usize> =
                component.iter().map(|vertex| vertex.object_id).collect();
            if component.len() < 2 || objects.len() < 2 {
                let vertex = component.first().copied().unwrap_or(TerrainVertexRef {
                    object_id: 0,
                    mesh_id: 0,
                    vertex_id: 0,
                });
                return Err(TerrainError {
                    code: "incomplete_neighbor",
                    message: "A validated seam edge did not join two distinct terrain tiles"
                        .to_owned(),
                    object_id: Some(vertex.object_id),
                    mesh_id: Some(vertex.mesh_id),
                    edge_id: None,
                    vertex_id: Some(vertex.vertex_id),
                    reason: Some("seam_mismatch"),
                    limit: None,
                    max: None,
                    found: None,
                }
                .into());
            }
            members.push(component);
        }
        Ok(Self { set_of, members })
    }

    fn set_of(&self, vertex: &TerrainVertexRef) -> Option<usize> {
        self.set_of.get(vertex).copied()
    }

    fn members(&self, set: usize) -> &[TerrainVertexRef] {
        &self.members[set]
    }
}

fn boundary_for<'a>(
    inspection: &'a TerrainInspection,
    edge: &TerrainEdgeRef,
) -> Option<&'a TerrainBoundary> {
    inspection
        .tile(edge.object_id)?
        .meshes
        .iter()
        .find(|mesh| mesh.mesh_id == edge.mesh_id)?
        .boundaries
        .iter()
        .find(|boundary| boundary.edge_id == edge.edge_id)
}

/// Pairs the endpoints of two validated boundary edges, respecting a reversed
/// winding on either copy.
fn paired_seam_endpoints(
    left: &TerrainBoundary,
    right: &TerrainBoundary,
) -> Option<[(usize, usize); 2]> {
    let direct = world_points_match(left.world[0], right.world[0])
        && world_points_match(left.world[1], right.world[1]);
    if direct {
        return Some([
            (left.vertex_ids[0], right.vertex_ids[0]),
            (left.vertex_ids[1], right.vertex_ids[1]),
        ]);
    }
    let swapped = world_points_match(left.world[0], right.world[1])
        && world_points_match(left.world[1], right.world[0]);
    swapped.then_some([
        (left.vertex_ids[0], right.vertex_ids[1]),
        (left.vertex_ids[1], right.vertex_ids[0]),
    ])
}

fn seam_edge_error(edge: &TerrainEdgeRef, reason: &'static str) -> TerrainError {
    TerrainError {
        code: "incomplete_neighbor",
        message: format!(
            "Boundary edge {} of mesh {} in object {} is not a complete one-to-one validation seam",
            edge.edge_id, edge.mesh_id, edge.object_id
        ),
        object_id: Some(edge.object_id),
        mesh_id: Some(edge.mesh_id),
        edge_id: Some(edge.edge_id),
        vertex_id: None,
        reason: Some(reason),
        limit: None,
        max: None,
        found: None,
    }
}

fn find_vertex<'a>(tile: &'a TerrainTile, target: &TerrainVertexRef) -> Result<&'a TerrainVertex> {
    let mesh = tile
        .meshes
        .iter()
        .find(|mesh| mesh.mesh_id == target.mesh_id)
        .ok_or_else(|| {
            invalid_reference(
                target,
                "mesh_id",
                format!(
                    "Object {} has no terrain mesh {}; inspect the selection again",
                    target.object_id, target.mesh_id
                ),
            )
        })?;
    mesh.vertices
        .iter()
        .find(|vertex| vertex.vertex_id == target.vertex_id)
        .ok_or_else(|| {
            invalid_reference(
                target,
                "vertex_id",
                format!(
                    "Mesh {} of object {} has no position {}; inspect the selection again",
                    target.mesh_id, target.object_id, target.vertex_id
                ),
            )
        })
        .map_err(Into::into)
}

fn local_for_world_height(
    tile: &TerrainTile,
    target: &TerrainVertexRef,
    vertex: &TerrainVertex,
    world_y: f32,
) -> Result<Vec3> {
    let frame = tile.frame.as_ref().ok_or_else(|| {
        invalid_reference(
            target,
            "placement",
            format!(
                "Object {} has no supported placement frame",
                target.object_id
            ),
        )
    })?;
    // Re-projecting an unchanged world Y through the exposed f32 XZ can move a
    // far coordinate by more than the encoder's local spacing. Keeping the
    // source local position makes an unchanged request a true no-op.
    if world_y == vertex.world[1] {
        return Ok(Vec3::from_array(vertex.local));
    }
    let point = frame.to_local.transform_point3(DVec3::new(
        f64::from(vertex.world[0]),
        f64::from(world_y),
        f64::from(vertex.world[2]),
    ));
    let local = Vec3::new(point.x as f32, point.y as f32, point.z as f32);
    if !point.is_finite() || !local.is_finite() {
        return Err(invalid_height(
            target,
            "non_finite",
            format!(
                "Vertex {} of mesh {} in object {} has no finite local height",
                target.vertex_id, target.mesh_id, target.object_id
            ),
        )
        .into());
    }
    if local.abs().max_element() > MAX_MESH_COORDINATE {
        return Err(invalid_height(
            target,
            "local_out_of_bounds",
            format!(
                "World height {world_y} puts vertex {} of mesh {} in object {} outside the ±{MAX_MESH_COORDINATE} metre asset-local coordinate bound",
                target.vertex_id, target.mesh_id, target.object_id
            ),
        )
        .into());
    }
    Ok(local)
}

fn validate_world_height(target: &TerrainVertexRef, world_y: f32) -> Result<()> {
    if !world_y.is_finite() {
        return Err(invalid_height(
            target,
            "non_finite",
            format!(
                "Vertex {} of mesh {} in object {} was assigned a non-finite world height",
                target.vertex_id, target.mesh_id, target.object_id
            ),
        )
        .into());
    }
    if world_y.abs() > MAX_MESH_COORDINATE {
        return Err(invalid_height(
            target,
            "out_of_bounds",
            format!(
                "World height {world_y} for vertex {} of mesh {} in object {} is outside the ±{MAX_MESH_COORDINATE} metre terrain envelope",
                target.vertex_id, target.mesh_id, target.object_id
            ),
        )
        .into());
    }
    Ok(())
}

fn invalid_height(
    target: &TerrainVertexRef,
    reason: &'static str,
    message: String,
) -> TerrainError {
    TerrainError {
        code: "invalid_height",
        message,
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some(reason),
        limit: None,
        max: None,
        found: None,
    }
}

fn invalid_reference(
    target: &TerrainVertexRef,
    reason: &'static str,
    message: String,
) -> TerrainError {
    TerrainError {
        code: "invalid_reference",
        message,
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some(reason),
        limit: None,
        max: None,
        found: None,
    }
}

fn unselected_target(target: &TerrainVertexRef) -> TerrainError {
    TerrainError {
        code: "unselected_target",
        message: format!(
            "Object {} is not part of this terrain selection; select it before assigning a height to mesh {} vertex {}",
            target.object_id, target.mesh_id, target.vertex_id
        ),
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some("object_id"),
        limit: None,
        max: None,
        found: None,
    }
}

fn incomplete_neighbor(target: &TerrainVertexRef) -> TerrainError {
    TerrainError {
        code: "incomplete_neighbor",
        message: format!(
            "Vertex {} of mesh {} in object {} lies on a boundary without a complete validated seam set; include every adjacent editable tile or choose an interior position",
            target.vertex_id, target.mesh_id, target.object_id
        ),
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some("incomplete_neighbor"),
        limit: None,
        max: None,
        found: None,
    }
}

fn protected_vertex(
    tile: &TerrainTile,
    target: &TerrainVertexRef,
    protection: Option<&'static str>,
) -> TerrainError {
    let reason = protection.or(tile.reason).unwrap_or("protected_target");
    TerrainError {
        code: "protected_target",
        message: format!(
            "Vertex {} of mesh {} in object {} is protected by {reason} and cannot be moved",
            target.vertex_id, target.mesh_id, target.object_id
        ),
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some(reason),
        limit: None,
        max: None,
        found: None,
    }
}

fn conflicting_height(
    target: &TerrainVertexRef,
    requested: f32,
    assigned: f32,
    seam_set: bool,
) -> TerrainError {
    let scope = if seam_set {
        "its validated seam set"
    } else {
        "this vertex"
    };
    TerrainError {
        code: "conflicting_height",
        message: format!(
            "Vertex {} of mesh {} in object {} requests world Y {requested}, but {scope} is already assigned {assigned}; one height applies per seam set",
            target.vertex_id, target.mesh_id, target.object_id
        ),
        object_id: Some(target.object_id),
        mesh_id: Some(target.mesh_id),
        edge_id: None,
        vertex_id: Some(target.vertex_id),
        reason: Some("conflicting_height"),
        limit: None,
        max: None,
        found: None,
    }
}

fn mesh_edit_error(error: &anyhow::Error, object_id: usize, mesh_id: usize) -> TerrainError {
    let mesh = error.downcast_ref::<MeshError>();
    TerrainError {
        code: mesh.map_or("invalid_edit", |mesh| mesh.code),
        message: mesh.map_or_else(|| format!("{error:#}"), |mesh| mesh.message.clone()),
        object_id: mesh.and_then(|mesh| mesh.object_id).or(Some(object_id)),
        mesh_id: mesh.and_then(|mesh| mesh.mesh_id).or(Some(mesh_id)),
        edge_id: None,
        vertex_id: mesh.and_then(|mesh| mesh.vertex_id),
        reason: mesh.and_then(|mesh| mesh.reason),
        limit: mesh.and_then(|mesh| mesh.limit),
        max: mesh.and_then(|mesh| mesh.max),
        found: mesh.and_then(|mesh| mesh.found),
    }
}

fn verification_error(
    edited: &EditedPlacement,
    code: &'static str,
    message: String,
) -> TerrainError {
    TerrainError {
        code,
        message,
        object_id: Some(edited.object_id),
        mesh_id: Some(edited.mesh.mesh_id),
        edge_id: None,
        vertex_id: None,
        reason: Some(code),
        limit: None,
        max: None,
        found: None,
    }
}

/// Packs one edited placement into a private article, decodes it again and
/// verifies that every requested world point survives encoding together with
/// the recomputed normals and bounds.
fn verify_encoded_heights(
    edited: &EditedPlacement,
    tile: &TerrainTile,
    expected: &[[f32; 3]],
    crp: &Crp,
    data: &[u8],
) -> Result<()> {
    let asset =
        PrivateMeshAsset::from_edit(edited, edited.asset_tag, crp, data).map_err(|error| {
            verification_error(
                edited,
                "encode_failed",
                format!("Encoded terrain edit could not be assembled: {error:#}"),
            )
        })?;
    let (geometry, mut points) = encoded_geometry(&asset, tile, crp, data).map_err(|error| {
        verification_error(
            edited,
            "encode_failed",
            format!("Encoded terrain edit could not be decoded: {error:#}"),
        )
    })?;
    points.sort_by(world_point_order);
    let max_coordinate = points
        .iter()
        .chain(expected.iter())
        .flat_map(|point| point.iter())
        .fold(0.0f32, |max, value| max.max(value.abs()));
    let window = TERRAIN_WORLD_TOLERANCE_M
        + TERRAIN_WORLD_RELATIVE_TOLERANCE * max_coordinate
        + f32::EPSILON;
    for expected_point in expected {
        let start = points.partition_point(|point| point[0] < expected_point[0] - window);
        let mut found = false;
        for point in &points[start..] {
            if point[0] - expected_point[0] > window {
                break;
            }
            if world_points_match(*expected_point, *point) {
                found = true;
                break;
            }
        }
        if !found {
            return Err(verification_error(
                edited,
                "verification_failed",
                format!(
                    "Encoded terrain edit for object {} mesh {} does not reproduce world point [{}, {}, {}] within {window} m",
                    edited.object_id,
                    edited.mesh.mesh_id,
                    expected_point[0],
                    expected_point[1],
                    expected_point[2]
                ),
            )
            .into());
        }
    }
    verify_encoded_normals_and_bounds(edited, &geometry)?;
    Ok(())
}

/// Checks the encoded primitives against the normal and bound conventions the
/// mesh writer and viewport use.
///
/// The writer emits one whole-mesh area-weighted normal per source position and
/// copies that value into every packed primitive that references the position.
/// An encoded article only keeps packed local indices, so the triangles are
/// regrouped by the writer's source identities before the normals are
/// recomputed. Grouping by coordinate would merge UV-seam or crease copies, and
/// recomputing inside one primitive would split a material chunk's contribution
/// to a shared vertex.
fn verify_encoded_normals_and_bounds(
    edited: &EditedPlacement,
    geometry: &ArticleGeometry,
) -> Result<()> {
    let source_positions = mesh_edit::packed_source_positions(edited).map_err(|error| {
        verification_error(
            edited,
            "verification_failed",
            format!(
                "Encoded terrain edit for object {} mesh {} cannot be mapped back to its source vertices: {error:#}",
                edited.object_id, edited.mesh.mesh_id
            ),
        )
    })?;
    if source_positions.len() != geometry.primitives.len() {
        return Err(verification_error(
            edited,
            "verification_failed",
            format!(
                "Encoded terrain edit for object {} mesh {} has {} primitives for {} packed primitive identities",
                edited.object_id,
                edited.mesh.mesh_id,
                geometry.primitives.len(),
                source_positions.len()
            ),
        )
        .into());
    }
    let mut sums = BTreeMap::<usize, Vec3>::new();
    for (primitive_index, primitive) in geometry.primitives.iter().enumerate() {
        let identities = &source_positions[primitive_index];
        if identities.len() != primitive.positions.len() {
            return Err(verification_error(
                edited,
                "verification_failed",
                format!(
                    "Encoded terrain edit for object {} mesh {} primitive {primitive_index} has {} positions for {} packed vertex identities",
                    edited.object_id,
                    edited.mesh.mesh_id,
                    primitive.positions.len(),
                    identities.len()
                ),
            )
            .into());
        }
        if primitive.positions.is_empty() {
            continue;
        }
        for triangle in primitive_corners(edited, primitive_index, primitive)?
            .as_chunks::<3>()
            .0
        {
            let [a, b, c] = [triangle[0], triangle[1], triangle[2]]
                .map(|index| Vec3::from_array(primitive.positions[index]));
            let normal = (c - a).cross(b - a);
            if !normal.is_finite() || normal.length_squared() == 0.0 {
                continue;
            }
            for &index in triangle {
                *sums.entry(identities[index]).or_insert(Vec3::ZERO) += normal;
            }
        }
    }
    let expected: BTreeMap<usize, Vec3> = sums
        .into_iter()
        .filter_map(|(vertex_id, sum)| {
            let length = sum.length();
            (length.is_finite() && length > 0.0).then(|| (vertex_id, sum / length))
        })
        .collect();
    for (primitive_index, primitive) in geometry.primitives.iter().enumerate() {
        let expected_sphere = expected_primitive_sphere(&primitive.positions);
        for (axis, (actual, expected)) in primitive.sphere.iter().zip(expected_sphere).enumerate() {
            if !close_enough(*actual, expected) {
                return Err(verification_error(
                    edited,
                    "verification_failed",
                    format!(
                        "Encoded terrain edit for object {} mesh {} primitive {primitive_index} has sphere axis {axis} = {actual}, but the packed positions need {expected}",
                        edited.object_id, edited.mesh.mesh_id
                    ),
                )
                .into());
            }
        }
        verify_primitive_normals(
            edited,
            primitive_index,
            primitive,
            &source_positions[primitive_index],
            &expected,
        )?;
    }
    Ok(())
}

/// The encoded corner stream of one primitive, expanded into position indices.
fn primitive_corners(
    edited: &EditedPlacement,
    primitive_index: usize,
    primitive: &Primitive,
) -> Result<Vec<usize>> {
    let corners: Vec<usize> = if primitive.vertex_indices.is_empty() {
        (0..primitive.positions.len()).collect()
    } else {
        primitive
            .vertex_indices
            .iter()
            .map(|&index| usize::from(index))
            .collect()
    };
    if corners.len() < 3
        || !corners.len().is_multiple_of(3)
        || corners
            .iter()
            .any(|&index| index >= primitive.positions.len())
    {
        return Err(verification_error(
            edited,
            "verification_failed",
            format!(
                "Encoded terrain edit for object {} mesh {} primitive {primitive_index} has an invalid corner stream",
                edited.object_id, edited.mesh.mesh_id
            ),
        )
        .into());
    }
    Ok(corners)
}

/// Verifies that an encoded primitive carries the writer's whole-mesh,
/// area-weighted unit normals for CRP's clockwise winding.
fn verify_primitive_normals(
    edited: &EditedPlacement,
    primitive_index: usize,
    primitive: &Primitive,
    identities: &[usize],
    expected: &BTreeMap<usize, Vec3>,
) -> Result<()> {
    if primitive.positions.is_empty() {
        return Ok(());
    }
    if primitive.normals.is_empty() {
        let available = identities
            .iter()
            .all(|vertex_id| edited.normals.contains_key(vertex_id));
        if available {
            return Err(verification_error(
                edited,
                "verification_failed",
                format!(
                    "Encoded terrain edit for object {} mesh {} primitive {primitive_index} lost its recomputed normals",
                    edited.object_id, edited.mesh.mesh_id
                ),
            )
            .into());
        }
        return Ok(());
    }
    if primitive.normals.len() != primitive.positions.len() {
        return Err(verification_error(
            edited,
            "verification_failed",
            format!(
                "Encoded terrain edit for object {} mesh {} primitive {primitive_index} has {} normals for {} positions",
                edited.object_id,
                edited.mesh.mesh_id,
                primitive.normals.len(),
                primitive.positions.len()
            ),
        )
        .into());
    }
    for (index, encoded) in primitive.normals.iter().enumerate() {
        let encoded = Vec3::from_array(*encoded);
        let Some(recomputed) = expected.get(&identities[index]) else {
            return Err(verification_error(
                edited,
                "verification_failed",
                format!(
                    "Encoded terrain edit for object {} mesh {} primitive {primitive_index} stored a normal for cancelling vertex {}",
                    edited.object_id, edited.mesh.mesh_id, identities[index]
                ),
            )
            .into());
        };
        if !encoded.is_finite()
            || (encoded.length() - 1.0).abs() > 1e-4
            || encoded.distance(*recomputed) > 1e-5
        {
            return Err(verification_error(
                edited,
                "verification_failed",
                format!(
                    "Encoded terrain edit for object {} mesh {} primitive {primitive_index} position {index} has normal {encoded}, but the whole-mesh winding needs {recomputed}",
                    edited.object_id, edited.mesh.mesh_id
                ),
            )
            .into());
        }
    }
    Ok(())
}

/// The writer's bounding sphere: min/max centre and farthest packed position.
fn expected_primitive_sphere(positions: &[[f32; 3]]) -> [f32; 4] {
    if positions.is_empty() {
        return [0.0; 4];
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for position in positions {
        let position = Vec3::from_array(*position);
        min = min.min(position);
        max = max.max(position);
    }
    let centre = (min + max) * 0.5;
    [centre.x, centre.y, centre.z, max.distance(centre)]
}

fn close_enough(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() <= 1e-5 * actual.abs().max(expected.abs()).max(1.0)
}

fn encoded_geometry(
    asset: &PrivateMeshAsset,
    tile: &TerrainTile,
    crp: &Crp,
    data: &[u8],
) -> Result<(ArticleGeometry, Vec<[f32; 3]>)> {
    let materials = crp
        .material_entries
        .iter()
        .map(|entry| NewPart::copy(crp, data, entry))
        .collect::<Result<Vec<_>>>()?;
    let bindings = SourceBindings::resolve(crp, data)?;
    let bytes = crp_export::write_circuit(vec![asset.parts(&bindings.table())?], materials)?;
    let encoded = Crp::parse(&bytes)?;
    let articles = encoded.articles(&bytes)?;
    if articles.len() != 1 {
        anyhow::bail!(
            "The encoded terrain asset produced {} articles instead of one",
            articles.len()
        );
    }
    let geometry = encoded.article_geometry(&bytes, &articles[0])?;
    let frame = tile
        .frame
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("The inspected tile has no placement frame"))?;
    let points = geometry
        .primitives
        .iter()
        .flat_map(|primitive| primitive.positions.iter().copied())
        .map(|position| frame.world(Vec3::from_array(position)).to_array())
        .collect();
    Ok((geometry, points))
}

/// Classifies and decodes the explicitly selected tiles without changing any
/// input.
///
/// Request failures (an empty selection, repeated IDs or too many tiles) and
/// missing objects are structured errors. Per-tile layout, native, world and
/// transform failures are returned as read-only [`TerrainTile`] results so an
/// inspection can explain why a selected target is protected. Native or
/// otherwise decodable read-only neighbours participate in boundary matching,
/// which is how their matching edges become protected boundaries.
pub fn inspect_terrain(
    crp: &Crp,
    data: &[u8],
    objects: &[Object],
    object_ids: &[usize],
) -> Result<TerrainInspection> {
    if object_ids.is_empty() {
        return Err(TerrainError::new(
            "invalid_request",
            "Select at least one terrain tile by object ID",
        )
        .into());
    }
    if object_ids.len() > MAX_TERRAIN_TILES {
        return Err(
            TerrainError::limit_exceeded("tiles", MAX_TERRAIN_TILES, object_ids.len()).into(),
        );
    }
    let mut seen = BTreeSet::new();
    for &object_id in object_ids {
        if !seen.insert(object_id) {
            return Err(TerrainError::duplicate_target(object_id).into());
        }
    }

    let imported_tags = imported_asset_tags(crp, data).map_err(|error| {
        TerrainError::new(
            "unreadable_assets",
            format!("Cannot resolve the imported visual article tags: {error:#}"),
        )
    })?;
    let mut builders = Vec::with_capacity(object_ids.len());
    for &object_id in object_ids {
        let object = objects
            .iter()
            .find(|object| object.id == object_id && !object.deleted)
            .ok_or_else(|| TerrainError::invalid_object(object_id))?;
        builders.push(classify_tile(
            builders.len(),
            object,
            &imported_tags,
            crp,
            data,
        ));
    }
    let (tiles, seams) = finalize(builders);
    Ok(TerrainInspection {
        coordinate_space: "world_metres",
        tolerance_m: TERRAIN_WORLD_TOLERANCE_M,
        relative_tolerance: TERRAIN_WORLD_RELATIVE_TOLERANCE,
        tiles,
        seams,
    })
}

/// One decoded tile plus the boundary occurrences used for matching.
struct TileBuilder {
    tile: TerrainTile,
    occurrences: Vec<Occurrence>,
}

/// One boundary edge prepared for world-space matching.
#[derive(Clone, Copy, Debug)]
struct Occurrence {
    tile_index: usize,
    object_id: usize,
    mesh_index: usize,
    mesh_id: usize,
    edge_id: usize,
    /// World endpoints parallel to the boundary's `vertex_ids`.
    world: [[f32; 3]; 2],
    /// The same endpoints in stable lexicographic order for matching.
    canonical: [[f32; 3]; 2],
    editable: bool,
}

/// Matching state for one occurrence.
#[derive(Clone, Debug)]
struct EdgeState {
    status: BoundaryStatus,
    neighbors: Vec<TerrainEdgeRef>,
}

/// A supported placement transform and its inverse.
#[derive(Clone, Copy, Debug)]
struct PlacementFrame {
    to_world: DMat4,
    to_local: DMat4,
}

impl PlacementFrame {
    /// Validates the placement before any world coordinate is exposed.
    fn new(object: &Object) -> Result<Self, TransformFailure> {
        let model = object.model();
        if !model.is_finite() {
            return Err(TransformFailure::new(
                "non_finite",
                format!("Object {} has a non-finite placement transform", object.id),
            ));
        }
        let to_world = DMat4::from_cols_array(&model.to_cols_array().map(f64::from));
        let determinant = to_world.determinant();
        if !determinant.is_finite() {
            return Err(TransformFailure::new(
                "non_finite",
                format!(
                    "Object {} has a non-finite placement determinant",
                    object.id
                ),
            ));
        }
        if determinant < 0.0 {
            return Err(TransformFailure::new(
                "reflected",
                format!(
                    "Object {} has a reflected placement transform, which is not supported for terrain editing",
                    object.id
                ),
            ));
        }
        if determinant == 0.0 {
            return Err(TransformFailure::new(
                "singular",
                format!(
                    "Object {} has a singular placement transform, so world coordinates cannot be converted back to local space",
                    object.id
                ),
            ));
        }
        let to_local = to_world.inverse();
        if !to_local.is_finite() {
            return Err(TransformFailure::new(
                "singular",
                format!(
                    "Object {} has an uninvertible placement transform",
                    object.id
                ),
            ));
        }

        let x_axis = to_world.x_axis.truncate();
        let y_axis = to_world.y_axis.truncate();
        let z_axis = to_world.z_axis.truncate();
        let x_length = x_axis.length();
        let y_length = y_axis.length();
        let z_length = z_axis.length();
        if [x_length, y_length, z_length]
            .iter()
            .any(|length| !length.is_finite() || *length <= 0.0)
        {
            return Err(TransformFailure::new(
                "singular",
                format!(
                    "Object {} has a zero or non-finite placement scale",
                    object.id
                ),
            ));
        }
        let largest = x_length.max(y_length).max(z_length);
        let smallest = x_length.min(y_length).min(z_length);
        if largest / smallest > 1.0 + TRANSFORM_AXIS_TOLERANCE {
            return Err(TransformFailure::new(
                "non_uniform_scale",
                format!(
                    "Object {} has a non-uniform placement scale, which cannot keep world heights on one local axis",
                    object.id
                ),
            ));
        }
        let skew = (x_axis.dot(y_axis).abs() / (x_length * y_length))
            .max(x_axis.dot(z_axis).abs() / (x_length * z_length))
            .max(y_axis.dot(z_axis).abs() / (y_length * z_length));
        if !skew.is_finite() || skew > TRANSFORM_AXIS_TOLERANCE {
            return Err(TransformFailure::new(
                "skewed",
                format!(
                    "Object {} has a sheared placement transform, which is not supported for terrain editing",
                    object.id
                ),
            ));
        }
        let up = y_axis / y_length;
        if up.y < 1.0 - TRANSFORM_AXIS_TOLERANCE {
            return Err(TransformFailure::new(
                "tilted",
                format!(
                    "Object {} places its local up axis away from world up; only yaw-rotated ground tiles are supported",
                    object.id
                ),
            ));
        }
        Ok(Self { to_world, to_local })
    }

    /// Verifies that every position survives local -> world -> local -> world
    /// within the documented tolerance.
    ///
    /// The comparison runs on the world leg so the relative term scales with
    /// the exposed coordinate magnitude. Comparing the recovered local point
    /// against the source local point would apply a metre-scale tolerance to
    /// local units and reject valid tiles at large world offsets, where the
    /// `f32` world quantization already exceeds that tolerance.
    fn check_roundtrip(&self, vertices: &[MeshVertex]) -> Result<(), TransformFailure> {
        for vertex in vertices {
            let world = self.world(vertex.position);
            let back = self.local(world);
            let reprojected = self.to_world.transform_point3(DVec3::new(
                f64::from(back.x),
                f64::from(back.y),
                f64::from(back.z),
            ));
            if !world.is_finite()
                || !reprojected.is_finite()
                || !world_roundtrip_matches(world, reprojected)
            {
                return Err(TransformFailure::new(
                    "round_trip",
                    format!(
                        "Placement inverse did not reproduce source vertex {} within the documented world tolerance",
                        vertex.vertex_id
                    ),
                ));
            }
        }
        Ok(())
    }

    fn world(&self, local: Vec3) -> Vec3 {
        let point = self.to_world.transform_point3(DVec3::new(
            f64::from(local.x),
            f64::from(local.y),
            f64::from(local.z),
        ));
        Vec3::new(point.x as f32, point.y as f32, point.z as f32)
    }

    fn local(&self, world: Vec3) -> Vec3 {
        let point = self.to_local.transform_point3(DVec3::new(
            f64::from(world.x),
            f64::from(world.y),
            f64::from(world.z),
        ));
        Vec3::new(point.x as f32, point.y as f32, point.z as f32)
    }
}

/// Transform failure with a stable reason token.
#[derive(Debug)]
struct TransformFailure {
    reason: &'static str,
    message: String,
}

impl TransformFailure {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// One rejected mesh layout with a stable reason token.
struct GeometryFailure {
    reason: &'static str,
    message: String,
}

impl GeometryFailure {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

/// Classifies one requested object and decodes every readable mesh.
fn classify_tile(
    tile_index: usize,
    object: &Object,
    imported_tags: &BTreeSet<u32>,
    crp: &Crp,
    data: &[u8],
) -> TileBuilder {
    let mut tile = TerrainTile {
        object_id: object.id,
        asset_tag: None,
        editable: false,
        code: None,
        reason: None,
        message: None,
        meshes: Vec::new(),
        frame: None,
    };
    match object.source {
        MeshKey::Crp(article_index) => {
            tile.code = Some("protected_target");
            tile.reason = Some("world_article");
            tile.message = Some(format!(
                "Object {} targets CRP world article {article_index}, which may contain road, collision, or gameplay geometry; world articles are read-only terrain",
                object.id
            ));
            return TileBuilder {
                tile,
                occurrences: Vec::new(),
            };
        }
        MeshKey::Knockable(_) | MeshKey::Retired => {
            tile.code = Some("unsupported_target");
            tile.reason = Some("retired_object");
            tile.message = Some(format!(
                "Object {} is retired and has no editable terrain mesh",
                object.id
            ));
            return TileBuilder {
                tile,
                occurrences: Vec::new(),
            };
        }
        MeshKey::Scn(tag) => {
            tile.asset_tag = Some(tag);
            let imported = imported_tags.contains(&tag);
            let placement = match mesh_edit::decode_placement(crp, data, object) {
                Ok(placement) => placement,
                Err(error) => {
                    let (code, reason) = mesh_failure(&error);
                    tile.code = Some(code);
                    tile.reason = Some(reason);
                    tile.message = Some(format!("{error:#}"));
                    return TileBuilder {
                        tile,
                        occurrences: Vec::new(),
                    };
                }
            };
            let frame = match PlacementFrame::new(object) {
                Ok(frame) => frame,
                Err(failure) => {
                    tile.code = Some("unsupported_transform");
                    tile.reason = Some(failure.reason);
                    tile.message = Some(failure.message);
                    return TileBuilder {
                        tile,
                        occurrences: Vec::new(),
                    };
                }
            };
            for mesh in &placement.meshes {
                if let Err(failure) = frame.check_roundtrip(&mesh.vertices) {
                    tile.code = Some("unsupported_transform");
                    tile.reason = Some(failure.reason);
                    tile.message = Some(failure.message);
                    return TileBuilder {
                        tile,
                        occurrences: Vec::new(),
                    };
                }
            }
            let mut meshes = Vec::with_capacity(placement.meshes.len());
            for mesh in &placement.meshes {
                match build_terrain_mesh(mesh, &frame) {
                    Ok(mesh) => meshes.push(mesh),
                    Err(failure) => {
                        tile.code = Some("unsupported_layout");
                        tile.reason = Some(failure.reason);
                        tile.message = Some(failure.message);
                        return TileBuilder {
                            tile,
                            occurrences: Vec::new(),
                        };
                    }
                }
            }
            tile.meshes = meshes;
            tile.frame = Some(frame);
            if !imported {
                tile.code = Some("unsupported_target");
                tile.reason = Some("native_layout");
                tile.message = Some(format!(
                    "Visual tag {:?} is a native layout; only imported static visual ground meshes are editable terrain",
                    tag_text(tag)
                ));
            } else if let Some((reason, _)) =
                placement.meshes.iter().find_map(DecodedMesh::write_blocker)
            {
                tile.code = Some("unsupported_layout");
                tile.reason = Some(reason);
                tile.message = Some(format!(
                    "Imported visual {:?} cannot be packed by the private asset writer because its primitives do not share a complete per-corner UV layout",
                    tag_text(tag)
                ));
            } else {
                tile.editable = true;
            }
        }
    }
    let mut occurrences = Vec::new();
    for (mesh_index, mesh) in tile.meshes.iter().enumerate() {
        for boundary in &mesh.boundaries {
            occurrences.push(Occurrence {
                tile_index,
                object_id: tile.object_id,
                mesh_index,
                mesh_id: mesh.mesh_id,
                edge_id: boundary.edge_id,
                world: boundary.world,
                canonical: canonical_endpoints(boundary.world),
                editable: tile.editable,
            });
        }
    }
    TileBuilder { tile, occurrences }
}

/// Maps a mesh decoder failure onto a terrain read-only result.
///
/// A missing tag or an unmatched library article is reported as `missing_mesh`;
/// every other undecodable article keeps the decoder's structured reason.
/// `native_layout` is reserved for native articles that actually decoded, which
/// are classified after a successful decode.
fn mesh_failure(error: &anyhow::Error) -> (&'static str, &'static str) {
    let mesh = error.downcast_ref::<MeshError>();
    let code = mesh.map_or("unsupported_layout", |mesh| mesh.code);
    let reason = mesh.and_then(|mesh| mesh.reason).unwrap_or("decode_failed");
    if matches!(reason, "world_article" | "physics_article") {
        return ("protected_target", reason);
    }
    if code == "missing_mesh" {
        return ("unsupported_target", "missing_mesh");
    }
    (code, reason)
}

/// Builds world-space vertices and validated boundary edges for one mesh.
fn build_terrain_mesh(
    mesh: &DecodedMesh,
    frame: &PlacementFrame,
) -> std::result::Result<TerrainMesh, GeometryFailure> {
    let mut index_by_id = BTreeMap::new();
    let mut vertices = Vec::with_capacity(mesh.vertices.len());
    for vertex in &mesh.vertices {
        if index_by_id
            .insert(vertex.vertex_id, vertices.len())
            .is_some()
        {
            return Err(GeometryFailure::new(
                "duplicate_vertex",
                format!(
                    "Mesh {} repeats position {} in its decoded source order",
                    mesh.mesh_id, vertex.vertex_id
                ),
            ));
        }
        let world = frame.world(vertex.position);
        if !world.is_finite() {
            return Err(GeometryFailure::new(
                "invalid_attribute",
                format!(
                    "Mesh {} position {} does not produce a finite world coordinate",
                    mesh.mesh_id, vertex.vertex_id
                ),
            ));
        }
        vertices.push(TerrainVertex {
            vertex_id: vertex.vertex_id,
            local: vertex.position.to_array(),
            world: world.to_array(),
            boundary: false,
            editable: true,
            protection: None,
        });
    }

    let mut edge_uses = BTreeMap::<(usize, usize), usize>::new();
    for polygon in &mesh.polygons {
        let [a, b, c] = polygon.vertex_ids;
        if a == b || b == c || c == a {
            return Err(GeometryFailure::new(
                "degenerate_triangle",
                format!(
                    "Mesh {} polygon {} repeats a position, so its boundary cannot be validated",
                    mesh.mesh_id, polygon.polygon_id
                ),
            ));
        }
        let wa = world_position(&vertices, &index_by_id, mesh.mesh_id, polygon.polygon_id, a)?;
        let wb = world_position(&vertices, &index_by_id, mesh.mesh_id, polygon.polygon_id, b)?;
        let wc = world_position(&vertices, &index_by_id, mesh.mesh_id, polygon.polygon_id, c)?;
        let area = (Vec3::from_array(wb) - Vec3::from_array(wa))
            .cross(Vec3::from_array(wc) - Vec3::from_array(wa));
        if !area.is_finite() || area.length_squared() == 0.0 {
            return Err(GeometryFailure::new(
                "degenerate_triangle",
                format!(
                    "Mesh {} polygon {} has a zero or non-finite world area",
                    mesh.mesh_id, polygon.polygon_id
                ),
            ));
        }
        for (first, second) in [(a, b), (b, c), (c, a)] {
            let key = if first < second {
                (first, second)
            } else {
                (second, first)
            };
            *edge_uses.entry(key).or_default() += 1;
        }
    }

    let mut boundary_vertices = BTreeSet::new();
    let mut boundaries = Vec::new();
    for ((first, second), uses) in edge_uses {
        if uses > 2 {
            return Err(GeometryFailure::new(
                "non_manifold",
                format!(
                    "Mesh {} edge ({first}, {second}) is referenced by {uses} triangles; a terrain boundary must be manifold",
                    mesh.mesh_id
                ),
            ));
        }
        if uses != 1 {
            continue;
        }
        let first_index = index_by_id[&first];
        let second_index = index_by_id[&second];
        let world = [vertices[first_index].world, vertices[second_index].world];
        if world_points_match(world[0], world[1]) {
            return Err(GeometryFailure::new(
                "degenerate_triangle",
                format!(
                    "Mesh {} boundary edge ({first}, {second}) has coincident world endpoints",
                    mesh.mesh_id
                ),
            ));
        }
        boundaries.push(TerrainBoundary {
            edge_id: boundaries.len(),
            vertex_ids: [first, second],
            world,
            status: BoundaryStatus::Open,
            neighbors: Vec::new(),
        });
        boundary_vertices.insert(first);
        boundary_vertices.insert(second);
    }
    for vertex_id in boundary_vertices {
        vertices[index_by_id[&vertex_id]].boundary = true;
    }
    Ok(TerrainMesh {
        mesh_id: mesh.mesh_id,
        article_index: mesh.article_index,
        vertices,
        boundaries,
    })
}

fn world_position(
    vertices: &[TerrainVertex],
    index_by_id: &BTreeMap<usize, usize>,
    mesh_id: usize,
    polygon_id: usize,
    vertex_id: usize,
) -> std::result::Result<[f32; 3], GeometryFailure> {
    index_by_id
        .get(&vertex_id)
        .map(|&index| vertices[index].world)
        .ok_or_else(|| {
            GeometryFailure::new(
                "invalid_reference",
                format!(
                    "Mesh {mesh_id} polygon {polygon_id} references unknown position {vertex_id}"
                ),
            )
        })
}

/// Matches boundary occurrences and records seams, protection and ambiguity.
fn finalize(mut builders: Vec<TileBuilder>) -> (Vec<TerrainTile>, Vec<TerrainSeam>) {
    let entries: Vec<Occurrence> = builders
        .iter()
        .flat_map(|builder| builder.occurrences.iter().copied())
        .collect();
    let matches = match_occurrences(&entries);
    let mut states: Vec<EdgeState> = matches
        .iter()
        .map(|_| EdgeState {
            status: BoundaryStatus::Open,
            neighbors: Vec::new(),
        })
        .collect();
    for (index, entry) in entries.iter().enumerate() {
        let neighbor_indices = &matches[index];
        let neighbors: Vec<TerrainEdgeRef> = neighbor_indices
            .iter()
            .map(|&neighbor| edge_ref(&entries[neighbor]))
            .collect();
        let status = if neighbors.is_empty() {
            BoundaryStatus::Open
        } else if neighbors.len() > 1 {
            BoundaryStatus::Ambiguous
        } else {
            let neighbor_index = neighbor_indices[0];
            let neighbor = &entries[neighbor_index];
            // A one-to-one pair is only a valid seam when neither side has a
            // third coincident edge. Without this propagation, an edge that
            // matches only the middle of a three-edge cluster would be labelled
            // as a seam even though its counterpart is ambiguous.
            if neighbor.tile_index == entry.tile_index || matches[neighbor_index].len() > 1 {
                BoundaryStatus::Ambiguous
            } else if entry.editable && neighbor.editable {
                BoundaryStatus::Seam
            } else {
                BoundaryStatus::Protected
            }
        };
        states[index] = EdgeState { status, neighbors };
    }

    for (index, entry) in entries.iter().enumerate() {
        let state = &states[index];
        let tile_reason = builders[entry.tile_index].tile.reason;
        let protection = match state.status {
            BoundaryStatus::Ambiguous => Some("ambiguous_adjacency"),
            BoundaryStatus::Protected if entry.editable => Some("protected_neighbor"),
            BoundaryStatus::Protected => tile_reason.or(Some("read_only_neighbor")),
            BoundaryStatus::Open | BoundaryStatus::Seam => None,
        };
        let mesh = &mut builders[entry.tile_index].tile.meshes[entry.mesh_index];
        let boundary = &mut mesh.boundaries[entry.edge_id];
        boundary.status = state.status;
        boundary.neighbors.clone_from(&state.neighbors);
        let vertex_ids = boundary.vertex_ids;
        if let Some(reason) = protection {
            for vertex_id in vertex_ids {
                if let Some(vertex) = mesh
                    .vertices
                    .iter_mut()
                    .find(|vertex| vertex.vertex_id == vertex_id)
                {
                    if reason == "ambiguous_adjacency" || vertex.protection.is_none() {
                        vertex.protection = Some(reason);
                    }
                    vertex.editable = false;
                }
            }
        }
    }

    for builder in &mut builders {
        if builder.tile.editable {
            continue;
        }
        let reason = builder.tile.reason.unwrap_or("read_only");
        for mesh in &mut builder.tile.meshes {
            for vertex in &mut mesh.vertices {
                vertex.editable = false;
                if vertex.protection.is_none() {
                    vertex.protection = Some(reason);
                }
            }
        }
    }

    let mut seams = BTreeMap::<[TerrainEdgeRef; 2], TerrainSeam>::new();
    for (index, entry) in entries.iter().enumerate() {
        if states[index].status != BoundaryStatus::Seam {
            continue;
        }
        let neighbor_index = matches[index][0];
        let neighbor = &entries[neighbor_index];
        let first = edge_ref(entry);
        let second = edge_ref(neighbor);
        let (edges, first_world) = if first <= second {
            ([first, second], entry.world)
        } else {
            ([second, first], neighbor.world)
        };
        seams.entry(edges).or_insert_with(|| TerrainSeam {
            edges,
            world: first_world,
            length: (Vec3::from_array(first_world[1]) - Vec3::from_array(first_world[0])).length(),
        });
    }

    (
        builders.into_iter().map(|builder| builder.tile).collect(),
        seams.into_values().collect(),
    )
}

/// Finds every pair of boundary occurrences whose endpoints coincide within
/// the documented tolerance. Occurrences are ordered by their first world
/// endpoint, so only a contiguous x neighborhood needs comparison.
fn match_occurrences(occurrences: &[Occurrence]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..occurrences.len()).collect();
    order.sort_by(|&left, &right| {
        world_point_order(
            &occurrences[left].canonical[0],
            &occurrences[right].canonical[0],
        )
        .then(left.cmp(&right))
    });
    let mut matches = vec![Vec::new(); occurrences.len()];
    for (position, &left) in order.iter().enumerate() {
        let left_x = occurrences[left].canonical[0][0];
        for &right in &order[position + 1..] {
            let right_x = occurrences[right].canonical[0][0];
            if right_x - left_x > coordinate_tolerance(left_x, right_x) {
                break;
            }
            if occurrence_matches(&occurrences[left], &occurrences[right]) {
                matches[left].push(right);
                matches[right].push(left);
            }
        }
    }
    for neighbors in &mut matches {
        neighbors.sort_unstable();
        neighbors.dedup();
    }
    matches
}

fn occurrence_matches(left: &Occurrence, right: &Occurrence) -> bool {
    (world_points_match(left.canonical[0], right.canonical[0])
        && world_points_match(left.canonical[1], right.canonical[1]))
        || (world_points_match(left.canonical[0], right.canonical[1])
            && world_points_match(left.canonical[1], right.canonical[0]))
}

fn edge_ref(occurrence: &Occurrence) -> TerrainEdgeRef {
    TerrainEdgeRef {
        object_id: occurrence.object_id,
        mesh_id: occurrence.mesh_id,
        edge_id: occurrence.edge_id,
    }
}

fn canonical_endpoints(world: [[f32; 3]; 2]) -> [[f32; 3]; 2] {
    if world_point_order(&world[0], &world[1]) == Ordering::Greater {
        [world[1], world[0]]
    } else {
        world
    }
}

fn world_point_order(left: &[f32; 3], right: &[f32; 3]) -> Ordering {
    left[0]
        .total_cmp(&right[0])
        .then(left[1].total_cmp(&right[1]))
        .then(left[2].total_cmp(&right[2]))
}

/// Whether two world points are the same point within the documented
/// tolerance.
fn world_points_match(left: [f32; 3], right: [f32; 3]) -> bool {
    left.into_iter()
        .zip(right)
        .all(|(left, right)| (left - right).abs() <= coordinate_tolerance(left, right))
}

fn coordinate_tolerance(left: f32, right: f32) -> f32 {
    TERRAIN_WORLD_TOLERANCE_M + TERRAIN_WORLD_RELATIVE_TOLERANCE * left.abs().max(right.abs())
}

/// Whether the exposed world point is reproduced by projecting its
/// back-projected local point forward again within the documented tolerance.
///
/// The comparison stays in `f64` so neither the values nor the tolerance are
/// quantized a second time by the `f32` world exposure.
fn world_roundtrip_matches(exposed: Vec3, reprojected: DVec3) -> bool {
    exposed
        .to_array()
        .into_iter()
        .zip(reprojected.to_array())
        .all(|(exposed, reprojected)| {
            let exposed = f64::from(exposed);
            (exposed - reprojected).abs()
                <= f64::from(TERRAIN_WORLD_TOLERANCE_M)
                    + f64::from(TERRAIN_WORLD_RELATIVE_TOLERANCE)
                        * exposed.abs().max(reprojected.abs())
        })
}

fn tag_text(tag: u32) -> String {
    String::from_utf8_lossy(&tag.to_le_bytes()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crp_export::{NewPart, floats, sort_parts, write_circuit},
        objects::{ObjectScale, ObjectTransform, Transform, read_scn},
        stream_binding::fixtures::opaque_parts as primitive_parts,
    };
    use glam::{Mat4, Vec3};
    use nfs_formats::crp::{Primitive, prim_type, tags};

    const IMPORTED_FLAGS: u32 = 0x8650;
    const NATIVE_FLAGS: u32 = 0x8000;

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

    fn library_parts(flags: u32, tag: &[u8; 4], primitives: &[Primitive]) -> Vec<NewPart> {
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(flags, tag)),
            NewPart::level(tags::NAME, b"Terrain tile\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
        ];
        parts.extend(primitive_parts(primitives).unwrap());
        sort_parts(&mut parts[2..]);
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

    fn tile_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [0.0, 0.0, 4.0],
                [4.0, 0.0, 4.0],
            ],
            normals: Vec::new(),
            uvs: vec![
                [0.0, 0.0],
                [1.0, 0.0],
                [0.0, 1.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
            ],
            colors: vec![u32::MAX; 6],
            vertex_indices: vec![0, 1, 2, 1, 3, 2],
            uv_indices: vec![0, 1, 2, 3, 4, 5],
            vt_first: 0,
        }
    }

    fn imported_article(tag: &[u8; 4]) -> Vec<NewPart> {
        library_parts(IMPORTED_FLAGS, tag, &[tile_primitive()])
    }

    /// A 2x2 cell grid with a shared interior position and four boundary sides.
    fn grid_primitive() -> Primitive {
        let mut positions = Vec::<[f32; 3]>::new();
        let mut uvs = Vec::<[f32; 2]>::new();
        for z in 0..3 {
            for x in 0..3 {
                positions.push([x as f32 * 2.0, 0.0, z as f32 * 2.0]);
                uvs.push([x as f32 / 2.0, z as f32 / 2.0]);
            }
        }
        let mut indices = Vec::<u8>::new();
        for z in 0..2 {
            for x in 0..2 {
                let a = z * 3 + x;
                let b = a + 1;
                let c = a + 3;
                let d = c + 1;
                indices.extend([a as u8, c as u8, b as u8, b as u8, c as u8, d as u8]);
            }
        }
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions,
            normals: Vec::new(),
            uvs,
            colors: vec![u32::MAX; 9],
            uv_indices: indices.clone(),
            vertex_indices: indices,
            vt_first: 0,
        }
    }

    fn imported_grid_article(tag: &[u8; 4]) -> Vec<NewPart> {
        library_parts(IMPORTED_FLAGS, tag, &[grid_primitive()])
    }

    /// One `pr` part that reads vertex and UV windows out of the article's
    /// shared `vt`/`uv` parts.
    ///
    /// `crp_export::primitive_parts` gives every primitive its own stream
    /// window, so it cannot express an imported article whose primitives share
    /// source vertices. Real multi-material imports do, and the writer's normal
    /// aggregate depends on that identity.
    fn shared_stream_primitive(
        material: u16,
        positions: usize,
        uvs: usize,
        corners: &[u8],
    ) -> NewPart {
        fn put_u16(data: &mut [u8], offset: usize, value: u16) {
            data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        }

        let mut data = vec![0u8; 48];
        put_u16(&mut data, 0, prim_type::LIST);
        put_u16(&mut data, 2, 0x0202);
        put_u16(&mut data, 4, material);
        put_u16(&mut data, 6, 0x8000);
        let streams = [
            (
                0u32,
                0u32,
                u16::try_from(positions * 16).unwrap(),
                0u16,
                0u16,
            ),
            (1u32, 0u32, u16::try_from(uvs * 8).unwrap(), 2u16, 1u16),
        ];
        data[40..44].copy_from_slice(&(streams.len() as u32).to_le_bytes());
        data[44..48].copy_from_slice(&2u32.to_le_bytes());
        for (slot, offset, len, kind, format) in streams {
            data.extend(slot.to_le_bytes());
            data.extend(offset.to_le_bytes());
            data.extend(len.to_le_bytes());
            data.extend(kind.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(format.to_le_bytes());
        }
        data.extend(b"\x01\x00vI\0\0\0\0");
        data.extend(b"\x01\x00uI");
        data.extend((corners.len() as u32).to_le_bytes());
        data.extend_from_slice(corners);
        data.extend_from_slice(corners);
        NewPart::part(tags::PR, material, corners.len() as u32, data)
    }

    /// An imported article that reproduces the two identity cases the writer's
    /// normal aggregate must survive.
    ///
    /// Identity 0 is the fan centre: two triangles in material 0 and one in
    /// material 1 reference it, so packing splits it into two primitives while
    /// the writer stores the whole-mesh normal in both. Identities 6 and 9 are
    /// two crease copies of position `(14, 0, 0)` with different incident face
    /// normals; they must stay distinct instead of being merged by coordinate.
    fn multi_material_article(tag: &[u8; 4]) -> Vec<NewPart> {
        let positions = [
            [2.0f32, 0.0, 2.0],
            [2.0, 0.0, 0.0],
            [4.0, 0.0, 2.0],
            [2.0, 0.0, 4.0],
            [0.0, 0.0, 2.0],
            [10.0, 0.0, 0.0],
            [14.0, 0.0, 0.0],
            [14.0, 0.0, 4.0],
            [10.0, 0.0, 4.0],
            [14.0, 0.0, 0.0],
            [14.0, -2.0, 2.0],
            [16.0, 0.0, 2.0],
        ];
        let uvs: Vec<[f32; 2]> = positions
            .iter()
            .map(|position| [position[0] / 16.0, position[2] / 16.0])
            .collect();
        let vertex_bytes = floats(
            positions
                .iter()
                .flat_map(|position| position.iter().copied().chain([1.0])),
        );
        let uv_bytes = floats(uvs.iter().flatten().copied());
        // Three fan triangles in material 0, the fourth in material 1, plus the
        // horizontal quad and the crease face that share world position copies.
        let material_0 = [0u8, 1, 2, 0, 2, 3, 0, 3, 4, 5, 6, 7, 5, 7, 8];
        let material_1 = [0u8, 4, 1, 9, 10, 11];
        let mut parts = vec![
            NewPart::level(tags::BASE, base_data(IMPORTED_FLAGS, tag)),
            NewPart::level(tags::NAME, b"Split terrain\0".to_vec()),
            NewPart::part(tags::TR, 0, 1, floats(Mat4::IDENTITY.to_cols_array())),
            shared_stream_primitive(0, positions.len(), uvs.len(), &material_0),
            shared_stream_primitive(1, positions.len(), uvs.len(), &material_1),
            NewPart::part(
                tags::VT,
                0,
                u32::try_from(positions.len()).unwrap(),
                vertex_bytes,
            ),
            NewPart::part(tags::UV, 0, u32::try_from(uvs.len()).unwrap(), uv_bytes),
        ];
        sort_parts(&mut parts[2..]);
        parts
    }

    fn degenerate_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [4.0, 0.0, 0.0]],
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [0.0, 0.0], [1.0, 0.0]],
            colors: vec![u32::MAX; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        }
    }

    fn non_manifold_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [4.0, 0.0, 0.0],
                [0.0, 0.0, 4.0],
                [0.0, 2.0, 4.0],
                [0.0, -2.0, 4.0],
            ],
            normals: Vec::new(),
            uvs: vec![
                [0.0, 0.0],
                [1.0, 0.0],
                [0.0, 1.0],
                [0.0, 0.0],
                [1.0, 0.0],
                [0.5, 1.0],
                [0.0, 0.0],
                [1.0, 0.0],
                [0.5, 0.5],
            ],
            colors: vec![u32::MAX; 9],
            vertex_indices: vec![0, 1, 2, 0, 1, 3, 0, 1, 4],
            uv_indices: vec![0, 1, 2, 3, 4, 5, 6, 7, 8],
            vt_first: 0,
        }
    }

    fn triangle_primitive() -> Primitive {
        Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 4.0], [4.0, 0.0, 2.0]],
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 0.5]],
            colors: vec![u32::MAX; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: vec![0, 1, 2],
            vt_first: 0,
        }
    }

    fn imported_triangle_article(tag: &[u8; 4]) -> Vec<NewPart> {
        library_parts(IMPORTED_FLAGS, tag, &[triangle_primitive()])
    }

    fn native_article(tag: &[u8; 4]) -> Vec<NewPart> {
        library_parts(NATIVE_FLAGS, tag, &[tile_primitive()])
    }

    fn native_grid_article(tag: &[u8; 4]) -> Vec<NewPart> {
        library_parts(NATIVE_FLAGS, tag, &[grid_primitive()])
    }

    fn animated_native_article(tag: &[u8; 4]) -> Vec<NewPart> {
        let mut parts = native_article(tag);
        parts.push(NewPart::level(tags::ANQT, vec![0; 52]));
        parts
    }

    fn tile_object(
        id: usize,
        tag: &[u8; 4],
        position: [f32; 3],
        rotation_degrees: [f32; 3],
    ) -> Object {
        Object::scene_placement(
            id,
            format!("Terrain tile {id}"),
            format!("Terrain tile {id}"),
            u32::from_le_bytes(*tag),
            Transform {
                position,
                rotation_degrees,
            },
        )
    }

    fn inspect(
        bytes: &[u8],
        objects: &[Object],
        object_ids: &[usize],
    ) -> Result<TerrainInspection> {
        let crp = Crp::parse(bytes).unwrap();
        inspect_terrain(&crp, bytes, objects, object_ids)
    }

    fn terrain_error(result: Result<TerrainInspection>) -> TerrainError {
        result.unwrap_err().downcast::<TerrainError>().unwrap()
    }

    fn tile_error(tile: &TerrainTile) -> TerrainError {
        tile.require_editable()
            .unwrap_err()
            .downcast::<TerrainError>()
            .unwrap()
    }

    fn boundary(tile: &TerrainTile, vertex_ids: [usize; 2]) -> &TerrainBoundary {
        tile.meshes[0]
            .boundaries
            .iter()
            .find(|boundary| boundary.vertex_ids == vertex_ids)
            .unwrap()
    }

    fn height(
        object_id: usize,
        mesh_id: usize,
        vertex_id: usize,
        world_y: f32,
    ) -> TerrainHeightAssignment {
        TerrainHeightAssignment {
            vertex: TerrainVertexRef {
                object_id,
                mesh_id,
                vertex_id,
            },
            world_y,
        }
    }

    fn request(
        object_ids: &[usize],
        heights: Vec<TerrainHeightAssignment>,
    ) -> TerrainHeightRequest {
        TerrainHeightRequest {
            object_ids: object_ids.to_vec(),
            heights,
        }
    }

    fn plan(
        bytes: &[u8],
        objects: &[Object],
        request: &TerrainHeightRequest,
    ) -> Result<TerrainHeightPlan> {
        let crp = Crp::parse(bytes).unwrap();
        plan_terrain_heights(&crp, bytes, objects, request)
    }

    fn plan_error(result: Result<TerrainHeightPlan>) -> TerrainError {
        result.unwrap_err().downcast::<TerrainError>().unwrap()
    }

    fn inspected_vertex(
        inspection: &TerrainInspection,
        object_id: usize,
        vertex_id: usize,
    ) -> &TerrainVertex {
        inspection.tile(object_id).unwrap().meshes[0]
            .vertices
            .iter()
            .find(|vertex| vertex.vertex_id == vertex_id)
            .unwrap()
    }

    fn edited_vertex(plan: &TerrainHeightPlan, object_id: usize, vertex_id: usize) -> &MeshVertex {
        plan.meshes
            .iter()
            .find(|edit| edit.object_id == object_id)
            .unwrap()
            .edited
            .mesh
            .vertices
            .iter()
            .find(|vertex| vertex.vertex_id == vertex_id)
            .unwrap()
    }

    fn world_of(object: &Object, local: Vec3) -> [f32; 3] {
        object.model().transform_point3(local).to_array()
    }

    /// Independently packs the plan's working copy, decodes it again and
    /// returns every encoded world position. Used to prove the requested world
    /// heights survive the writer rather than only the working copy.
    fn encoded_world_points_for(
        edited: &EditedPlacement,
        object: &Object,
        bytes: &[u8],
    ) -> Vec<[f32; 3]> {
        encoded_geometry_for(edited, object, bytes).1
    }

    /// The decoded private article and its world positions, so tests can check
    /// the recomputed normals and bounds that a viewport would consume.
    fn encoded_geometry_for(
        edited: &EditedPlacement,
        object: &Object,
        bytes: &[u8],
    ) -> (ArticleGeometry, Vec<[f32; 3]>) {
        let crp = Crp::parse(bytes).unwrap();
        let asset = PrivateMeshAsset::from_edit(edited, edited.asset_tag, &crp, bytes).unwrap();
        let materials = crp
            .material_entries
            .iter()
            .map(|entry| NewPart::copy(&crp, bytes, entry).unwrap())
            .collect();
        let bindings = SourceBindings::resolve(&crp, bytes).unwrap();
        let encoded_bytes =
            write_circuit(vec![asset.parts(&bindings.table()).unwrap()], materials).unwrap();
        let encoded = Crp::parse(&encoded_bytes).unwrap();
        let articles = encoded.articles(&encoded_bytes).unwrap();
        let geometry = encoded
            .article_geometry(&encoded_bytes, &articles[0])
            .unwrap();
        let frame = PlacementFrame::new(object).unwrap();
        let world = geometry
            .primitives
            .iter()
            .flat_map(|primitive| primitive.positions.iter().copied())
            .map(|position| frame.world(Vec3::from_array(position)).to_array())
            .collect();
        (geometry, world)
    }

    fn edited_world_pair(
        plan: &TerrainHeightPlan,
        object: &Object,
        object_id: usize,
        vertex_ids: [usize; 2],
    ) -> [[f32; 3]; 2] {
        vertex_ids
            .map(|vertex_id| world_of(object, edited_vertex(plan, object_id, vertex_id).position))
    }

    fn assert_pairs_match(left: [[f32; 3]; 2], right: [[f32; 3]; 2]) {
        assert!(
            (world_points_match(left[0], right[0]) && world_points_match(left[1], right[1]))
                || (world_points_match(left[0], right[1]) && world_points_match(left[1], right[0])),
            "edited seam endpoints {left:?} and {right:?} no longer match"
        );
    }

    fn assert_writer_sphere(positions: &[[f32; 3]], sphere: [f32; 4]) {
        let expected = expected_primitive_sphere(positions);
        for (actual, expected) in sphere.into_iter().zip(expected) {
            assert!(
                close_enough(actual, expected),
                "encoded sphere {actual} does not match the recomputed bound {expected}"
            );
        }
        let centre = Vec3::new(sphere[0], sphere[1], sphere[2]);
        for position in positions {
            assert!(
                Vec3::from_array(*position).distance(centre) <= sphere[3] + 1e-5,
                "encoded sphere {sphere:?} excludes {position:?}"
            );
        }
    }

    fn assert_encoded_point(points: &[[f32; 3]], expected: [f32; 3]) {
        assert!(
            points
                .iter()
                .any(|point| world_points_match(*point, expected)),
            "encoded output does not contain {expected:?}: {points:?}"
        );
    }

    #[test]
    fn imported_tile_exposes_world_vertices_and_round_trips_a_rotated_placement() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let objects = vec![tile_object(7, tag, [10.0, 2.0, -4.0], [0.0, 37.0, 0.0])];
        let inspection = inspect(&bytes, &objects, &[7]).unwrap();

        assert_eq!(inspection.coordinate_space, "world_metres");
        assert_eq!(inspection.tolerance_m, TERRAIN_WORLD_TOLERANCE_M);
        assert_eq!(
            inspection.relative_tolerance,
            TERRAIN_WORLD_RELATIVE_TOLERANCE
        );
        assert_eq!(inspection.tiles.len(), 1);
        assert!(inspection.seams.is_empty());
        let tile = &inspection.tiles[0];
        assert!(tile.editable);
        assert!(tile.require_editable().is_ok());
        assert_eq!(tile.meshes[0].vertices.len(), 4);
        assert_eq!(tile.meshes[0].boundaries.len(), 4);

        let model = objects[0].model();
        for vertex in &tile.meshes[0].vertices {
            let expected = model.transform_point3(Vec3::from_array(vertex.local));
            assert!(world_points_match(expected.to_array(), vertex.world));
            assert!(world_points_match(
                tile.local_to_world(vertex.local).unwrap(),
                vertex.world
            ));
            assert!(world_points_match(
                tile.world_to_local(vertex.world).unwrap(),
                vertex.local
            ));
        }
        assert!(
            tile.meshes[0]
                .vertices
                .iter()
                .any(|vertex| !world_points_match(vertex.local, vertex.world))
        );
        for boundary in &tile.meshes[0].boundaries {
            for (corner, vertex_id) in boundary.vertex_ids.iter().enumerate() {
                let vertex = tile.meshes[0]
                    .vertices
                    .iter()
                    .find(|vertex| vertex.vertex_id == *vertex_id)
                    .unwrap();
                assert!(world_points_match(boundary.world[corner], vertex.world));
            }
        }
    }

    #[test]
    fn matching_boundary_edges_between_imported_tiles_form_a_seam() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();

        assert!(inspection.require_unambiguous().is_ok());
        assert_eq!(inspection.seams.len(), 1);
        let seam = &inspection.seams[0];
        assert_eq!(seam.edges.map(|edge| edge.object_id), [0, 1]);
        assert!(!world_points_match(seam.world[0], seam.world[1]));
        assert!(seam.length > 0.0);

        let tile = &inspection.tiles[0];
        let joined = boundary(tile, [1, 3]);
        assert_eq!(joined.status, BoundaryStatus::Seam);
        assert_eq!(joined.neighbors.len(), 1);
        assert_eq!(joined.neighbors[0].object_id, 1);
        assert!(
            joined
                .world
                .iter()
                .all(|point| (point[0] - 4.0).abs() <= TERRAIN_WORLD_TOLERANCE_M)
        );
        assert_eq!(
            tile.meshes[0]
                .boundaries
                .iter()
                .filter(|boundary| boundary.status == BoundaryStatus::Open)
                .count(),
            3
        );
        assert!(inspection.tiles.iter().all(|tile| tile.editable));
    }

    #[test]
    fn ambiguous_adjacency_is_excluded_from_seams_and_reported() {
        let tag = b"I001";
        let second_tag = b"I002";
        let bytes = crp(
            vec![imported_article(tag), imported_triangle_article(second_tag)],
            &[*b"tile"],
        );
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
            // This triangle shares its left edge with tile 0 but none of its
            // other edges coincide with tile 1, so the shared edge has two
            // distinct counterparts.
            tile_object(2, second_tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1, 2]).unwrap();

        assert!(inspection.seams.is_empty());
        let error = inspection
            .require_unambiguous()
            .unwrap_err()
            .downcast::<TerrainError>()
            .unwrap();
        assert_eq!(error.code, "ambiguous_adjacency");
        assert_eq!(error.reason, Some("ambiguous_adjacency"));

        let joined = boundary(&inspection.tiles[0], [1, 3]);
        assert_eq!(joined.status, BoundaryStatus::Ambiguous);
        assert_eq!(joined.neighbors.len(), 2);
        for vertex_id in joined.vertex_ids {
            let vertex = inspection.tiles[0].meshes[0]
                .vertices
                .iter()
                .find(|vertex| vertex.vertex_id == vertex_id)
                .unwrap();
            assert!(!vertex.editable);
            assert_eq!(vertex.protection, Some("ambiguous_adjacency"));
        }
    }

    #[test]
    fn ambiguity_propagates_to_edges_that_only_match_the_cluster_middle() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            // Tile 1 is within tolerance of both tile 0 and tile 2, while the
            // outer pair is more than one tolerance apart.
            tile_object(1, tag, [4.0005, 0.0, 0.0], [0.0; 3]),
            tile_object(2, tag, [4.0015, 0.0, 0.0], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1, 2]).unwrap();

        assert!(inspection.require_unambiguous().is_err());
        assert!(
            inspection
                .seams
                .iter()
                .all(|seam| seam.edges.iter().all(|edge| edge.object_id != 0))
        );
        let outer = boundary(&inspection.tiles[0], [1, 3]);
        assert_eq!(outer.status, BoundaryStatus::Ambiguous);
        assert_eq!(outer.neighbors.len(), 1);
        assert_eq!(outer.neighbors[0].object_id, 1);
    }

    #[test]
    fn native_layouts_are_read_only_and_protect_matching_boundaries() {
        let imported_tag = b"I001";
        let native_tag = b"NATV";
        let bytes = crp(
            vec![imported_article(imported_tag), native_article(native_tag)],
            &[*b"tile"],
        );
        let objects = vec![
            tile_object(0, imported_tag, [0.0; 3], [0.0; 3]),
            tile_object(1, native_tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        assert_eq!(format!("{objects:?}"), before);
        assert!(inspection.seams.is_empty());

        let imported = &inspection.tiles[0];
        let native = &inspection.tiles[1];
        assert!(imported.editable);
        assert!(!native.editable);
        assert_eq!(native.code, Some("unsupported_target"));
        assert_eq!(native.reason, Some("native_layout"));
        assert!(!native.meshes.is_empty());
        assert!(
            native.meshes[0]
                .vertices
                .iter()
                .all(|vertex| !vertex.editable)
        );
        let error = tile_error(native);
        assert_eq!(error.code, "unsupported_target");
        assert_eq!(error.reason, Some("native_layout"));

        let protected = boundary(imported, [1, 3]);
        assert_eq!(protected.status, BoundaryStatus::Protected);
        assert_eq!(protected.neighbors.len(), 1);
        assert_eq!(protected.neighbors[0].object_id, 1);
        assert_eq!(
            imported.meshes[0]
                .boundaries
                .iter()
                .filter(|boundary| boundary.status == BoundaryStatus::Protected)
                .count(),
            1
        );
    }

    #[test]
    fn world_targets_are_protected_by_source_not_by_absent_collision() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let mut world = tile_object(5, tag, [0.0; 3], [0.0; 3]);
        world.source = MeshKey::Crp(0);
        let objects = vec![world];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[5]).unwrap();
        assert_eq!(format!("{objects:?}"), before);

        let tile = &inspection.tiles[0];
        assert!(!tile.editable);
        assert_eq!(tile.code, Some("protected_target"));
        assert_eq!(tile.reason, Some("world_article"));
        assert!(tile.meshes.is_empty());
        assert!(tile.local_to_world([0.0; 3]).is_none());
        assert!(tile.world_to_local([0.0; 3]).is_none());
        let error = tile_error(tile);
        assert_eq!(error.code, "protected_target");
        assert_eq!(error.reason, Some("world_article"));
    }

    #[test]
    fn unsupported_placements_are_rejected_with_structured_reasons() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let tilted = tile_object(0, tag, [0.0; 3], [20.0, 0.0, 0.0]);
        let mut non_uniform = tile_object(1, tag, [0.0; 3], [0.0; 3]);
        let transform = non_uniform.transform;
        non_uniform.set_placement(ObjectTransform {
            transform,
            scale: ObjectScale::from_multiplier(Vec3::new(2.0, 1.0, 1.0)).unwrap(),
        });
        let objects = vec![tilted, non_uniform];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        assert_eq!(format!("{objects:?}"), before);
        for (tile, expected) in [
            (&inspection.tiles[0], "tilted"),
            (&inspection.tiles[1], "non_uniform_scale"),
        ] {
            assert!(!tile.editable);
            assert_eq!(tile.code, Some("unsupported_transform"));
            assert_eq!(tile.reason, Some(expected));
            assert!(tile.meshes.is_empty());
            let error = tile_error(tile);
            assert_eq!(error.code, "unsupported_transform");
            assert_eq!(error.reason, Some(expected));
        }

        let source = format!(
            "GEOM_ELEMENT 5\n0 0 0\n0 0 0 0 0 0 0 0 0\n0 {} 0 0 -1 1 1 100 100 100\nSingular\n",
            u32::from_le_bytes(*tag)
        );
        let mut singular_objects = Vec::new();
        read_scn(source.as_bytes(), &mut singular_objects).unwrap();
        let before = format!("{singular_objects:?}");
        let inspection = inspect(&bytes, &singular_objects, &[0]).unwrap();
        assert_eq!(format!("{singular_objects:?}"), before);
        let singular = &inspection.tiles[0];
        assert!(!singular.editable);
        assert_eq!(singular.code, Some("unsupported_transform"));
        assert_eq!(singular.reason, Some("singular"));
        assert!(singular.meshes.is_empty());
    }

    #[test]
    fn large_world_offsets_keep_a_rotated_tile_editable() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        // Stay inside the documented 100 km mesh coordinate bound while the
        // world magnitude reaches the f32 spacing band around 1e5 m.
        let objects = vec![tile_object(
            7,
            tag,
            [99_990.0, 2.0, 99_990.0],
            [0.0, 37.0, 0.0],
        )];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[7]).unwrap();
        assert_eq!(format!("{objects:?}"), before);

        let tile = &inspection.tiles[0];
        assert!(tile.editable);
        assert!(tile.require_editable().is_ok());
        assert_eq!(tile.code, None);
        assert_eq!(tile.meshes[0].vertices.len(), 4);
        for vertex in &tile.meshes[0].vertices {
            assert!(Vec3::from_array(vertex.world).is_finite());
            assert!(vertex.world[0].abs() > 90_000.0);
            assert!(vertex.world[2].abs() > 90_000.0);
            let back = tile.world_to_local(vertex.world).unwrap();
            let reprojected = tile.local_to_world(back).unwrap();
            for (axis, world) in vertex.world.iter().enumerate() {
                let tolerance = TERRAIN_WORLD_TOLERANCE_M
                    + TERRAIN_WORLD_RELATIVE_TOLERANCE * world.abs().max(reprojected[axis].abs());
                assert!((world - reprojected[axis]).abs() <= tolerance);
            }
        }
    }

    #[test]
    fn missing_meshes_are_distinct_from_native_layouts() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, b"NONE", [0.0; 3], [0.0; 3]),
            tile_object(1, b"\0\0\0\0", [0.0; 3], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        for tile in &inspection.tiles {
            assert!(!tile.editable);
            assert_eq!(tile.code, Some("unsupported_target"));
            assert_eq!(tile.reason, Some("missing_mesh"));
            assert!(tile.meshes.is_empty());
            let error = tile_error(tile);
            assert_eq!(error.code, "unsupported_target");
            assert_eq!(error.reason, Some("missing_mesh"));
        }
    }

    #[test]
    fn unresolvable_article_tags_are_structured_errors() {
        let broken = vec![
            NewPart::level(tags::BASE, vec![0; 8]),
            NewPart::level(tags::NAME, b"Broken\0".to_vec()),
        ];
        let bytes = crp(vec![broken], &[*b"tile"]);
        let objects = vec![tile_object(0, b"I001", [0.0; 3], [0.0; 3])];
        let error = terrain_error(inspect(&bytes, &objects, &[0]));
        assert_eq!(error.code, "unreadable_assets");
        assert!(error.message.contains("imported visual article tags"));
    }

    #[test]
    fn undecodable_native_layouts_stay_read_only_without_geometry() {
        let tag = b"NATV";
        let bytes = crp(vec![animated_native_article(tag)], &[*b"tile"]);
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[0]).unwrap();
        assert_eq!(format!("{objects:?}"), before);

        let tile = &inspection.tiles[0];
        assert!(!tile.editable);
        assert_eq!(tile.code, Some("unsupported_layout"));
        assert_eq!(tile.reason, Some("animated_article"));
        assert!(tile.meshes.is_empty());
        let error = tile_error(tile);
        assert_eq!(error.code, "unsupported_layout");
        assert_eq!(error.reason, Some("animated_article"));
    }

    #[test]
    fn invalid_requests_are_structured_without_side_effects() {
        let tag = b"I001";
        let bytes = crp(vec![imported_article(tag)], &[*b"tile"]);
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();

        let empty = terrain_error(inspect(&bytes, &objects, &[]));
        assert_eq!(empty.code, "invalid_request");
        let duplicate = terrain_error(inspect(&bytes, &objects, &[0, 0]));
        assert_eq!(duplicate.code, "duplicate_target");
        assert_eq!(duplicate.object_id, Some(0));
        let missing = terrain_error(inspect(&bytes, &objects, &[99]));
        assert_eq!(missing.code, "invalid_object");
        assert_eq!(missing.object_id, Some(99));

        let too_many: Vec<usize> = (0..=MAX_TERRAIN_TILES).collect();
        let limit = terrain_error(inspect(&bytes, &objects, &too_many));
        assert_eq!(limit.code, "limit_exceeded");
        assert_eq!(limit.limit, Some("tiles"));
        assert_eq!(limit.max, Some(MAX_TERRAIN_TILES as u64));
        assert_eq!(limit.found, Some((MAX_TERRAIN_TILES + 1) as u64));

        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);
    }

    #[test]
    fn seam_sets_apply_one_height_to_both_imported_tiles_and_survive_encoding() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert_eq!(inspection.seams.len(), 2);

        let seam_request = request(&[0, 1], vec![height(0, 0, 5, 1.25)]);
        let seam_plan = plan(&bytes, &objects, &seam_request).unwrap();
        assert!(seam_plan.changed);
        assert_eq!(seam_plan.moved_vertices, 2);
        assert_eq!(seam_plan.applied.len(), 1);
        assert_eq!(
            seam_plan.applied[0].vertices,
            vec![
                TerrainVertexRef {
                    object_id: 0,
                    mesh_id: 0,
                    vertex_id: 5,
                },
                TerrainVertexRef {
                    object_id: 1,
                    mesh_id: 0,
                    vertex_id: 3,
                },
            ]
        );

        for (object_id, vertex_id) in [(0, 5), (1, 3)] {
            let object = &objects[object_id];
            let source = inspected_vertex(&inspection, object_id, vertex_id);
            let expected = [source.world[0], 1.25, source.world[2]];
            let edited = edited_vertex(&seam_plan, object_id, vertex_id);
            assert!(world_points_match(
                expected,
                world_of(object, edited.position)
            ));
            let edit = seam_plan
                .meshes
                .iter()
                .find(|edit| edit.object_id == object_id)
                .unwrap();
            let points = encoded_world_points_for(&edit.edited, object, &bytes);
            assert_encoded_point(&points, expected);
        }
        for vertex_id in [0, 4, 7] {
            let source = inspected_vertex(&inspection, 0, vertex_id);
            let edited = edited_vertex(&seam_plan, 0, vertex_id);
            assert!(world_points_match(
                source.world,
                world_of(&objects[0], edited.position)
            ));
        }
        let unchanged = plan(
            &bytes,
            &objects,
            &request(&[0, 1], vec![height(0, 0, 5, 0.0)]),
        )
        .unwrap();
        assert!(!unchanged.changed);
        assert_eq!(unchanged.moved_vertices, 0);
        assert!(unchanged.meshes.is_empty());
        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);
    }

    #[test]
    fn rotated_tile_seams_stay_sealed_through_heights_normals_and_bounds() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        // The second tile is yaw-rotated by 90 degrees and sits above tile 0,
        // so its local right edge joins tile 0's top edge.
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [0.0, 0.0, 8.0], [0.0, 90.0, 0.0]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert_eq!(inspection.seams.len(), 2);
        let rotated = &inspection.tiles[1];
        assert_eq!(boundary(rotated, [2, 5]).status, BoundaryStatus::Seam);
        assert_eq!(boundary(rotated, [5, 8]).status, BoundaryStatus::Seam);

        let seam_request = request(&[0, 1], vec![height(0, 0, 7, 1.0)]);
        let seam_plan = plan(&bytes, &objects, &seam_request).unwrap();
        assert!(seam_plan.changed);
        assert_eq!(seam_plan.moved_vertices, 2);
        assert_eq!(
            seam_plan.applied[0].vertices,
            vec![
                TerrainVertexRef {
                    object_id: 0,
                    mesh_id: 0,
                    vertex_id: 7,
                },
                TerrainVertexRef {
                    object_id: 1,
                    mesh_id: 0,
                    vertex_id: 5,
                },
            ]
        );

        let joined = [2.0, 1.0, 4.0];
        let unchanged_corner = [4.0, 0.0, 4.0];
        for (object_id, vertex_id) in [(0, 7), (1, 5)] {
            let object = &objects[object_id];
            let edited = edited_vertex(&seam_plan, object_id, vertex_id);
            assert!(world_points_match(
                joined,
                world_of(object, edited.position)
            ));
            let edit = seam_plan
                .meshes
                .iter()
                .find(|edit| edit.object_id == object_id)
                .unwrap();
            let normal = edit.edited.normals[&vertex_id];
            assert!((normal.length() - 1.0).abs() < 1e-5);
            assert!(
                normal.y < 0.999,
                "a raised corner must tilt its vertex normal: {normal}"
            );
            let (geometry, points) = encoded_geometry_for(&edit.edited, object, &bytes);
            assert_encoded_point(&points, joined);
            assert_encoded_point(&points, unchanged_corner);
            for primitive in &geometry.primitives {
                assert_eq!(primitive.normals.len(), primitive.positions.len());
                assert_writer_sphere(&primitive.positions, primitive.sphere);
            }
            assert!(
                geometry
                    .primitives
                    .iter()
                    .any(|primitive| primitive.sphere[1] > 0.0 && primitive.sphere[3] > 2.0),
                "the raised tile must carry updated bounds"
            );
        }

        // Both decoded private articles still reproduce the seam endpoints, so
        // the rotated join survives the full edit cycle.
        let left = edited_world_pair(&seam_plan, &objects[0], 0, [7, 8]);
        let right = edited_world_pair(&seam_plan, &objects[1], 1, [5, 8]);
        assert_pairs_match(left, right);
    }

    #[test]
    fn three_tile_corner_junction_moves_every_copy_and_keeps_seams_sealed() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        // Tile 2 is rotated by 90 degrees and sits above tile 0. Its local
        // right edge meets tile 0's top edge, while tile 1's left edge meets
        // tile 0's right edge, so tile 0 vertex 8, tile 1 vertex 6 and tile 2
        // vertex 8 are three copies of the same world-position corner joined
        // by two non-overlapping seam edges.
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
            tile_object(2, tag, [0.0, 0.0, 8.0], [0.0, 90.0, 0.0]),
        ];
        let inspection = inspect(&bytes, &objects, &[0, 1, 2]).unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert_eq!(inspection.seams.len(), 4);
        assert_eq!(
            boundary(&inspection.tiles[0], [7, 8]).status,
            BoundaryStatus::Seam
        );
        assert_eq!(
            boundary(&inspection.tiles[0], [5, 8]).status,
            BoundaryStatus::Seam
        );
        assert_eq!(
            boundary(&inspection.tiles[1], [3, 6]).status,
            BoundaryStatus::Seam
        );
        assert_eq!(
            boundary(&inspection.tiles[2], [5, 8]).status,
            BoundaryStatus::Seam
        );

        let junction_request = request(&[0, 1, 2], vec![height(0, 0, 8, 1.25)]);
        let junction_plan = plan(&bytes, &objects, &junction_request).unwrap();
        assert!(junction_plan.changed);
        assert_eq!(junction_plan.moved_vertices, 3);
        assert_eq!(junction_plan.applied.len(), 1);
        assert_eq!(
            junction_plan.applied[0].vertices,
            vec![
                TerrainVertexRef {
                    object_id: 0,
                    mesh_id: 0,
                    vertex_id: 8,
                },
                TerrainVertexRef {
                    object_id: 1,
                    mesh_id: 0,
                    vertex_id: 6,
                },
                TerrainVertexRef {
                    object_id: 2,
                    mesh_id: 0,
                    vertex_id: 8,
                },
            ]
        );

        let expected = [4.0, 1.25, 4.0];
        for (object_id, vertex_id) in [(0, 8), (1, 6), (2, 8)] {
            let object = &objects[object_id];
            let edited = edited_vertex(&junction_plan, object_id, vertex_id);
            assert!(world_points_match(
                expected,
                world_of(object, edited.position)
            ));
            let edit = junction_plan
                .meshes
                .iter()
                .find(|edit| edit.object_id == object_id)
                .unwrap();
            let points = encoded_world_points_for(&edit.edited, object, &bytes);
            assert_encoded_point(&points, expected);
        }

        // The two seam edges meeting at the junction still pair their raised
        // endpoints on every tile.
        assert_pairs_match(
            edited_world_pair(&junction_plan, &objects[0], 0, [7, 8]),
            edited_world_pair(&junction_plan, &objects[2], 2, [5, 8]),
        );
        assert_pairs_match(
            edited_world_pair(&junction_plan, &objects[0], 0, [5, 8]),
            edited_world_pair(&junction_plan, &objects[1], 1, [3, 6]),
        );
    }

    #[test]
    fn multi_material_and_crease_identities_verify_against_the_writer_normals() {
        let tag = b"I001";
        let bytes = crp(vec![multi_material_article(tag)], &[*b"tile", *b"rock"]);
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let inspection = inspect(&bytes, &objects, &[0]).unwrap();
        assert!(inspection.tiles[0].editable);
        assert!(inspection.require_unambiguous().is_ok());

        let center = &inspection.tiles[0].meshes[0].vertices[0];
        assert_eq!(center.vertex_id, 0);
        assert!(!center.boundary);
        assert_eq!(center.world, [2.0, 0.0, 2.0]);

        let plan = plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 0, 0, 1.25)]),
        )
        .unwrap();
        assert!(plan.changed);
        assert_eq!(plan.moved_vertices, 1);
        let edit = &plan.meshes[0].edited;

        // The writer keeps one whole-mesh aggregate per source identity: the
        // fan centre is shared by two material primitives, while the two crease
        // copies at (14, 0, 0) keep separate normals.
        let (geometry, points) = encoded_geometry_for(edit, &objects[0], &bytes);
        assert_encoded_point(&points, [2.0, 1.25, 2.0]);
        assert_eq!(geometry.primitives.len(), 2);
        assert_eq!(edit.normals.len(), 12);
        let crease_left = edit.normals[&6];
        let crease_copy = edit.normals[&9];
        assert!(crease_left.distance(crease_copy) > 1e-3);
        assert_eq!(
            edit.mesh.vertices[6].position,
            edit.mesh.vertices[9].position
        );

        let identities = mesh_edit::packed_source_positions(edit).unwrap();
        assert_eq!(identities.len(), geometry.primitives.len());
        // The old check recomputed each primitive's own normal subset, so this
        // shared identity would have been rejected: one material sees only
        // three of the four fan triangles. The writer's whole-mesh value is the
        // only correct expectation.
        let mut subset_differs = false;
        for (primitive_index, (primitive, ids)) in
            geometry.primitives.iter().zip(&identities).enumerate()
        {
            let mut sum = Vec3::ZERO;
            for triangle in primitive_corners(edit, primitive_index, primitive)
                .unwrap()
                .as_chunks::<3>()
                .0
            {
                if triangle.iter().all(|&index| ids[index] != 0) {
                    continue;
                }
                let [a, b, c] = triangle.map(|index| Vec3::from_array(primitive.positions[index]));
                sum += (c - a).cross(b - a);
            }
            let subset = sum.normalize_or_zero();
            if subset.distance(edit.normals[&0]) > 1e-5 {
                subset_differs = true;
            }
        }
        assert!(
            subset_differs,
            "the fixture must exercise a shared identity whose per-primitive subset differs from the writer's aggregate"
        );

        let mut encoded_at_center = Vec::new();
        for (primitive, ids) in geometry.primitives.iter().zip(&identities) {
            assert_eq!(primitive.normals.len(), primitive.positions.len());
            assert_eq!(ids.len(), primitive.positions.len());
            assert_writer_sphere(&primitive.positions, primitive.sphere);
            for (index, &vertex_id) in ids.iter().enumerate() {
                let encoded = Vec3::from_array(primitive.normals[index]);
                assert!(
                    encoded.distance(edit.normals[&vertex_id]) <= 1e-5,
                    "primitive normal {index} for identity {vertex_id} is {encoded}, writer needs {}",
                    edit.normals[&vertex_id]
                );
                if vertex_id == 0 {
                    encoded_at_center.push(encoded);
                }
                if vertex_id == 6 || vertex_id == 9 {
                    let expected = edit.normals[&vertex_id];
                    assert!(
                        encoded.distance(expected) <= 1e-5,
                        "crease copy {vertex_id} lost its distinct normal"
                    );
                }
            }
        }
        assert_eq!(encoded_at_center.len(), 2);
        for encoded in encoded_at_center {
            assert!(encoded.distance(edit.normals[&0]) <= 1e-5);
        }

        // The crease copies stay byte-distinct in the packed article instead of
        // collapsing to one position-keyed vertex.
        let coincident: Vec<&[f32; 3]> = geometry
            .primitives
            .iter()
            .flat_map(|primitive| primitive.positions.iter())
            .filter(|position| position[0] == 14.0 && position[1] == 0.0 && position[2] == 0.0)
            .collect();
        assert_eq!(coincident.len(), 2);
        verify_encoded_normals_and_bounds(edit, &geometry).unwrap();
    }

    #[test]
    fn tampered_encoded_terrain_normal_is_still_rejected() {
        let tag = b"I001";
        let bytes = crp(vec![multi_material_article(tag)], &[*b"tile", *b"rock"]);
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let plan = plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 0, 0, 1.25)]),
        )
        .unwrap();
        let edit = &plan.meshes[0].edited;
        let (geometry, _) = encoded_geometry_for(edit, &objects[0], &bytes);
        let identities = mesh_edit::packed_source_positions(edit).unwrap();

        let center_index = identities[0]
            .iter()
            .position(|&vertex_id| vertex_id == 0)
            .expect("the fan centre is packed in the first material");
        let normal = geometry.primitives[0].normals[center_index];
        for tampered in [normal.map(|value| -value), normal.map(|value| value * 0.5)] {
            let mut geometry = geometry.clone();
            geometry.primitives[0].normals[center_index] = tampered;
            let error = verify_encoded_normals_and_bounds(edit, &geometry)
                .unwrap_err()
                .downcast::<TerrainError>()
                .unwrap();
            assert_eq!(error.code, "verification_failed");
            assert_eq!(error.reason, Some("verification_failed"));
            assert!(error.message.contains("normal"), "{}", error.message);
        }
    }

    #[test]
    fn incomplete_neighbors_reject_without_partial_application() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
            tile_object(2, tag, [100.0, 0.0, 0.0], [0.0; 3]),
        ];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();

        let isolated = request(&[0], vec![height(0, 0, 5, 1.0)]);
        let error = plan_error(plan(&bytes, &objects, &isolated));
        assert_eq!(error.code, "incomplete_neighbor");
        assert_eq!(error.reason, Some("incomplete_neighbor"));
        assert_eq!(error.object_id, Some(0));
        assert_eq!(error.vertex_id, Some(5));

        let mixed = request(&[0, 1, 2], vec![height(0, 0, 5, 1.0), height(2, 0, 5, 2.0)]);
        let error = plan_error(plan(&bytes, &objects, &mixed));
        assert_eq!(error.code, "incomplete_neighbor");
        assert_eq!(error.reason, Some("incomplete_neighbor"));
        assert_eq!(error.object_id, Some(2));
        assert_eq!(error.vertex_id, Some(5));

        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);
    }

    #[test]
    fn protected_neighbor_vertices_reject_height_application() {
        let imported_tag = b"I001";
        let native_tag = b"NATV";
        let bytes = crp(
            vec![
                imported_grid_article(imported_tag),
                native_grid_article(native_tag),
            ],
            &[*b"tile"],
        );
        let objects = vec![
            tile_object(0, imported_tag, [0.0; 3], [0.0; 3]),
            tile_object(1, native_tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();
        let inspection = inspect(&bytes, &objects, &[0, 1]).unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert!(inspection.seams.is_empty());
        let imported = &inspection.tiles[0];
        let native = &inspection.tiles[1];
        assert!(imported.editable);
        assert!(!native.editable);
        assert_eq!(native.code, Some("unsupported_target"));
        assert_eq!(native.reason, Some("native_layout"));
        assert_eq!(
            imported.meshes[0]
                .boundaries
                .iter()
                .filter(|boundary| boundary.status == BoundaryStatus::Protected)
                .count(),
            2
        );
        let protected = imported.meshes[0]
            .vertices
            .iter()
            .find(|vertex| vertex.vertex_id == 5)
            .unwrap();
        assert!(!protected.editable);
        assert_eq!(protected.protection, Some("protected_neighbor"));

        let error = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0, 1], vec![height(0, 0, 5, 1.0)]),
        ));
        assert_eq!(error.code, "protected_target");
        assert_eq!(error.reason, Some("protected_neighbor"));
        assert_eq!(error.object_id, Some(0));
        assert_eq!(error.vertex_id, Some(5));

        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);
    }

    #[test]
    fn singular_placement_heights_are_rejected_by_the_inspection_contract() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        let source = format!(
            "GEOM_ELEMENT 5\n0 0 0\n0 0 0 0 0 0 0 0 0\n0 {} 0 0 -1 1 1 100 100 100\nSingular terrain\n",
            u32::from_le_bytes(*tag)
        );
        let mut objects = Vec::new();
        read_scn(source.as_bytes(), &mut objects).unwrap();
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[0]).unwrap();
        assert_eq!(inspection.tiles[0].reason, Some("singular"));

        let error = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 0, 0, 1.0)]),
        ));
        assert_eq!(error.code, "unsupported_transform");
        assert_eq!(error.reason, Some("singular"));
        assert_eq!(error.object_id, Some(0));
        assert_eq!(format!("{objects:?}"), before);
    }

    #[test]
    fn malformed_heights_are_structured_without_side_effects() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();

        for (world_y, reason) in [
            (f32::NAN, "non_finite"),
            (f32::INFINITY, "non_finite"),
            (f32::NEG_INFINITY, "non_finite"),
        ] {
            let error = plan_error(plan(
                &bytes,
                &objects,
                &request(&[0], vec![height(0, 0, 5, world_y)]),
            ));
            assert_eq!(error.code, "invalid_height");
            assert_eq!(error.reason, Some(reason));
            assert_eq!(error.object_id, Some(0));
            assert_eq!(error.vertex_id, Some(5));
        }
        for world_y in [MAX_MESH_COORDINATE + 1.0, -MAX_MESH_COORDINATE - 1.0] {
            let error = plan_error(plan(
                &bytes,
                &objects,
                &request(&[0], vec![height(0, 0, 5, world_y)]),
            ));
            assert_eq!(error.code, "invalid_height");
            assert_eq!(error.reason, Some("out_of_bounds"));
            assert_eq!(error.vertex_id, Some(5));
        }

        let empty = plan_error(plan(&bytes, &objects, &request(&[0], Vec::new())));
        assert_eq!(empty.code, "invalid_request");
        let empty_selection = plan_error(plan(
            &bytes,
            &objects,
            &request(&[], vec![height(0, 0, 5, 1.0)]),
        ));
        assert_eq!(empty_selection.code, "invalid_request");
        let duplicate_selection = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0, 0], vec![height(0, 0, 5, 1.0)]),
        ));
        assert_eq!(duplicate_selection.code, "duplicate_target");

        let unknown_mesh = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 9, 0, 1.0)]),
        ));
        assert_eq!(unknown_mesh.code, "invalid_reference");
        assert_eq!(unknown_mesh.reason, Some("mesh_id"));
        let unknown_vertex = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 0, 999, 1.0)]),
        ));
        assert_eq!(unknown_vertex.code, "invalid_reference");
        assert_eq!(unknown_vertex.reason, Some("vertex_id"));
        let unselected = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(1, 0, 3, 1.0)]),
        ));
        assert_eq!(unselected.code, "unselected_target");
        assert_eq!(unselected.reason, Some("object_id"));

        let too_many: Vec<TerrainHeightAssignment> = (0..=MAX_TERRAIN_HEIGHTS)
            .map(|_| height(0, 0, 4, 1.0))
            .collect();
        let limit = plan_error(plan(&bytes, &objects, &request(&[0], too_many)));
        assert_eq!(limit.code, "limit_exceeded");
        assert_eq!(limit.limit, Some("heights"));
        assert_eq!(limit.max, Some(MAX_TERRAIN_HEIGHTS as u64));
        assert_eq!(limit.found, Some((MAX_TERRAIN_HEIGHTS + 1) as u64));

        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);

        let high_objects = vec![tile_object(0, tag, [0.0, 99_990.0, 0.0], [0.0; 3])];
        let high_before = format!("{high_objects:?}");
        let local = plan_error(plan(
            &bytes,
            &high_objects,
            &request(&[0], vec![height(0, 0, 4, -50_000.0)]),
        ));
        assert_eq!(local.code, "invalid_height");
        assert_eq!(local.reason, Some("local_out_of_bounds"));
        assert_eq!(local.vertex_id, Some(4));
        assert_eq!(format!("{high_objects:?}"), high_before);
    }

    #[test]
    fn conflicting_targets_reject_without_side_effects() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        let objects = vec![
            tile_object(0, tag, [0.0; 3], [0.0; 3]),
            tile_object(1, tag, [4.0, 0.0, 0.0], [0.0; 3]),
        ];
        let before_objects = format!("{objects:?}");
        let before_bytes = bytes.clone();

        let same_vertex = request(&[0, 1], vec![height(0, 0, 4, 1.0), height(0, 0, 4, 2.0)]);
        let error = plan_error(plan(&bytes, &objects, &same_vertex));
        assert_eq!(error.code, "conflicting_height");
        assert_eq!(error.reason, Some("conflicting_height"));
        assert_eq!(error.object_id, Some(0));
        assert_eq!(error.vertex_id, Some(4));
        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);

        let same_seam = request(&[0, 1], vec![height(0, 0, 5, 1.0), height(1, 0, 3, 2.0)]);
        let error = plan_error(plan(&bytes, &objects, &same_seam));
        assert_eq!(error.code, "conflicting_height");
        assert_eq!(error.reason, Some("conflicting_height"));
        assert_eq!(error.object_id, Some(1));
        assert_eq!(error.vertex_id, Some(3));
        assert_eq!(bytes, before_bytes);
        assert_eq!(format!("{objects:?}"), before_objects);

        let compatible_seam = request(&[0, 1], vec![height(0, 0, 5, 1.5), height(1, 0, 3, 1.5)]);
        let compatible_plan = plan(&bytes, &objects, &compatible_seam).unwrap();
        assert!(compatible_plan.changed);
        assert_eq!(compatible_plan.moved_vertices, 2);
        assert_eq!(compatible_plan.applied.len(), 1);

        let compatible_vertex = request(&[0, 1], vec![height(0, 0, 4, 1.5), height(0, 0, 4, 1.5)]);
        let compatible_plan = plan(&bytes, &objects, &compatible_vertex).unwrap();
        assert!(compatible_plan.changed);
        assert_eq!(compatible_plan.moved_vertices, 1);
        assert_eq!(compatible_plan.applied.len(), 1);
    }

    #[test]
    fn far_coordinate_seams_respect_the_documented_tolerance() {
        let tag = b"I001";
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);

        let paired = vec![
            tile_object(0, tag, [99_990.0, 0.0, 99_990.0], [0.0; 3]),
            tile_object(1, tag, [99_994.05, 0.0, 99_990.0], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &paired, &[0, 1]).unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert!(!inspection.seams.is_empty());
        let paired_plan = plan(
            &bytes,
            &paired,
            &request(&[0, 1], vec![height(0, 0, 5, 0.5)]),
        )
        .unwrap();
        assert_eq!(paired_plan.moved_vertices, 2);
        for (object_id, vertex_id) in [(0, 5), (1, 3)] {
            let source = inspected_vertex(&inspection, object_id, vertex_id);
            let expected = [source.world[0], 0.5, source.world[2]];
            let edited = edited_vertex(&paired_plan, object_id, vertex_id);
            assert!(world_points_match(
                expected,
                world_of(&paired[object_id], edited.position)
            ));
            let edit = paired_plan
                .meshes
                .iter()
                .find(|edit| edit.object_id == object_id)
                .unwrap();
            let points = encoded_world_points_for(&edit.edited, &paired[object_id], &bytes);
            assert_encoded_point(&points, expected);
        }
        // Re-projecting an unchanged far height must stay a true no-op.
        let unchanged = plan(
            &bytes,
            &paired,
            &request(&[0, 1], vec![height(0, 0, 5, 0.0)]),
        )
        .unwrap();
        assert!(!unchanged.changed);
        assert_eq!(unchanged.moved_vertices, 0);
        assert!(unchanged.meshes.is_empty());

        let clustered = vec![
            tile_object(0, tag, [99_990.0, 0.0, 99_990.0], [0.0; 3]),
            tile_object(1, tag, [99_994.05, 0.0, 99_990.0], [0.0; 3]),
            tile_object(2, tag, [99_994.13, 0.0, 99_990.0], [0.0; 3]),
        ];
        let before = format!("{clustered:?}");
        let error = plan_error(plan(
            &bytes,
            &clustered,
            &request(&[0, 1, 2], vec![height(0, 0, 5, 0.5)]),
        ));
        assert_eq!(error.code, "ambiguous_adjacency");
        assert_eq!(error.reason, Some("ambiguous_adjacency"));
        assert_eq!(format!("{clustered:?}"), before);

        let separated = vec![
            tile_object(0, tag, [99_990.0, 0.0, 99_990.0], [0.0; 3]),
            tile_object(1, tag, [99_994.3, 0.0, 99_990.0], [0.0; 3]),
        ];
        let inspection = inspect(&bytes, &separated, &[0, 1]).unwrap();
        assert!(inspection.seams.is_empty());
        let error = plan_error(plan(
            &bytes,
            &separated,
            &request(&[0, 1], vec![height(0, 0, 5, 0.5)]),
        ));
        assert_eq!(error.code, "incomplete_neighbor");
    }

    #[test]
    fn degenerate_boundary_edges_reject_the_whole_tile() {
        let tag = b"I001";
        // A world-coincident boundary edge collapses a triangle first, so the
        // fail-closed path is the zero-area rejection. The non-manifold case
        // pins the other boundary validation that must reject the whole tile.
        for (primitive, reason) in [
            (degenerate_primitive(), "degenerate_triangle"),
            (non_manifold_primitive(), "non_manifold"),
        ] {
            let bytes = crp(
                vec![library_parts(IMPORTED_FLAGS, tag, &[primitive])],
                &[*b"tile"],
            );
            let before_bytes = bytes.clone();
            let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
            let before = format!("{objects:?}");
            let inspection = inspect(&bytes, &objects, &[0]).unwrap();
            let tile = &inspection.tiles[0];
            assert!(!tile.editable);
            assert_eq!(tile.code, Some("unsupported_layout"));
            assert_eq!(tile.reason, Some(reason));
            assert!(tile.meshes.is_empty());
            assert!(tile.local_to_world([0.0; 3]).is_none());
            let error = tile_error(tile);
            assert_eq!(error.code, "unsupported_layout");
            assert_eq!(error.reason, Some(reason));

            let error = plan_error(plan(
                &bytes,
                &objects,
                &request(&[0], vec![height(0, 0, 0, 1.0)]),
            ));
            assert_eq!(error.code, "unsupported_layout");
            assert_eq!(error.reason, Some(reason));
            assert_eq!(bytes, before_bytes);
            assert_eq!(format!("{objects:?}"), before);
        }
    }

    #[test]
    fn reflected_and_non_finite_placements_are_rejected_by_inspection_checks() {
        let tag = b"I001";
        let tag_number = u32::from_le_bytes(*tag);
        let bytes = crp(vec![imported_grid_article(tag)], &[*b"tile"]);
        for (source, reason) in [
            (
                format!(
                    "GEOM_ELEMENT 5\n0 0 0\n-1 0 0 0 1 0 0 0 1\n0 {tag_number} 0 0 -1 1 1 100 100 100\nReflected terrain\n"
                ),
                "reflected",
            ),
            (
                format!(
                    "GEOM_ELEMENT 5\nNaN 0 0\n1 0 0 0 1 0 0 0 1\n0 {tag_number} 0 0 -1 1 1 100 100 100\nNonfinite terrain\n"
                ),
                "non_finite",
            ),
        ] {
            let mut objects = Vec::new();
            read_scn(source.as_bytes(), &mut objects).unwrap();
            assert_eq!(objects.len(), 1);
            let before = format!("{objects:?}");
            let inspection = inspect(&bytes, &objects, &[0]).unwrap();
            let tile = &inspection.tiles[0];
            assert!(!tile.editable);
            assert_eq!(tile.code, Some("unsupported_transform"));
            assert_eq!(tile.reason, Some(reason));
            assert!(tile.meshes.is_empty());

            let error = plan_error(plan(
                &bytes,
                &objects,
                &request(&[0], vec![height(0, 0, 0, 1.0)]),
            ));
            assert_eq!(error.code, "unsupported_transform");
            assert_eq!(error.reason, Some(reason));
            assert_eq!(format!("{objects:?}"), before);
        }
    }

    #[test]
    fn physics_articles_map_to_protected_targets() {
        let tag = b"I001";
        let bytes = crp(
            vec![library_parts(0, tag, &[tile_primitive()])],
            &[*b"tile"],
        );
        let objects = vec![tile_object(0, tag, [0.0; 3], [0.0; 3])];
        let before = format!("{objects:?}");
        let inspection = inspect(&bytes, &objects, &[0]).unwrap();
        let tile = &inspection.tiles[0];
        assert!(!tile.editable);
        assert_eq!(tile.code, Some("protected_target"));
        assert_eq!(tile.reason, Some("physics_article"));
        assert_ne!(tile.reason, Some("native_layout"));
        assert_ne!(tile.reason, Some("missing_mesh"));
        assert!(tile.meshes.is_empty());
        let error = tile_error(tile);
        assert_eq!(error.code, "protected_target");
        assert_eq!(error.reason, Some("physics_article"));

        let error = plan_error(plan(
            &bytes,
            &objects,
            &request(&[0], vec![height(0, 0, 0, 1.0)]),
        ));
        assert_eq!(error.code, "protected_target");
        assert_eq!(error.reason, Some("physics_article"));
        assert_eq!(format!("{objects:?}"), before);
    }
}
