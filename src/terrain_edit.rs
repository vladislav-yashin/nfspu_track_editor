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
//! Seam-set construction and height application are intentionally left to the
//! next task.

use crate::{
    crp_export::imported_asset_tags,
    mesh_edit::{self, DecodedMesh, MeshError, MeshVertex},
    objects::{MeshKey, Object},
};
use anyhow::Result;
use glam::{DMat4, DVec3, Vec3};
use nfs_formats::crp::Crp;
use serde::Serialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// Largest number of explicitly selected tiles accepted by one inspection.
/// Vertex pages are bounded separately by the `edit_terrain` tool.
pub const MAX_TERRAIN_TILES: usize = 256;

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
                format!("{limit} count {found} exceeds the {max}-tile terrain limit"),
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
    /// Whether a later height edit may move this position.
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
        MeshKey::Retired => {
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
        crp_export::{NewPart, floats, primitive_parts, sort_parts, write_circuit},
        objects::{ObjectScale, ObjectTransform, Transform, read_scn},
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
        let level = textures
            .iter()
            .enumerate()
            .map(|(index, texture)| {
                NewPart::part(
                    tags::MT,
                    u16::try_from(index).unwrap(),
                    1,
                    material_data(texture),
                )
            })
            .collect();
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
}
