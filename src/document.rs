use anyhow::{Context, Result, ensure};
use nfs_formats::scn::{ElementKind, Scene};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

use crate::{
    circuit_gameplay::{PrimitiveSurfaceAssignment, SurfaceAssignment, SurfaceEntry},
    collision_edges::{self, CollisionEdges},
    collision_probe, environment,
    file_transaction::{self, PendingWrite},
    import::TrackFiles,
    mesh_edit::{self, MeshOperation, PrivateMaterialRecord, PrivateMeshAsset},
    object_import::{self, Asset, Bindings, Prepared},
    objects::{LibraryAsset, MeshKey, Object, ObjectScale, ObjectTransform, ScaleError, Transform},
    stream_binding::SourceBindings,
    surface_material::{self, SurfaceMaterialRecord, SurfaceTarget, SurfaceUvEdit, UvEdit},
    terrain_edit,
    textures::{Replacements, TextureCatalog, TexturePixels, TexturePreview, TextureState},
    track_geometry,
    track_loader::InstalledPackage,
};
use glam::Vec3;
use nfs_formats::crp::{Base, Crp, tags};
#[cfg(test)]
use nfs_physics::collision::TriangleGrid;

#[path = "document_circuit_update.rs"]
pub(crate) mod circuit_update;
#[path = "document_gameplay.rs"]
mod gameplay;
#[path = "document_native_save.rs"]
mod native_save;

pub type Position = [f32; 3];

#[derive(Clone, Debug, Serialize)]
pub struct Camera {
    pub id: usize,
    pub name: String,
    pub position: Position,
    #[serde(skip)]
    original: Position,
    #[serde(skip)]
    tokens: [Range<usize>; 3],
}

#[derive(Debug)]
struct Move {
    id: usize,
    before: Position,
    after: Position,
}

enum Edit {
    Camera(Move),
    IntroCamera {
        before: Arc<BTreeMap<usize, Vec<u8>>>,
        after: Arc<BTreeMap<usize, Vec<u8>>>,
    },
    Environment {
        before: environment::State,
        after: environment::State,
    },
    Edges(collision_edges::EdgeEdit),
    Compound(Vec<Edit>),
    Sky {
        before: crate::sky::Selection,
        after: crate::sky::Selection,
    },
    Gameplay {
        before: Arc<gameplay::GameplayEdits>,
        after: Arc<gameplay::GameplayEdits>,
    },
    CircuitRoad {
        before: Box<circuit_update::RoadState>,
        after: Box<circuit_update::RoadState>,
    },
    Object {
        id: usize,
        before: Option<ObjectTransform>,
        after: Option<ObjectTransform>,
    },
    Texture {
        index: usize,
        before: Option<Arc<TexturePixels>>,
        after: Option<Arc<TexturePixels>>,
    },
    /// Import history. Must never be produced by a working state: working
    /// copies intentionally hold no texture catalogue (`textures: None`), and
    /// applying this edit requires it. Imports are outside the batch allowlist.
    Import {
        assets: Vec<Arc<Asset>>,
        first_texture: usize,
        first_placement: usize,
    },
    GroupTransform {
        members: Vec<GroupMemberEdit>,
    },
    GroundSnap(Vec<GroupMemberEdit>),
    Clone {
        placements: Vec<(usize, ObjectTransform)>,
    },
    /// One private asset edit with its copy-on-write version.
    ///
    /// A mesh edit changes geometry; a surface edit changes material bindings
    /// or corner UVs. `before` and `after` carry both the SCN binding and the
    /// exact asset value, so undo restores the original article identity and
    /// redo restores the modified article. A version is only dropped once no
    /// placement record can be revived onto its tag.
    Mesh {
        object_id: usize,
        before: MeshBinding,
        after: MeshBinding,
    },
}

/// One side of a private-asset history entry: the placement's SCN source and
/// the private asset version active under that tag, if this edit introduced
/// one.
#[derive(Clone)]
struct MeshBinding {
    source: MeshKey,
    asset: Option<Arc<PrivateMeshAsset>>,
}

#[derive(Debug)]
struct GroupMemberEdit {
    id: usize,
    before: ObjectTransform,
    after: ObjectTransform,
}

pub enum ObjectEdit {
    Move(Position),
    Rotate(Position),
    Delete,
}

#[derive(Debug, Serialize)]
pub struct ObjectEditResult<'a> {
    pub revision: u64,
    pub object: Option<&'a Object>,
    pub changed: bool,
}

#[derive(Debug, Serialize)]
pub struct ObjectPlacement {
    pub object_id: usize,
    pub position: Position,
    pub rotation_degrees: Position,
    pub scale: Position,
}

/// Result of one undoable transform edit over every affected live member.
#[derive(Debug, Serialize)]
pub struct TransformEditResult {
    pub revision: u64,
    pub changed: bool,
    pub object_ids: Vec<usize>,
    pub placements: Vec<ObjectPlacement>,
}

#[derive(Debug, Serialize)]
pub struct CloneResult {
    pub revision: u64,
    pub object_ids: Vec<usize>,
    pub changed: bool,
    pub model_group: Option<usize>,
    pub placements: Vec<ObjectPlacement>,
}

#[derive(Debug, Serialize)]
pub struct SnapResult {
    pub revision: u64,
    pub changed: bool,
    pub object_ids: Vec<usize>,
    pub placements: Vec<ObjectPlacement>,
    pub contact_height: f32,
    pub surface_type: u32,
    pub article_id: Option<usize>,
    pub primitive_id: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapError {
    Unsupported,
    NoSurface,
    NoBounds,
    UnsupportedNumericalConfiguration,
}

impl std::fmt::Display for SnapError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unsupported => "Only forward scene placements can snap to ground",
            Self::NoSurface => "No drivable collision surface lies at or below the object pivot",
            Self::NoBounds => "The object group has no drawable bounds",
            Self::UnsupportedNumericalConfiguration => {
                "Unsupported numerical configuration: the proposed ground contact cannot be represented by a stable rigid f32 placement"
            }
        })
    }
}

impl std::error::Error for SnapError {}

/// Height change at or below this many metres counts as resting already.
pub(crate) const SNAP_EPSILON: f32 = 1e-4;

/// Largest absolute Y coordinate ground snapping accepts.
///
/// Within this inclusive range an `f32` ULP is small enough for one common
/// rounded offset to preserve rigid member separations and an exact repeated
/// contact. Beyond it the contract rejects the configuration instead of
/// approximating the placement.
pub(crate) const SNAP_COORDINATE_LIMIT: f32 = 256.0;

/// Largest absolute X or Z coordinate ground snapping accepts for the target
/// pivot.
///
/// The snap query is restricted to the collision triangles that cover the
/// pivot's plan, so its work is bounded by the local geometry rather than the
/// full scene extent. This limit keeps the query coordinates themselves inside
/// the editor's supported collision-probe range; a placement beyond it is
/// rejected as an unsupported numerical configuration instead of running a
/// query from an unbounded position.
pub(crate) const SNAP_HORIZONTAL_LIMIT: f32 = 100_000.0;

/// Rejects a non-finite Y or one outside the supported snapping range.
fn ensure_snap_range(y: f32) -> Result<()> {
    ensure!(
        y.is_finite() && y.abs() <= SNAP_COORDINATE_LIMIT,
        SnapError::UnsupportedNumericalConfiguration
    );
    Ok(())
}

/// Rejects a target placement whose XZ coordinates cannot bound a local query.
fn ensure_snap_horizontal(position: Position) -> Result<()> {
    ensure!(
        position[0].is_finite()
            && position[2].is_finite()
            && position[0].abs() <= SNAP_HORIZONTAL_LIMIT
            && position[2].abs() <= SNAP_HORIZONTAL_LIMIT,
        SnapError::UnsupportedNumericalConfiguration
    );
    Ok(())
}

/// Smallest finite `f32` offset at or above `value`.
///
/// Snapping rounds the common offset up so the translated target pivot does not
/// fall one ULP below the contact, where a strict at-or-below query would lose
/// the patch. Values outside the finite `f32` range return `None`.
fn snap_offset_up(value: f64) -> Option<f32> {
    let nearest = value as f32;
    if !nearest.is_finite() {
        return None;
    }
    let offset = if f64::from(nearest) < value {
        nearest.next_up()
    } else {
        nearest
    };
    offset.is_finite().then_some(offset)
}

/// Rejects a group whose members did not all realize the common offset.
///
/// Differences are formed in `f64` from the exact rounded `f32` placements so
/// the comparison itself cannot erase a small member displacement. This guard
/// is independent of the pairwise separation check: a stalled member can be
/// hidden by coordinates whose separation error cancels, and a group can move
/// as a whole by a common wrong delta that still preserves separations.
fn ensure_realized_member_offset(before: &[f32], after: &[f32], offset: f32) -> Result<()> {
    ensure!(
        before.len() == after.len(),
        SnapError::UnsupportedNumericalConfiguration
    );
    let epsilon = f64::from(SNAP_EPSILON);
    let requested = f64::from(offset);
    for (&before, &after) in before.iter().zip(after) {
        let realized = f64::from(after) - f64::from(before);
        ensure!(
            (realized - requested).abs() <= epsilon,
            SnapError::UnsupportedNumericalConfiguration
        );
    }
    Ok(())
}

/// Rejects a group whose pairwise member-Y separations changed.
///
/// This check is independent of realized displacement: every member can move
/// by a common wrong delta with exact separations, or every realized
/// displacement can pass while a pair drifts. `f64` differences of the rounded
/// `f32` positions stay exact across the supported snapping range.
fn ensure_member_separation(before: &[f32], after: &[f32]) -> Result<()> {
    ensure!(
        before.len() == after.len(),
        SnapError::UnsupportedNumericalConfiguration
    );
    let epsilon = f64::from(SNAP_EPSILON);
    for (left, (&before_left, &after_left)) in before.iter().zip(after).enumerate() {
        for (&before_right, &after_right) in before.iter().zip(after).take(left) {
            let before_gap = f64::from(before_left) - f64::from(before_right);
            let after_gap = f64::from(after_left) - f64::from(after_right);
            ensure!(
                (after_gap - before_gap).abs() <= epsilon,
                SnapError::UnsupportedNumericalConfiguration
            );
        }
    }
    Ok(())
}

/// The result of one object operation in a working state.
#[derive(Debug)]
pub(crate) struct ObjectStep {
    pub(crate) changed: bool,
    pub(crate) object: Option<Object>,
}

/// A mutable copy of the document used to prepare a sequence of edits without
/// touching the document, its revision, history stacks, selection or dirty
/// state. Each prepared edit is replayed on the copy so later operations
/// validate against the effects of earlier ones.
///
/// Do not use the copy to answer dirty-state or save questions:
/// [`Document::has_unsaved_changes`] and the other save queries are invalid on
/// a working copy because its saved baselines, texture catalogue and import
/// records are intentionally absent. Its per-step revisions are also the
/// starting revision, because only `Document::commit` bumps revisions.
pub(crate) struct WorkingState {
    document: Document,
    edits: Vec<Edit>,
}

/// Reversible edits collected from a working state. Committing them records
/// one compound history entry that is applied forward and undone in reverse.
pub(crate) struct PreparedBatch {
    edits: Vec<Edit>,
}

struct PreparedCameraMove {
    edit: Option<Edit>,
    position: Position,
    changed: bool,
}

struct PreparedObjectEdit {
    edit: Option<Edit>,
    changed: bool,
}

struct PreparedEdges {
    edit: collision_edges::EdgeEdit,
    affected: Vec<usize>,
    changed: bool,
}

/// One validated surface article waiting to become a private asset version.
struct SurfaceArticle<'a> {
    mesh: &'a mesh_edit::DecodedMesh,
    geometry: nfs_formats::crp::ArticleGeometry,
    records: &'a [SurfaceMaterialRecord],
}

#[derive(Serialize)]
pub struct TextureEditResult<'a> {
    pub revision: u64,
    pub texture: TextureState<'a>,
    pub changed: bool,
}

pub struct Document {
    id: Uuid,
    revision: u64,
    pub selected: Option<usize>,
    pub selected_object_id: Option<usize>,
    /// Dense edge selection. It is transient editor state, but topology edits
    /// record its before and after values so undo and redo remap it together
    /// with the records.
    pub selected_edge: Option<usize>,
    objects_mode: bool,
    pub cameras: Vec<Camera>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    installation: PathBuf,
    files: TrackFiles,
    original: Vec<u8>,
    objects: Vec<Object>,
    assets: Vec<LibraryAsset>,
    imports: Vec<Arc<Asset>>,
    saved_imports: Vec<Arc<Asset>>,
    import_generation: u64,
    /// Active private copy-on-write mesh assets, keyed by the SCN tag that
    /// retargeted placements use. Only the document's edit history inserts or
    /// removes entries, so undo and redo never orphan a version.
    mesh_assets: BTreeMap<u32, Arc<PrivateMeshAsset>>,
    saved_mesh_assets: BTreeMap<u32, Arc<PrivateMeshAsset>>,
    object_scene: Option<Vec<u8>>,
    track_geometry: Vec<u8>,
    circuit_road: Option<Arc<circuit_update::CircuitRoad>>,
    circuit_road_generation: u64,
    pub edges: Option<CollisionEdges>,
    gameplay: Arc<gameplay::GameplayEdits>,
    sky: crate::sky::Selection,
    intro_cameras: Arc<BTreeMap<usize, Vec<u8>>>,
    knockable: std::sync::OnceLock<std::result::Result<Arc<crate::knockable::Prefab>, String>>,
    knockable_shape: std::sync::OnceLock<std::result::Result<crate::knockable::ConeShape, String>>,
    environment: Result<environment::State, String>,
    saved_cameras: Option<Saved<Vec<Position>>>,
    saved_scene: Option<Saved<Vec<Option<ObjectTransform>>>>,
    saved_geometry: Option<Saved<BTreeMap<usize, Option<ObjectTransform>>>>,
    saved_native_road: BTreeMap<crate::crp_export::PrimitiveId, crate::native_road::GridEdit>,
    native_markers: [native_save::MarkerState; 2],
    saved_textures: Option<Saved<Replacements>>,
    textures: Option<TextureCatalog>,
    replacements: Replacements,
    exported_textures: Replacements,
}

struct Saved<T> {
    state: T,
    bytes: Vec<u8>,
}

struct PreparedSave {
    kind: SavedResource,
    write: PendingWrite,
}

struct StagedTrack {
    collision: Option<crate::runoff::Stats>,
    snapshot: tempfile::TempDir,
    report: crate::validation::ValidationReport,
}

#[derive(Default)]
pub struct SaveReport {
    pub saved: Vec<PathBuf>,
    pub failed: Vec<String>,
}

#[derive(Clone, Copy)]
enum SavedResource {
    Marker(usize),
    Camera,
    Scene,
    Geometry,
    Textures,
}

#[derive(Serialize)]
pub struct EditorContext<'a> {
    pub document_id: Option<String>,
    pub track_id: Option<&'a str>,
    pub revision: Option<u64>,
    pub can_undo: bool,
    pub can_redo: bool,
    selected_camera: Option<Camera>,
}

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
pub struct MoveRequest {
    pub document_id: String,
    pub expected_revision: u64,
    pub camera_id: usize,
    pub position: Position,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryAction {
    Undo,
    Redo,
}

#[derive(Debug, Serialize)]
pub struct HistoryResult {
    pub document_id: String,
    pub revision: u64,
    pub changed: bool,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Debug)]
pub struct EditConflict;

/// The requested live placement ID does not exist or was already deleted.
#[derive(Debug)]
pub struct MissingObject;

/// An object edit argument is not representable, without a document conflict.
#[derive(Debug)]
pub struct InvalidObjectEdit;

impl std::fmt::Display for InvalidObjectEdit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Object coordinates must be finite numbers")
    }
}

impl std::error::Error for InvalidObjectEdit {}

impl std::fmt::Display for MissingObject {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Object does not exist")
    }
}

impl std::error::Error for MissingObject {}

impl std::fmt::Display for EditConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "The document, revision, or selection has changed. Read the editor context again.",
        )
    }
}

impl std::error::Error for EditConflict {}

#[derive(Debug, Serialize)]
pub struct MoveResult {
    pub revision: u64,
    pub position: Position,
    pub changed: bool,
}

impl Document {
    pub(crate) fn installation(&self) -> &Path {
        &self.installation
    }

    pub fn new(
        installation: PathBuf,
        files: TrackFiles,
        original: Vec<u8>,
        scene: &Scene,
    ) -> Result<Self> {
        let text = std::str::from_utf8(&original)?;
        let mut offsets = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            offsets.push((start, line));
            start += line.len();
        }
        let cameras = scene
            .of_kind(&ElementKind::Camera)
            .enumerate()
            .map(|(id, element)| {
                // The parser records the one-based header line. Its next line holds the position.
                let &(start, line) = offsets
                    .get(element.line)
                    .context("Missing camera position")?;
                let base = line.as_ptr() as usize;
                let tokens = line
                    .split_whitespace()
                    .map(|token| {
                        let start = start + (token.as_ptr() as usize - base);
                        start..start + token.len()
                    })
                    .collect::<Vec<_>>()
                    .try_into()
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "Expected three position tokens at line {}",
                            element.line + 1
                        )
                    })?;
                validate_position(element.position)?;
                Ok(Camera {
                    id,
                    name: element
                        .name
                        .clone()
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| format!("Camera {}", id + 1)),
                    position: element.position,
                    original: element.position,
                    tokens,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            id: Uuid::new_v4(),
            environment: environment::State::load(&installation, &files)
                .map_err(|error| format!("{error:#}")),
            revision: 0,
            selected: None,
            selected_object_id: None,
            selected_edge: None,
            objects_mode: true,
            cameras,
            undo: Vec::new(),
            redo: Vec::new(),
            installation,
            files,
            original,
            objects: Vec::new(),
            assets: Vec::new(),
            imports: Vec::new(),
            saved_imports: Vec::new(),
            import_generation: 0,
            mesh_assets: BTreeMap::new(),
            saved_mesh_assets: BTreeMap::new(),
            object_scene: None,
            track_geometry: Vec::new(),
            circuit_road: None,
            circuit_road_generation: 0,
            edges: None,
            gameplay: Arc::default(),
            sky: Default::default(),
            intro_cameras: Default::default(),
            knockable: Default::default(),
            knockable_shape: Default::default(),
            saved_cameras: None,
            saved_scene: None,
            saved_geometry: None,
            saved_native_road: Default::default(),
            native_markers: [
                native_save::MarkerState::Missing,
                native_save::MarkerState::Missing,
            ],
            saved_textures: None,
            textures: None,
            replacements: Replacements::new(),
            exported_textures: Replacements::new(),
        })
    }

    /// Replaces the loaded object and track-geometry data in place.
    ///
    /// This does not bump the revision or record history. Callers must not
    /// mutate a document that may still be cached elsewhere through this
    /// method without a revision bump: the MCP geometry cache keys its
    /// snapshots by document ID and revision.
    pub fn load_objects(
        &mut self,
        objects: Vec<Object>,
        object_scene: Option<Vec<u8>>,
        track_geometry: Vec<u8>,
    ) {
        self.objects = objects;
        self.object_scene = object_scene;
        if self.files.package.is_some() {
            self.native_markers =
                native_save::markers(&self.installation.join(&self.files.geometry));
        }
        self.track_geometry = track_geometry;
    }

    /// Effective geometry bytes and the authored route for a read-only
    /// projection. Pending gameplay and object edits are included without
    /// touching the document state.
    pub(crate) fn geometry_read_snapshot(
        &self,
    ) -> Result<(Vec<u8>, Option<Arc<crate::circuit::Circuit>>)> {
        Ok((self.gameplay_geometry_bytes()?, self.generated_circuit()?))
    }

    /// Creates an isolated copy for preparing a sequence of edits. The copy
    /// shares no mutable state with this document; prepared edits are replayed
    /// on the copy and committed here only after every step succeeds.
    pub(crate) fn working_state(&self) -> WorkingState {
        WorkingState {
            document: self.detached_edit_snapshot(),
            edits: Vec::new(),
        }
    }

    pub(crate) fn detached_edit_snapshot(&self) -> Self {
        Self {
            id: self.id,
            revision: self.revision,
            selected: self.selected,
            selected_object_id: self.selected_object_id,
            selected_edge: self.selected_edge,
            objects_mode: self.objects_mode,
            cameras: self.cameras.clone(),
            undo: Vec::new(),
            redo: Vec::new(),
            installation: self.installation.clone(),
            files: self.files.clone(),
            original: self.original.clone(),
            objects: self.objects.clone(),
            assets: self.assets.clone(),
            imports: self.imports.clone(),
            saved_imports: Vec::new(),
            import_generation: self.import_generation,
            mesh_assets: self.mesh_assets.clone(),
            saved_mesh_assets: BTreeMap::new(),
            object_scene: self.object_scene.clone(),
            track_geometry: self.track_geometry.clone(),
            circuit_road: self.circuit_road.clone(),
            circuit_road_generation: self.circuit_road_generation,
            edges: self.edges.clone(),
            gameplay: Arc::clone(&self.gameplay),
            sky: self.sky.clone(),
            intro_cameras: self.intro_cameras.clone(),
            knockable: self.knockable.clone(),
            knockable_shape: self.knockable_shape.clone(),
            environment: self.environment.clone(),
            saved_cameras: None,
            saved_scene: None,
            saved_geometry: None,
            saved_native_road: Default::default(),
            native_markers: [
                native_save::MarkerState::Missing,
                native_save::MarkerState::Missing,
            ],
            saved_textures: None,
            // Detached edit preparation never reads the texture catalogue.
            textures: None,
            replacements: Replacements::new(),
            exported_textures: Replacements::new(),
        }
    }

    pub fn load_assets(&mut self, assets: Vec<LibraryAsset>) {
        self.assets = assets;
    }

    pub fn assets(&self) -> &[LibraryAsset] {
        &self.assets
    }

    pub fn imports(&self) -> &[Arc<Asset>] {
        &self.imports
    }

    pub fn import_generation(&self) -> u64 {
        self.import_generation
    }

    /// Active private visual assets for a viewport draw-cache rebuild.
    ///
    /// Tags are unique per track and match the SCN sources of the placements
    /// they belong to.
    pub(crate) fn mesh_assets(&self) -> impl Iterator<Item = &Arc<PrivateMeshAsset>> {
        self.mesh_assets.values()
    }

    pub fn can_import_objects(&self) -> bool {
        self.object_scene.is_some() && self.files.object_scene.is_some() && self.textures.is_some()
    }

    pub fn import_bindings(&self) -> Vec<&str> {
        self.textures.as_ref().map_or_else(Vec::new, |catalog| {
            catalog.opaque_bindings(&self.replacements)
        })
    }

    pub fn mask_import_bindings(&self) -> Vec<&str> {
        self.textures.as_ref().map_or_else(Vec::new, |catalog| {
            catalog.import_bindings(&self.replacements, true)
        })
    }

    pub fn check_import(&self, prepared: &Prepared, bindings: &Bindings) -> Result<()> {
        ensure!(
            self.can_import_objects(),
            "Open an editable forward scene with track textures"
        );
        prepared.check_retained_mips(&self.imports)?;
        crate::crp_export::check_import_profile(
            &self.track_geometry,
            prepared.model.materials.values().map(|m| m.alpha_mode),
        )?;
        prepared.texture_names(
            bindings,
            self.textures.as_ref().unwrap(),
            &self.replacements,
        )
    }

    pub fn preview_import(
        &self,
        prepared: &Arc<Prepared>,
        bindings: &Bindings,
        tag: [u8; 4],
    ) -> Result<Asset> {
        self.check_import(prepared, bindings)?;
        prepared.assign(tag, bindings, &mut self.import_texture_names()?)
    }

    fn import_texture_names(&self) -> Result<std::collections::BTreeSet<[u8; 4]>> {
        let catalog = self
            .textures
            .as_ref()
            .context("No track texture archive is loaded")?;
        let mut names = object_import::fsh_names(catalog.source())?;
        names.extend(
            self.imports
                .iter()
                .flat_map(|asset| asset.textures.keys().copied()),
        );
        Ok(names)
    }

    pub fn import_object(
        &mut self,
        document_id: &str,
        revision: u64,
        prepared: &Arc<Prepared>,
        bindings: &Bindings,
        position: Position,
        rotation_degrees: Position,
    ) -> Result<(&LibraryAsset, usize)> {
        self.check_revision(document_id, revision)?;
        self.check_import(prepared, bindings)?;
        let transform = placement_transform(position, rotation_degrees)?;
        let tag = self.import_tags(1)?[0];
        let asset = prepared.assign(tag, bindings, &mut self.import_texture_names()?)?;
        let ids = self.commit_import(vec![asset], transform, &|| Ok(()))?;
        Ok((self.assets.last().unwrap(), ids[0]))
    }

    pub fn import_object_groups(
        &mut self,
        target: (&str, u64),
        prepared: &Arc<Prepared>,
        bindings: &Bindings,
        options: object_import::SplitOptions,
        transform: Transform,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<(Vec<u32>, Vec<usize>, object_import::SplitPlan)> {
        self.check_revision(target.0, target.1)?;
        check()?;
        let transform = placement_transform(transform.position, transform.rotation_degrees)?;
        self.check_import(prepared, bindings)?;
        let plan = prepared.model.split_plan(bindings, options)?;
        let tags = self.import_tags(plan.groups.len())?;
        let assets = prepared.assign_groups(
            &plan,
            tags.iter().copied(),
            bindings,
            &mut self.import_texture_names()?,
        )?;
        let ids = self.commit_import(assets, transform, check)?;
        Ok((
            tags.into_iter().map(u32::from_le_bytes).collect(),
            ids,
            plan,
        ))
    }

    fn import_tags(&self, count: usize) -> Result<Vec<[u8; 4]>> {
        let mut tags = crate::crp_export::asset_tags(&self.track_geometry)?;
        tags.extend(self.assets.iter().map(|asset| asset.tag));
        tags.extend(
            self.objects
                .iter()
                .filter_map(|object| match object.source {
                    MeshKey::Scn(tag) => Some(tag),
                    MeshKey::Crp(_) | MeshKey::Knockable(_) | MeshKey::Retired => None,
                }),
        );
        (0..count)
            .map(|_| {
                let tag = object_import::allocate_name(b'I', |name| {
                    tags.contains(&u32::from_le_bytes(name))
                })?;
                tags.insert(u32::from_le_bytes(tag));
                Ok(tag)
            })
            .collect()
    }

    fn commit_import(
        &mut self,
        assets: Vec<Asset>,
        transform: Transform,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Vec<usize>> {
        let assets: Vec<_> = assets.into_iter().map(Arc::new).collect();
        let mut imports = self.imports.clone();
        imports.extend(assets.iter().cloned());
        check()?;
        crate::crp_export::append_assets(&self.track_geometry, &imports)?;
        let texture_count: usize = self.imports.iter().map(|asset| asset.textures.len()).sum();
        let first_texture = self.textures.as_ref().unwrap().source_count() + texture_count;
        let first_placement = self.objects.len();
        let group = (assets.len() > 1).then_some(first_placement);
        // Last fallible operation. After this fence publish the complete edit.
        check()?;
        for asset in &assets {
            let id = self.push_placement(&asset.library, transform);
            self.objects[id].model_group = group;
        }
        let ids = (first_placement..self.objects.len()).collect();
        self.commit(Edit::Import {
            assets,
            first_texture,
            first_placement,
        });
        Ok(ids)
    }

    pub fn can_create_objects(&self) -> bool {
        self.creation_unavailable_reason().is_none()
    }

    pub fn creation_unavailable_reason(&self) -> Option<&'static str> {
        if self.files.object_scene.is_none() || self.object_scene.is_none() {
            Some("This track has no editable forward scene")
        } else if self.assets.is_empty() {
            Some("This track has no placeable library assets")
        } else {
            None
        }
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.iter().filter(|object| !object.deleted)
    }

    pub fn object(&self, id: usize) -> Option<&Object> {
        self.objects.get(id).filter(|object| !object.deleted)
    }

    pub fn set_objects_mode(&mut self, active: bool) {
        self.objects_mode = active;
    }

    pub fn selected_object(&self) -> Option<&Object> {
        self.selected_object_id
            .filter(|_| self.objects_mode)
            .and_then(|id| self.object(id))
    }

    pub fn load_textures(&mut self, textures: TextureCatalog) {
        self.textures = Some(textures);
    }

    pub fn object_textures(&self, id: usize) -> Result<Vec<TextureState<'_>>> {
        let object = self.object(id).context("Object does not exist")?;
        if let (Some(road), MeshKey::Crp(article), Some(catalog)) =
            (&self.circuit_road, object.source, &self.textures)
            && road.generated.contains(&article)
        {
            let indices: std::collections::BTreeSet<_> = road
                .display
                .world
                .iter()
                .filter(|mesh| mesh.index == article)
                .flat_map(|mesh| mesh.meshes())
                .filter_map(|mesh| road.materials.get(usize::from(mesh.material)))
                .filter_map(|(material, _)| catalog.index(&material.texture_name()).ok())
                .collect();
            return Ok(indices
                .into_iter()
                .map(|index| catalog.state(index, self.replacements.get(&index).map(Arc::as_ref)))
                .collect());
        }
        // A private asset owns its material binding set. Reading it directly
        // keeps texture discovery coherent after a surface edit retargets the
        // placement away from the shared source article; undo removes the
        // asset and falls back to the source mapping below.
        if let (MeshKey::Scn(tag), Some(catalog)) = (object.source, &self.textures)
            && let Some(asset) = self.mesh_assets.get(&tag)
        {
            let indices: std::collections::BTreeSet<_> = asset
                .material_textures()
                .filter_map(|name| catalog.index(name).ok())
                .collect();
            return Ok(indices
                .into_iter()
                .map(|index| catalog.state(index, self.replacements.get(&index).map(Arc::as_ref)))
                .collect());
        }
        Ok(self
            .textures
            .iter()
            .flat_map(|catalog| {
                catalog.for_mesh(object.source).map(|index| {
                    catalog.state(index, self.replacements.get(&index).map(Arc::as_ref))
                })
            })
            .collect())
    }

    pub fn replacements(&self) -> &Replacements {
        &self.replacements
    }

    pub fn texture_preview(&self, name: &str) -> Option<TexturePreview<'_>> {
        let catalog = self.textures.as_ref()?;
        let index = catalog.index(name).ok()?;
        Some(catalog.preview(index, self.replacements.get(&index)))
    }

    pub fn replace_texture(&mut self, name: &str, png: &[u8]) -> Result<TextureEditResult<'_>> {
        let catalog = self
            .textures
            .as_ref()
            .context("No track texture archive is loaded")?;
        let index = catalog.index(name)?;
        let before = self.replacements.get(&index);
        let after = catalog.decode_replacement(index, png, before)?;
        let changed = before != after.as_ref();
        if changed {
            self.commit(Edit::Texture {
                index,
                before: before.cloned(),
                after,
            });
        }
        Ok(TextureEditResult {
            revision: self.revision,
            texture: self
                .textures
                .as_ref()
                .unwrap()
                .state(index, self.replacements.get(&index).map(Arc::as_ref)),
            changed,
        })
    }

    pub fn check_document(&self, document_id: &str) -> Result<()> {
        ensure!(
            document_id.parse::<Uuid>().ok() == Some(self.id),
            EditConflict
        );
        Ok(())
    }

    pub fn check_revision(&self, document_id: &str, revision: u64) -> Result<()> {
        self.check_document(document_id)?;
        if revision != self.revision {
            return Err(EditConflict.into());
        }
        Ok(())
    }

    pub fn edit_object(&mut self, id: usize, edit: ObjectEdit) -> Result<ObjectEditResult<'_>> {
        let prepared = self.prepare_object_edit(id, edit)?;
        if let Some(edit) = prepared.edit {
            self.commit(edit);
        }
        Ok(ObjectEditResult {
            revision: self.revision,
            object: self.object(id),
            changed: prepared.changed,
        })
    }

    /// Decodes the mesh articles of one live placed visual without changing the
    /// document.
    ///
    /// A write uses the same decode path, so inspected and written addresses
    /// stay revision-scoped until the next edit.
    pub fn inspect_mesh(&self, object_id: usize) -> Result<mesh_edit::PlacementMesh> {
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let (bytes, _) = self.geometry_read_snapshot()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        let object = self.object(object_id).ok_or_else(|| {
            mesh_edit::MeshError::invalid_object(
                object_id,
                format!("Object {object_id} does not exist"),
            )
        })?;
        mesh_edit::decode_placement(&crp, &bytes, object)
    }

    /// Applies one bounded mesh edit to a placed visual as one undoable edit.
    ///
    /// The first effective write isolates the target placement's geometry into
    /// a private library article and retargets only that placement's SCN
    /// record. Sibling placements keep the original tag and article bytes.
    /// Later effective writes reuse the private tag with a new immutable
    /// version only while no other placement record still names it; a clone
    /// that copied the tag is privatized under a fresh tag instead of
    /// rewriting its sibling through the shared article. Both the binding and
    /// the exact asset value are recorded, so undo restores the source article
    /// identity, while redo reinstates it. A version stays active while any
    /// placement record can still be revived onto it, so undo never leaves a
    /// stale `Scn` binding. Validation, tag allocation, article growth and
    /// round-trip decoding all run before the edit is committed, so a rejected
    /// batch leaves no asset, revision or history entry behind.
    pub fn edit_mesh(
        &mut self,
        object_id: usize,
        mesh_id: usize,
        operations: &[MeshOperation],
    ) -> Result<mesh_edit::MeshEditResult> {
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let bytes = self.gameplay_geometry_bytes()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        let (source, placement) = {
            let object = self.object(object_id).ok_or_else(|| {
                mesh_edit::MeshError::invalid_object(
                    object_id,
                    format!("Object {object_id} does not exist"),
                )
            })?;
            (
                object.source,
                mesh_edit::decode_placement(&crp, &bytes, object)?,
            )
        };
        let edited = placement.apply(mesh_id, operations)?;
        if !edited.changed {
            return Ok(mesh_edit::MeshEditResult {
                revision: self.revision,
                object_id,
                mesh_id,
                changed: false,
                moved_vertices: 0,
                added_polygons: 0,
                replaced_polygons: 0,
                removed_polygons: 0,
                asset: None,
            });
        }
        // A private tag belongs to one placement. Clones copy their source
        // tag, so reusing it here would rewrite the sibling's geometry through
        // the shared article; such a clone is privatized under a fresh tag.
        let tag = match source {
            MeshKey::Scn(tag)
                if self.mesh_assets.contains_key(&tag)
                    && !self.mesh_tag_shared_by_other_placement(tag, object_id) =>
            {
                tag
            }
            _ => self.allocate_private_mesh_tag(&crp, &bytes)?,
        };
        let article_count = crp.articles(&bytes)?.len();
        ensure!(
            article_count < usize::from(u16::MAX),
            "Track CRP has no room for another private article"
        );
        let asset = Arc::new(PrivateMeshAsset::from_edit(&edited, tag, &crp, &bytes)?);
        let bindings = SourceBindings::resolve(&crp, &bytes)?;
        let parts = asset.parts(&bindings.table())?;
        let appended_bytes =
            crate::crp_export::append_articles(&bytes, vec![parts], &bindings.table())?;
        let appended =
            Crp::parse(&appended_bytes).context("Cannot reparse the appended private asset")?;
        ensure!(
            appended.articles(&appended_bytes)?.len() == article_count + 1,
            "The private asset did not append exactly one article"
        );
        let before_asset = self.mesh_assets.get(&tag).cloned();
        if matches!(source, MeshKey::Scn(source_tag) if source_tag == tag) {
            ensure!(
                before_asset.is_some(),
                "The active private mesh asset disappeared"
            );
        } else {
            ensure!(
                before_asset.is_none(),
                "The allocated private tag is already active"
            );
        }
        let before = MeshBinding {
            source,
            asset: before_asset,
        };
        let after = MeshBinding {
            source: MeshKey::Scn(tag),
            asset: Some(asset.clone()),
        };
        self.commit(Edit::Mesh {
            object_id,
            before,
            after,
        });
        Ok(mesh_edit::MeshEditResult {
            revision: self.revision,
            object_id,
            mesh_id,
            changed: true,
            moved_vertices: edited.moved_vertices,
            added_polygons: edited.added_polygons,
            replaced_polygons: edited.replaced_polygons,
            removed_polygons: edited.removed_polygons,
            asset: Some(mesh_edit::MeshAssetSummary {
                tag,
                name: asset.name().to_owned(),
                vertices: asset.vertices(),
                polygons: asset.polygons(),
                primitives: asset.primitives(),
            }),
        })
    }

    /// Reads the effective terrain selection without mutating the document.
    ///
    /// The inspection is built from the same working geometry a height plan
    /// uses, so its revision-scoped IDs, seam states and eligibility match the
    /// later write request at this revision.
    pub fn inspect_terrain(&self, object_ids: &[usize]) -> Result<terrain_edit::TerrainInspection> {
        let bytes = self.gameplay_geometry_bytes()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        terrain_edit::inspect_terrain(&crp, &bytes, &self.objects, object_ids)
    }

    /// Applies one bounded terrain height batch as one undoable edit.
    ///
    /// The plan is built from the same effective geometry an inspection reads,
    /// and each edited placement is isolated into its own private library
    /// article exactly like a mesh edit. Every working copy, private asset and
    /// article-table growth is validated before the compound edit is committed,
    /// so a rejected height leaves the revision, history, assets and bytes
    /// unchanged. A changed edit bumps the shared visual generation, which is
    /// the viewport's existing refresh path for geometry edits.
    pub fn edit_terrain(
        &mut self,
        request: &terrain_edit::TerrainHeightRequest,
    ) -> Result<terrain_edit::TerrainEditResult> {
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let bytes = self.gameplay_geometry_bytes()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        let plan = terrain_edit::plan_terrain_heights(&crp, &bytes, &self.objects, request)?;
        let object_ids: Vec<usize> = plan.meshes.iter().map(|edit| edit.object_id).collect();
        if !plan.changed {
            return Ok(terrain_edit::TerrainEditResult {
                revision: self.revision,
                changed: false,
                moved_vertices: 0,
                object_ids,
                applied: plan.applied,
                assets: Vec::new(),
            });
        }

        let article_count = crp.articles(&bytes)?.len();
        let bindings = SourceBindings::resolve(&crp, &bytes)?;
        let mut reserved = BTreeSet::new();
        let mut new_articles = 0usize;
        let mut edits = Vec::with_capacity(plan.meshes.len());
        let mut assets = Vec::with_capacity(plan.meshes.len());
        let mut asset_parts = Vec::with_capacity(plan.meshes.len());
        for mesh in &plan.meshes {
            let object = self
                .objects
                .get(mesh.object_id)
                .context("Terrain edit target disappeared before commit")?;
            ensure!(
                !object.deleted,
                "Terrain edit target {} was deleted before commit",
                mesh.object_id
            );
            let source = object.source;
            let tag = match source {
                MeshKey::Scn(tag)
                    if self.mesh_assets.contains_key(&tag)
                        && !self.mesh_tag_shared_by_other_placement(tag, mesh.object_id) =>
                {
                    tag
                }
                _ => {
                    new_articles += 1;
                    self.allocate_private_mesh_tag_reserving(&crp, &bytes, &mut reserved)?
                }
            };
            let asset = Arc::new(PrivateMeshAsset::from_edit(
                &mesh.edited,
                tag,
                &crp,
                &bytes,
            )?);
            asset_parts.push(asset.parts(&bindings.table())?);
            let before_asset = self.mesh_assets.get(&tag).cloned();
            if matches!(source, MeshKey::Scn(source_tag) if source_tag == tag) {
                ensure!(
                    before_asset.is_some(),
                    "The active private terrain asset disappeared"
                );
            } else {
                ensure!(
                    before_asset.is_none(),
                    "The allocated private terrain tag is already active"
                );
            }
            assets.push(mesh_edit::MeshAssetSummary {
                tag,
                name: asset.name().to_owned(),
                vertices: asset.vertices(),
                polygons: asset.polygons(),
                primitives: asset.primitives(),
            });
            edits.push(Edit::Mesh {
                object_id: mesh.object_id,
                before: MeshBinding {
                    source,
                    asset: before_asset,
                },
                after: MeshBinding {
                    source: MeshKey::Scn(tag),
                    asset: Some(asset),
                },
            });
        }
        ensure!(
            article_count + new_articles <= usize::from(u16::MAX),
            "Track CRP has no room for another private article"
        );
        let appended_articles = asset_parts.len();
        let appended_bytes =
            crate::crp_export::append_articles(&bytes, asset_parts, &bindings.table())?;
        let appended =
            Crp::parse(&appended_bytes).context("Cannot reparse the appended terrain assets")?;
        ensure!(
            appended.articles(&appended_bytes)?.len() == article_count + appended_articles,
            "The terrain edits did not append exactly one private article per edited placement"
        );
        let edit = if edits.len() == 1 {
            edits.pop().expect("One pending terrain edit")
        } else {
            Edit::Compound(edits)
        };
        self.commit(edit);
        Ok(terrain_edit::TerrainEditResult {
            revision: self.revision,
            changed: true,
            moved_vertices: plan.moved_vertices,
            object_ids,
            applied: plan.applied,
            assets,
        })
    }

    /// Whether another placement record names `tag`.
    ///
    /// Deleted records count: a clone undone by history keeps its SCN source so
    /// redo can revive it, and reviving a placement onto a removed version
    /// would decode stale geometry.
    fn mesh_tag_shared_by_other_placement(&self, tag: u32, object_id: usize) -> bool {
        self.objects.iter().any(|object| {
            object.id != object_id && matches!(object.source, MeshKey::Scn(source) if source == tag)
        })
    }

    /// Assigns one resolved track texture to a whole placed visual or one
    /// polygon as one undoable edit.
    ///
    /// The source is the same effective geometry `inspect_mesh` decodes, and
    /// every decoded corner is verified against that snapshot before the
    /// surface layer runs. The first effective write isolates the target into
    /// a private article; later writes reuse that tag with a new immutable
    /// version. Material copies are stored with the asset and appended only
    /// when no byte-identical record already exists, so sibling placements and
    /// other users of the source records stay unchanged.
    pub(crate) fn assign_texture(
        &mut self,
        object_id: usize,
        target: SurfaceTarget,
        texture: &str,
    ) -> Result<surface_material::SurfaceAssignment> {
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let bytes = self.gameplay_geometry_bytes()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        let (source_key, mut assignment) = {
            let object = self.object(object_id).ok_or_else(|| {
                mesh_edit::MeshError::invalid_object(
                    object_id,
                    format!("Object {object_id} does not exist"),
                )
            })?;
            let placement = mesh_edit::decode_placement(&crp, &bytes, object)?;
            let source = surface_material::SurfaceSource::new(&crp, &bytes)?;
            surface_material::verify_source_snapshot(&source, &placement)?;
            let catalog = self
                .textures
                .as_ref()
                .context("No track texture archive is loaded")?;
            let assignment = surface_material::assign_texture(
                &source,
                &placement,
                catalog,
                &self.replacements,
                target,
                texture,
            )?;
            (object.source, assignment)
        };
        if !assignment.changed {
            return Ok(assignment);
        }
        let geometry = assignment
            .geometry
            .take()
            .context("An effective texture assignment has no output geometry")?;
        let mesh = assignment
            .mesh
            .take()
            .context("An effective texture assignment has no decoded mesh")?;
        assignment.asset = Some(self.publish_surface_asset(
            object_id,
            source_key,
            &crp,
            &bytes,
            SurfaceArticle {
                mesh: &mesh,
                geometry,
                records: &assignment.material_records,
            },
        )?);
        Ok(assignment)
    }

    /// Rewrites corner UVs of one placed visual as one undoable edit.
    ///
    /// Corner addresses and shared UV-index separation match mesh inspection.
    /// Only UV streams change, so material records, texture pixels and physics
    /// flags stay untouched. The snapshot check rejects a stale or differently
    /// sourced placement before any article is built.
    pub(crate) fn edit_uv(
        &mut self,
        object_id: usize,
        mesh_id: usize,
        edits: &[UvEdit],
    ) -> Result<SurfaceUvEdit> {
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let bytes = self.gameplay_geometry_bytes()?;
        let crp = Crp::parse(&bytes).context("Cannot parse the effective track geometry")?;
        let (source_key, mut uv_edit) = {
            let object = self.object(object_id).ok_or_else(|| {
                mesh_edit::MeshError::invalid_object(
                    object_id,
                    format!("Object {object_id} does not exist"),
                )
            })?;
            let placement = mesh_edit::decode_placement(&crp, &bytes, object)?;
            let source = surface_material::SurfaceSource::new(&crp, &bytes)?;
            surface_material::verify_source_snapshot(&source, &placement)?;
            let uv_edit = surface_material::edit_uv(&source, &placement, mesh_id, edits)?;
            (object.source, uv_edit)
        };
        if !uv_edit.changed {
            return Ok(uv_edit);
        }
        let geometry = uv_edit
            .geometry
            .take()
            .context("An effective UV edit has no output geometry")?;
        let mesh = uv_edit
            .mesh
            .take()
            .context("An effective UV edit has no decoded mesh")?;
        uv_edit.asset = Some(self.publish_surface_asset(
            object_id,
            source_key,
            &crp,
            &bytes,
            SurfaceArticle {
                mesh: &mesh,
                geometry,
                records: &uv_edit.material_records,
            },
        )?);
        Ok(uv_edit)
    }

    /// Stores one validated surface article as a private asset version and
    /// retargets only the addressed placement.
    ///
    /// The candidate is serialized against the current effective geometry
    /// before the commit, so an article or material budget failure leaves the
    /// document, revision and history untouched.
    fn publish_surface_asset(
        &mut self,
        object_id: usize,
        source: MeshKey,
        crp: &Crp,
        bytes: &[u8],
        article: SurfaceArticle<'_>,
    ) -> Result<mesh_edit::MeshAssetSummary> {
        let tag = match source {
            MeshKey::Scn(tag)
                if self.mesh_assets.contains_key(&tag)
                    && !self.mesh_tag_shared_by_other_placement(tag, object_id) =>
            {
                tag
            }
            _ => self.allocate_private_mesh_tag(crp, bytes)?,
        };
        let article_count = crp.articles(bytes)?.len();
        ensure!(
            article_count < usize::from(u16::MAX),
            "Track CRP has no room for another private article"
        );
        let materials = article
            .records
            .iter()
            .map(|record| {
                (
                    record.slot,
                    PrivateMaterialRecord {
                        texture: record.texture.clone(),
                        kind: record.kind,
                        count: record.count,
                        data: record.data.clone(),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let asset = Arc::new(PrivateMeshAsset::from_surface(
            article.mesh,
            tag,
            article.geometry,
            materials,
        )?);
        let before_asset = self.mesh_assets.get(&tag).cloned();
        if matches!(source, MeshKey::Scn(source_tag) if source_tag == tag) {
            ensure!(
                before_asset.is_some(),
                "The active private mesh asset disappeared"
            );
        } else {
            ensure!(
                before_asset.is_none(),
                "The allocated private tag is already active"
            );
        }
        let mut candidate = self.mesh_assets.clone();
        candidate.insert(tag, asset.clone());
        Self::append_mesh_assets_from(&candidate, bytes)?;
        let before = MeshBinding {
            source,
            asset: before_asset,
        };
        let after = MeshBinding {
            source: MeshKey::Scn(tag),
            asset: Some(asset.clone()),
        };
        self.commit(Edit::Mesh {
            object_id,
            before,
            after,
        });
        Ok(mesh_edit::MeshAssetSummary {
            tag,
            name: asset.name().to_owned(),
            vertices: asset.vertices(),
            polygons: asset.polygons(),
            primitives: asset.primitives(),
        })
    }

    /// Allocates a four-character tag in the imported-visual namespace that is
    /// unused by every article, library asset, import, private version and
    /// placement in the current document.
    fn allocate_private_mesh_tag(&self, crp: &Crp, bytes: &[u8]) -> Result<u32> {
        self.allocate_private_mesh_tag_reserving(crp, bytes, &mut BTreeSet::new())
    }

    /// Allocates one tag and reserves it for a later asset in the same batch.
    fn allocate_private_mesh_tag_reserving(
        &self,
        crp: &Crp,
        bytes: &[u8],
        reserved: &mut BTreeSet<u32>,
    ) -> Result<u32> {
        let mut used = BTreeSet::new();
        for article in crp.articles(bytes)? {
            let Some(entry) = article.level(tags::BASE) else {
                continue;
            };
            used.insert(Base::parse(crp.entry_data(bytes, entry)?, entry.data_offset())?.tag_u32());
        }
        used.extend(self.assets.iter().map(|asset| asset.tag));
        used.extend(self.imports.iter().map(|asset| asset.library.tag));
        used.extend(self.mesh_assets.keys().copied());
        used.extend(reserved.iter().copied());
        used.extend(
            self.objects
                .iter()
                .filter_map(|object| match object.source {
                    MeshKey::Scn(tag) => Some(tag),
                    MeshKey::Crp(_) | MeshKey::Knockable(_) | MeshKey::Retired => None,
                }),
        );
        let tag =
            object_import::allocate_name(b'I', |name| used.contains(&u32::from_le_bytes(name)))?;
        let tag = u32::from_le_bytes(tag);
        reserved.insert(tag);
        Ok(tag)
    }

    fn mesh_assets_changed(&self) -> bool {
        self.mesh_assets != self.saved_mesh_assets
    }

    fn append_mesh_assets(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        Self::append_mesh_assets_from(&self.mesh_assets, bytes)
    }

    /// Appends every active private article and the material records it needs.
    ///
    /// Material slots are remapped by raw record bytes, so an identical source
    /// or previously appended record is reused and only genuinely new rows are
    /// appended. Article primitives are rewritten with the effective slots;
    /// source articles, source material payloads and pipeline flags are never
    /// modified.
    fn append_mesh_assets_from(
        assets: &BTreeMap<u32, Arc<PrivateMeshAsset>>,
        bytes: &[u8],
    ) -> Result<Vec<u8>> {
        if assets.is_empty() {
            return Ok(bytes.to_vec());
        }
        let source = nfs_formats::refpack::maybe_decompress(bytes)?;
        let crp = Crp::parse(&source).context("Cannot parse the effective track geometry")?;
        let mut bindings = SourceBindings::resolve(&crp, &source)?;
        let mut materials: Vec<Vec<u8>> = crp
            .material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
            .map(|entry| Ok(crp.entry_data(&source, entry)?.to_vec()))
            .collect::<Result<_>>()?;
        let mut new_materials = Vec::new();
        let mut articles = Vec::with_capacity(assets.len());
        for asset in assets.values() {
            let mut remap = BTreeMap::new();
            for (&slot, record) in asset.material_records() {
                let index = if let Some(index) = materials
                    .iter()
                    .position(|data| data.as_slice() == record.data.as_slice())
                {
                    index
                } else {
                    let index = materials.len();
                    ensure!(
                        index <= usize::from(u16::MAX),
                        "Track CRP exceeds 65,536 materials"
                    );
                    materials.push(record.data.clone());
                    new_materials.push(
                        crate::crp_export::NewPart::part(
                            tags::MT,
                            u16::try_from(index).context("Material slot is not addressable")?,
                            record.count,
                            record.data.clone(),
                        )
                        .with_metadata(record.kind, record.count),
                    );
                    bindings.push(
                        nfs_formats::crp::Material::parse(&record.data, 0)
                            .context("Cannot read an appended material record")?,
                    );
                    index
                };
                remap.insert(
                    slot,
                    u16::try_from(index).context("Material slot is not addressable")?,
                );
            }
            articles.push(asset.parts_with(&remap, &bindings.table())?);
        }
        crate::crp_export::append_articles_and_materials(
            bytes,
            articles,
            new_materials,
            &bindings.table(),
        )
    }

    fn prepare_object_edit(&self, id: usize, edit: ObjectEdit) -> Result<PreparedObjectEdit> {
        let object = self.object(id).context("Object does not exist")?;
        let before = object.placement();
        let after = match edit {
            ObjectEdit::Move(position) => {
                ensure!(
                    position.iter().all(|axis| axis.is_finite()),
                    "Object coordinates must be finite numbers"
                );
                Some(ObjectTransform {
                    transform: Transform {
                        position,
                        ..before.transform
                    },
                    scale: before.scale,
                })
            }
            ObjectEdit::Rotate(rotation) => {
                ensure!(
                    rotation.iter().all(|axis| axis.is_finite()),
                    "Object rotation angles must be finite numbers"
                );
                Some(ObjectTransform {
                    transform: Transform {
                        rotation_degrees: normalize_rotation(rotation),
                        ..before.transform
                    },
                    scale: before.scale,
                })
            }
            ObjectEdit::Delete => None,
        };
        if Some(before) == after {
            return Ok(PreparedObjectEdit {
                edit: None,
                changed: false,
            });
        }
        let edit = match (object.model_group, after) {
            (Some(group), Some(after)) => Edit::GroupTransform {
                members: self.prepare_group_transform(group, before, after)?,
            },
            _ => Edit::Object {
                id,
                before: Some(before),
                after,
            },
        };
        Ok(PreparedObjectEdit {
            edit: Some(edit),
            changed: true,
        })
    }

    /// Applies one absolute local multiplier to every live member of the
    /// target's split model as a single undoable edit.
    ///
    /// Each member keeps its own pivot, rotation and orientation basis and
    /// changes only its stored scale. The call is a no-op only when every live
    /// member already stores the requested scale; an addressed member that
    /// already matches does not hide a differently scaled peer.
    pub fn scale_object(&mut self, id: usize, scale: Position) -> Result<TransformEditResult> {
        let group = {
            let object = self.object(id).ok_or(MissingObject)?;
            ensure!(
                matches!(object.source, MeshKey::Scn(_)),
                ScaleError::Unsupported
            );
            object.model_group
        };
        let after_scale = ObjectScale::from_multiplier(scale.into())?;
        let member_ids = self.live_group_members(id, group);
        let version = self.forward_scene_version();
        let mut members = Vec::with_capacity(member_ids.len());
        let mut changed = false;
        for &member_id in &member_ids {
            let placement = self.objects[member_id].placement();
            if placement.scale != after_scale {
                self.objects[member_id].check_scale(after_scale, version)?;
                changed = true;
            }
            members.push(GroupMemberEdit {
                id: member_id,
                before: placement,
                after: ObjectTransform {
                    transform: placement.transform,
                    scale: after_scale,
                },
            });
        }
        if changed {
            self.commit(Edit::GroupTransform { members });
        }
        let placements = self.placement_results(&member_ids);
        Ok(TransformEditResult {
            revision: self.revision,
            changed,
            object_ids: member_ids,
            placements,
        })
    }

    fn live_group_members(&self, id: usize, group: Option<usize>) -> Vec<usize> {
        match group {
            Some(group) => self
                .objects
                .iter()
                .filter(|member| member.model_group == Some(group) && !member.deleted)
                .map(|member| member.id)
                .collect(),
            None => vec![id],
        }
    }

    fn placement_results(&self, ids: &[usize]) -> Vec<ObjectPlacement> {
        ids.iter()
            .filter_map(|&id| self.object(id))
            .map(|object| {
                let placement = object.placement();
                ObjectPlacement {
                    object_id: object.id,
                    position: placement.transform.position,
                    rotation_degrees: placement.transform.rotation_degrees,
                    scale: placement.scale.multiplier().to_array(),
                }
            })
            .collect()
    }

    /// Captures every live group member under the same transform change.
    ///
    /// Members keep their own scale unless the edit changes the group scale, so
    /// undo and redo restore heterogeneous groups exactly.
    fn prepare_group_transform(
        &self,
        group: usize,
        target_before: ObjectTransform,
        target_after: ObjectTransform,
    ) -> Result<Vec<GroupMemberEdit>> {
        let scale_changed = target_after.scale != target_before.scale;
        let version = scale_changed.then(|| self.forward_scene_version());
        let mut members = Vec::new();
        for object in self
            .objects
            .iter()
            .filter(|object| object.model_group == Some(group) && !object.deleted)
        {
            let before = object.placement();
            let after = ObjectTransform {
                transform: target_after.transform,
                scale: if scale_changed {
                    target_after.scale
                } else {
                    before.scale
                },
            };
            if let Some(version) = version {
                object.check_scale(after.scale, version)?;
            }
            members.push(GroupMemberEdit {
                id: object.id,
                before,
                after,
            });
        }
        Ok(members)
    }

    /// Duplicates one live placement and its live model group as one edit.
    pub fn duplicate_object(&mut self, id: usize, offset: Position) -> Result<CloneResult> {
        ensure!(
            offset.iter().all(|axis| axis.is_finite()),
            InvalidObjectEdit
        );
        ensure!(
            self.files.object_scene.is_some() && self.object_scene.is_some(),
            "This track has no editable forward scene"
        );
        let object = self.object(id).ok_or(MissingObject)?;
        ensure!(
            matches!(object.source, MeshKey::Scn(_)),
            "Only forward scene placements can be duplicated"
        );
        let group = object.model_group;
        let members: Vec<usize> = match group {
            Some(group) => self
                .objects
                .iter()
                .filter(|member| member.model_group == Some(group) && !member.deleted)
                .map(|member| member.id)
                .collect(),
            None => vec![id],
        };
        let version = self.forward_scene_version();
        let first_id = self.objects.len();
        let clone_group = group.map(|_| first_id);
        let mut clones = Vec::with_capacity(members.len());
        for member in members {
            let source = self.object(member).context("Object does not exist")?;
            ensure!(
                matches!(source.source, MeshKey::Scn(_)),
                "Only forward scene placements can be duplicated"
            );
            let clone = source.duplicate_placement(first_id + clones.len(), offset);
            ensure!(
                clone.transform.position.iter().all(|axis| axis.is_finite()),
                InvalidObjectEdit
            );
            clone.check_scale(clone.placement().scale, version)?;
            clones.push(clone);
        }
        for clone in &mut clones {
            clone.model_group = clone_group;
        }
        let object_ids = clones.iter().map(|clone| clone.id).collect::<Vec<_>>();
        let placements = clones
            .iter()
            .map(|clone| (clone.id, clone.placement()))
            .collect();
        self.objects.extend(clones);
        self.commit(Edit::Clone { placements });
        Ok(CloneResult {
            revision: self.revision,
            object_ids: object_ids.clone(),
            changed: true,
            model_group: clone_group,
            placements: self.placement_results(&object_ids),
        })
    }

    /// Moves one live placement and its group vertically onto the highest
    /// drivable collision patch at or below the target pivot.
    ///
    /// Every member receives the same `f32` vertical offset so the group keeps
    /// one rigid translation. The offset is rounded up to the next representable
    /// value: the resulting group bottom may sit at most a rounding step above
    /// the contact and never below it, which keeps a repeated strict at-or-below
    /// query on the same patch. Contact, current and proposed member pivots and
    /// every member's current and proposed drawable lower bound must stay finite
    /// and within `[-256, 256]` on Y; anything outside is rejected as an
    /// unsupported numerical configuration before any edit. Within that range
    /// the proposed placements, drawable bounds, per-member realized
    /// displacement, pairwise member-Y separations and repeated contact are
    /// validated before commit.
    /// Configurations that would lose a pivot-relative offset, diverge between
    /// members or move again on an immediate resnap fail with
    /// [`SnapError::UnsupportedNumericalConfiguration`] instead of pinning the
    /// target member independently.
    #[cfg(test)]
    pub fn snap_object_to_ground(&mut self, id: usize, grid: &TriangleGrid) -> Result<SnapResult> {
        self.snap_object_with(id, |pivot| collision_probe::ground_hit(grid, pivot))
    }

    /// Shared snapping path over one effective ground query.
    fn snap_object_with(
        &mut self,
        id: usize,
        hit: impl Fn(Vec3) -> Option<collision_probe::GroundHit>,
    ) -> Result<SnapResult> {
        let object = self.object(id).ok_or(MissingObject)?;
        ensure!(
            matches!(object.source, MeshKey::Scn(_)),
            SnapError::Unsupported
        );
        let pivot = Vec3::from(object.transform.position);
        let group = object.model_group;
        let member_ids: Vec<usize> = match group {
            Some(group) => self
                .objects
                .iter()
                .filter(|member| member.model_group == Some(group) && !member.deleted)
                .map(|member| member.id)
                .collect(),
            None => vec![id],
        };
        // The supported range keeps every f32 ULP small enough for a common
        // rounded offset to preserve the group and an exact repeated contact.
        // Validate the whole current group before any collision query: every
        // member pivot and every member drawable bound must be representable,
        // so an out-of-range placement reports an unsupported configuration
        // instead of a missing surface. `group_lowest_y` checks each member
        // bound before reducing to the group minimum.
        ensure_snap_horizontal(pivot.to_array())?;
        for &member_id in &member_ids {
            ensure_snap_range(self.objects[member_id].placement().transform.position[1])?;
        }
        let bottom = self.group_lowest_y(&member_ids)?;
        let contact = hit(pivot).ok_or(SnapError::NoSurface)?;
        let epsilon = f64::from(SNAP_EPSILON);
        ensure_snap_range(contact.height)?;
        // The resting decision follows the actual drawable bottom and is
        // one-sided: a bottom below the contact is buried geometry and must
        // move, even when the gap is smaller than the resting epsilon.
        let rest_gap = f64::from(bottom) - f64::from(contact.height);
        let changed = rest_gap < 0.0 || rest_gap > epsilon;
        if changed {
            // One common offset for the whole group. Rounding up keeps the
            // proposed target pivot at or above the contact so the strict
            // at-or-below query still selects it; validation rejects the step
            // when it is too large to count as the same resting contact.
            let offset = snap_offset_up(f64::from(contact.height) - f64::from(bottom))
                .ok_or(SnapError::UnsupportedNumericalConfiguration)?;
            let mut before = Vec::with_capacity(member_ids.len());
            let mut proposed = Vec::with_capacity(member_ids.len());
            for &member_id in &member_ids {
                let placement = self.objects[member_id].placement();
                ensure!(
                    placement
                        .transform
                        .position
                        .iter()
                        .all(|axis| axis.is_finite()),
                    SnapError::UnsupportedNumericalConfiguration
                );
                let y = placement.transform.position[1] + offset;
                ensure_snap_range(y)?;
                let after = ObjectTransform {
                    transform: Transform {
                        position: [
                            placement.transform.position[0],
                            y,
                            placement.transform.position[2],
                        ],
                        rotation_degrees: placement.transform.rotation_degrees,
                    },
                    scale: placement.scale,
                };
                before.push(placement);
                proposed.push((member_id, after));
            }
            // Validate every proposed member bound inside the helper before it
            // reduces to the group minimum.
            let proposed_bottom = self.group_lowest_y_with(&member_ids, &proposed)?;
            let target_y = proposed
                .iter()
                .find_map(|(member_id, placement)| {
                    (*member_id == id).then_some(placement.transform.position[1])
                })
                .context("Object snap has no target member")?;
            // Contact is one-sided: rounding up may leave a tiny gap above the
            // patch, but no vertex may end below it, however small the
            // interpenetration is.
            let proposed_gap = f64::from(proposed_bottom) - f64::from(contact.height);
            ensure!(
                proposed_gap >= 0.0 && proposed_gap <= epsilon,
                SnapError::UnsupportedNumericalConfiguration
            );
            // Validate both rigidity guards independently. Each member must
            // realize the common offset, and every pairwise member-Y separation
            // must survive the translation. Exact f64 differences of the
            // rounded f32 positions keep both comparisons exact in range; a
            // small member beside huge coordinates cannot erase a stall.
            let before_y: Vec<f32> = before
                .iter()
                .map(|placement| placement.transform.position[1])
                .collect();
            let after_y: Vec<f32> = proposed
                .iter()
                .map(|(_, placement)| placement.transform.position[1])
                .collect();
            ensure_realized_member_offset(&before_y, &after_y, offset)?;
            ensure_member_separation(&before_y, &after_y)?;
            let original_relative = f64::from(pivot.y) - f64::from(bottom);
            let proposed_relative = f64::from(target_y) - f64::from(proposed_bottom);
            ensure!(
                (proposed_relative - original_relative).abs() <= epsilon,
                SnapError::UnsupportedNumericalConfiguration
            );
            let repeated = hit(Vec3::new(pivot.x, target_y, pivot.z));
            ensure!(
                repeated == Some(contact),
                SnapError::UnsupportedNumericalConfiguration
            );
            let members: Vec<_> = before
                .into_iter()
                .zip(proposed)
                .map(|(before, (member_id, after))| GroupMemberEdit {
                    id: member_id,
                    before,
                    after,
                })
                .collect();
            self.commit(Edit::GroundSnap(members));
        }
        let placements = self.placement_results(&member_ids);
        Ok(SnapResult {
            revision: self.revision,
            changed,
            object_ids: member_ids,
            placements,
            contact_height: contact.height,
            surface_type: contact.surface_type,
            article_id: contact.article_id,
            primitive_id: contact.primitive_id,
        })
    }

    /// Snaps one placement onto the active track's collision geometry.
    ///
    /// The query is rebuilt from the same collision model as
    /// [`Self::probe_collision`] and includes pending gameplay edits and other
    /// scene placements, so contact heights follow the document revision being
    /// edited. The addressed group's own scene triangles are excluded: moving
    /// the group changes them, and the next revision must not snap onto a
    /// surface the edit itself just raised. Only triangles covering the target
    /// pivot's plan are collected, so a distant placement cannot expand the
    /// query to a dense scene-wide grid.
    pub fn snap_object_to_active_ground(&mut self, id: usize) -> Result<SnapResult> {
        let (pivot, member_ids) = {
            let object = self.object(id).ok_or(MissingObject)?;
            ensure!(
                matches!(object.source, MeshKey::Scn(_)),
                SnapError::Unsupported
            );
            let pivot = Vec3::from(object.transform.position);
            let group = object.model_group;
            let member_ids: Vec<usize> = match group {
                Some(group) => self
                    .objects
                    .iter()
                    .filter(|member| member.model_group == Some(group) && !member.deleted)
                    .map(|member| member.id)
                    .collect(),
                None => vec![id],
            };
            ensure_snap_horizontal(pivot.to_array())?;
            for &member_id in &member_ids {
                ensure_snap_range(self.objects[member_id].placement().transform.position[1])?;
            }
            (pivot, member_ids)
        };
        let candidates = self.snap_candidates(pivot, &member_ids)?;
        self.snap_object_with(id, |pivot| {
            collision_probe::ground_hit_candidates(&candidates, pivot)
        })
    }

    /// Lowest drawable world-space vertex of every live placement, optionally
    /// after substituting proposed placements.
    ///
    /// Each member bound is range-checked independently, before the caller
    /// reduces the group to one minimum: an out-of-range peer can otherwise
    /// hide behind an in-range group minimum.
    fn group_member_lowest_y(
        &self,
        ids: &[usize],
        proposed: &[(usize, ObjectTransform)],
    ) -> Result<Vec<f32>> {
        let objects: Vec<_> = self.objects().collect();
        let geometry = self.gameplay_geometry_bytes()?;
        let projection = track_geometry::project_track(None, &geometry, &objects)?;
        let mut lowest = Vec::with_capacity(ids.len());
        for &id in ids {
            let instance = projection
                .projection
                .instances
                .iter()
                .find(|instance| instance.object_id == id)
                .ok_or(SnapError::NoBounds)?;
            let model = if let Some((_, placement)) =
                proposed.iter().find(|(member_id, _)| *member_id == id)
            {
                self.object(id)
                    .context("Object snap has no member")?
                    .model_with(placement.transform)
            } else {
                instance.transform
            };
            // The projection pushes every position of an effective-LOD
            // primitive's vertex window, including positions no complete
            // drawable polygon references. Bounds must follow the actual
            // geometry, or an unused stray vertex could lift the whole group.
            let referenced: std::collections::HashSet<_> = projection
                .projection
                .polygons
                .iter()
                .filter(|polygon| polygon.mesh_id == instance.mesh_id && polygon.visual)
                .flat_map(|polygon| polygon.vertex_ids.iter().copied())
                .collect();
            let mut member_lowest = f32::INFINITY;
            for vertex in projection.projection.vertices.iter().filter(|vertex| {
                vertex.mesh_id == instance.mesh_id && referenced.contains(&vertex.vertex_id)
            }) {
                let position = model.transform_point3(vertex.position);
                ensure!(
                    position.is_finite(),
                    SnapError::UnsupportedNumericalConfiguration
                );
                member_lowest = member_lowest.min(position.y);
            }
            ensure!(
                member_lowest.is_finite(),
                SnapError::UnsupportedNumericalConfiguration
            );
            ensure_snap_range(member_lowest)?;
            lowest.push(member_lowest);
        }
        Ok(lowest)
    }

    /// Lowest world-space vertex across the given live placements.
    fn group_lowest_y(&self, ids: &[usize]) -> Result<f32> {
        self.group_lowest_y_with(ids, &[])
    }

    /// Lowest world-space vertex after substituting proposed placements.
    ///
    /// Reduction happens only after [`Self::group_member_lowest_y`] validated
    /// every member bound, so the minimum cannot mask an out-of-range peer.
    fn group_lowest_y_with(
        &self,
        ids: &[usize],
        proposed: &[(usize, ObjectTransform)],
    ) -> Result<f32> {
        let lowest = self
            .group_member_lowest_y(ids, proposed)?
            .into_iter()
            .fold(f32::INFINITY, f32::min);
        // Every member bound was finite above, so an empty input is the only
        // way the reduced minimum can stay non-finite.
        ensure!(
            lowest.is_finite(),
            SnapError::UnsupportedNumericalConfiguration
        );
        Ok(lowest)
    }

    fn forward_scene_version(&self) -> u32 {
        self.object_scene
            .as_deref()
            .and_then(|source| std::str::from_utf8(source).ok())
            .and_then(|text| Scene::parse(text).ok())
            .and_then(|scene| {
                scene
                    .elements
                    .iter()
                    .find(|element| element.kind == ElementKind::Geom)
                    .map(|element| element.version)
            })
            .unwrap_or(5)
    }

    #[cfg(test)]
    pub(crate) fn use_stock_prefab_for_test(&self, game_root: &Path) {
        assert!(
            self.knockable
                .set(Ok(Arc::new(
                    crate::knockable::Prefab::load(game_root).unwrap()
                )))
                .is_ok()
        );
    }

    pub(crate) fn knockable_prefab(&self) -> Result<&crate::knockable::Prefab> {
        self.knockable
            .get_or_init(|| {
                crate::knockable::Prefab::load(&self.installation)
                    .map(Arc::new)
                    .map_err(|error| format!("{error:#}"))
            })
            .as_ref()
            .map(Arc::as_ref)
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    pub(crate) fn knockable_preview(
        &self,
    ) -> Result<(&crate::knockable::Prefab, crate::knockable::ConeShape)> {
        let prefab = self.knockable_prefab()?;
        let shape = self.knockable_shape.get_or_init(|| {
            prefab
                .shape(&self.track_geometry)
                .map_err(|error| format!("{error:#}"))
        });
        Ok((
            prefab,
            *shape.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?,
        ))
    }

    pub(crate) fn place_knockable(
        &mut self,
        tag: u32,
        position: Position,
        rotation: Position,
    ) -> Result<ObjectEditResult<'_>> {
        ensure!(
            tag == crate::knockable::CONE,
            "Unknown native knockable prop"
        );
        ensure!(
            self.can_stage_track() || self.can_export_track_loader_package(),
            "Native props require a stageable track"
        );
        ensure!(
            self.objects()
                .filter(|object| object.native_knockable.is_some())
                .count()
                < 125,
            "The native knockable prop pool has 125 slots per race"
        );
        self.knockable_preview()?;
        self.knockable_texture_choice()?;
        let transform = placement_transform(position, rotation)?;
        let id = self.objects.len();
        let mut object = Object::scene_placement(
            id,
            crate::knockable::NAME.to_owned(),
            crate::knockable::NAME.to_owned(),
            tag,
            transform,
        );
        object.source = MeshKey::Knockable(tag);
        object.native_knockable = Some(tag);
        self.objects.push(object);
        self.commit(Edit::Object {
            id,
            before: None,
            after: Some(ObjectTransform::new(transform)),
        });
        self.selected_object_id = Some(id);
        Ok(ObjectEditResult {
            revision: self.revision,
            object: self.object(id),
            changed: true,
        })
    }

    fn has_knockables(&self) -> bool {
        self.objects()
            .any(|object| matches!(object.source, MeshKey::Knockable(_)))
    }

    fn native_geometry_edited(&self) -> bool {
        self.geometry_objects()
            .any(|object| object.native_knockable.is_some() && object.changed())
    }

    fn knockable_texture_choice(&self) -> Result<([u8; 4], bool)> {
        let archive = self
            .textures
            .as_ref()
            .context("No track texture archive is loaded")?;
        let mut reserved: BTreeSet<_> = self
            .imports
            .iter()
            .flat_map(|asset| asset.textures.keys().copied())
            .collect();
        for &index in self
            .replacements
            .keys()
            .filter(|&&index| index < archive.source_count())
        {
            if let Ok(name) = <[u8; 4]>::try_from(archive.state(index, None).name.as_bytes()) {
                reserved.insert(name);
            }
        }
        self.knockable_prefab()?
            .texture_choice(archive.source(), &reserved)
    }
    fn append_knockables(&self, geometry: Vec<u8>) -> Result<Vec<u8>> {
        if !self.has_knockables() {
            return Ok(geometry);
        }
        crate::crp_export::append_knockables(
            &geometry,
            self.knockable_prefab()?,
            self.knockable_texture_choice()?.0,
            self.objects()
                .filter(|object| matches!(object.source, MeshKey::Knockable(_)))
                .map(|object| object.transform),
        )
    }

    pub fn create_object(
        &mut self,
        asset_tag: u32,
        position: Position,
        rotation_degrees: Position,
    ) -> Result<ObjectEditResult<'_>> {
        ensure!(
            self.can_create_objects(),
            self.creation_unavailable_reason()
                .unwrap_or("Object creation is unavailable")
        );
        let asset = self
            .assets
            .iter()
            .find(|asset| asset.tag == asset_tag)
            .with_context(|| format!("Asset tag {asset_tag} is not placeable"))?
            .clone();
        let transform = placement_transform(position, rotation_degrees)?;
        let id = self.push_placement(&asset, transform);
        self.commit(Edit::Object {
            id,
            before: None,
            after: Some(ObjectTransform::new(transform)),
        });
        Ok(ObjectEditResult {
            revision: self.revision,
            object: self.object(id),
            changed: true,
        })
    }

    fn push_placement(&mut self, asset: &LibraryAsset, transform: Transform) -> usize {
        let id = self.objects.len();
        let name = format!("{} ({})", asset.name, asset.fourcc);
        let object = Object::scene_placement(id, name, asset.name.clone(), asset.tag, transform);
        self.objects.push(object);
        id
    }

    pub fn track_id(&self) -> &str {
        &self.files.id
    }

    pub(crate) fn sky_snapshot(&self) -> crate::sky::Snapshot {
        crate::sky::Snapshot {
            root: self.installation.clone(),
            files: self.files.clone(),
            selection: self.sky.clone(),
            environment: self
                .environment
                .as_ref()
                .ok()
                .filter(|s| s.changed())
                .cloned(),
            document_id: self.id.to_string(),
            revision: self.revision,
        }
    }

    pub(crate) fn set_sky(&mut self, after: crate::sky::Selection) -> Result<bool> {
        ensure!(
            self.can_stage_track() || self.can_export_track_loader_package(),
            "Sky edits require a stageable track or an installed Track Loader package"
        );
        if self.sky == after {
            return Ok(false);
        }
        // Each replacement owns one immutable group. Its next edit's 'before'
        // shares that Arc. Redo is discarded by commit; don't charge it twice.
        let retained: usize = self
            .undo
            .iter()
            .map(|edit| match edit {
                Edit::Sky { after, .. } => after.retained_bytes(),
                _ => 0,
            })
            .sum();
        ensure!(
            retained + after.retained_bytes() <= crate::sky::HISTORY_BUDGET,
            "Sky history exceeds 64 MiB; stage and reopen the track first"
        );
        if let Some(package) = &self.files.package {
            package.manifest.clone().with_sky(&after)?;
        }
        self.commit(Edit::Sky {
            before: self.sky.clone(),
            after,
        });
        Ok(true)
    }

    pub fn context(document: Option<&Self>) -> EditorContext<'_> {
        EditorContext {
            document_id: document.map(|document| document.id.to_string()),
            track_id: document.map(Self::track_id),
            revision: document.map(|document| document.revision),
            can_undo: document.is_some_and(Self::can_undo),
            can_redo: document.is_some_and(Self::can_redo),
            selected_camera: document.and_then(Self::selected_camera).cloned(),
        }
    }

    pub fn environment_context(&self) -> serde_json::Value {
        use crate::sky::Selection;
        match &self.sky {
            Selection::Cleared => {
                return serde_json::json!({"supported":false,"reason":"Sky is cleared"});
            }
            Selection::Replace(group) => {
                return match group.environment() {
                    Ok(sky) => sky.context(true),
                    Err(error) => serde_json::json!({"supported":false,"reason":error.to_string()}),
                };
            }
            Selection::Inherit => {}
        }
        match &self.environment {
            Ok(state) => state.context(),
            Err(reason) => serde_json::json!({"supported": false, "reason": reason}),
        }
    }

    fn environment_changed(&self) -> bool {
        self.environment
            .as_ref()
            .is_ok_and(environment::State::changed)
    }

    pub fn set_environment(&mut self, patch: environment::Patch) -> Result<bool> {
        use crate::sky::Selection;
        match &self.sky {
            Selection::Cleared => anyhow::bail!("Sky is cleared"),
            Selection::Replace(group) => {
                let Some(next) = group.patched(patch)? else {
                    return Ok(false);
                };
                return self.set_sky(Selection::Replace(Arc::new(next)));
            }
            Selection::Inherit => {}
        }
        let before = self
            .environment
            .as_ref()
            .map_err(|reason| anyhow::anyhow!("{reason}"))?;
        let Some(after) = before.patched(patch)? else {
            return Ok(false);
        };
        before.check_source(&self.installation, &self.files)?;
        self.commit(Edit::Environment {
            before: before.clone(),
            after,
        });
        Ok(true)
    }

    pub fn selected_camera(&self) -> Option<&Camera> {
        self.selected.and_then(|id| self.cameras.get(id))
    }

    pub(crate) fn uuid(&self) -> Uuid {
        self.id
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn select(&mut self, id: usize) {
        self.selected = self.cameras.get(id).map(|camera| camera.id);
    }

    pub fn move_from_mcp(&mut self, request: MoveRequest) -> Result<MoveResult> {
        self.check_revision(&request.document_id, request.expected_revision)?;
        if self.selected != Some(request.camera_id) {
            return Err(EditConflict.into());
        }
        let mut working = self.working_state();
        let mut result = working.move_camera(request.camera_id, request.position)?;
        working.finish().commit(self);
        result.revision = self.revision;
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn history_depths(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    pub fn history_from_mcp(
        &mut self,
        action: HistoryAction,
        document_id: &str,
        expected_revision: u64,
    ) -> Result<HistoryResult> {
        self.check_revision(document_id, expected_revision)?;
        let changed = match action {
            HistoryAction::Undo if self.can_undo() => {
                self.undo();
                true
            }
            HistoryAction::Redo if self.can_redo() => {
                self.redo();
                true
            }
            HistoryAction::Undo | HistoryAction::Redo => false,
        };
        Ok(HistoryResult {
            document_id: self.id.to_string(),
            revision: self.revision,
            changed,
            can_undo: self.can_undo(),
            can_redo: self.can_redo(),
        })
    }

    pub fn move_selected(&mut self, position: Position) -> Result<MoveResult> {
        validate_position(position)?;
        let camera = self.selected_camera().context("Select a camera first")?;
        let prepared = self.prepare_camera_move(camera.id, position)?;
        if let Some(edit) = prepared.edit {
            self.commit(edit);
        }
        Ok(MoveResult {
            revision: self.revision,
            position: prepared.position,
            changed: prepared.changed,
        })
    }

    fn prepare_camera_move(
        &self,
        camera_id: usize,
        position: Position,
    ) -> Result<PreparedCameraMove> {
        validate_position(position)?;
        let camera = self
            .cameras
            .get(camera_id)
            .context("Camera does not exist")?;
        let changed = camera.position != position;
        let edit = changed.then_some(Edit::Camera(Move {
            id: camera_id,
            before: camera.position,
            after: position,
        }));
        Ok(PreparedCameraMove {
            edit,
            position,
            changed,
        })
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn edit_edge(
        &mut self,
        id: usize,
        endpoints: [Position; 2],
        material: Option<u8>,
    ) -> Result<bool> {
        let before = self
            .edges
            .as_ref()
            .and_then(|edges| edges.get(id))
            .context("Select an existing collision edge")?;
        let affected = self.replace_edges(&[collision_edges::EdgeReplacement {
            id,
            endpoints: collision_edges::endpoints_differ(before, endpoints).then_some(endpoints),
            material,
        }])?;
        Ok(!affected.is_empty())
    }

    pub fn replace_edges(
        &mut self,
        replacements: &[collision_edges::EdgeReplacement],
    ) -> Result<Vec<usize>> {
        let prepared = self.prepare_edge_replacements(replacements)?;
        let affected = prepared.affected;
        if prepared.changed {
            self.commit(Edit::Edges(prepared.edit));
        }
        Ok(affected)
    }

    /// Appends validated records as one undoable edit and returns their new
    /// dense IDs in this revision.
    pub fn add_edges(&mut self, additions: &[collision_edges::EdgeAddition]) -> Result<Vec<usize>> {
        let prepared = self.prepare_edge_additions(additions)?;
        let affected = prepared.affected;
        self.commit(Edit::Edges(prepared.edit));
        Ok(affected)
    }

    /// Removes validated records as one undoable edit, compacts survivors and
    /// remaps the edge selection.
    pub fn delete_edges(&mut self, ids: &[usize]) -> Result<Vec<usize>> {
        let prepared = self.prepare_edge_deletions(ids)?;
        let affected = prepared.affected;
        self.commit(Edit::Edges(prepared.edit));
        Ok(affected)
    }

    fn prepare_edge_replacements(
        &self,
        replacements: &[collision_edges::EdgeReplacement],
    ) -> Result<PreparedEdges> {
        let mutation = self
            .edges
            .as_ref()
            .context("The active track has no EDG collision records")?
            .prepare_replacements(replacements)?;
        Ok(PreparedEdges {
            edit: mutation.edit,
            affected: mutation.affected,
            changed: mutation.changed,
        })
    }

    fn prepare_edge_additions(
        &self,
        additions: &[collision_edges::EdgeAddition],
    ) -> Result<PreparedEdges> {
        let mutation = self
            .edges
            .as_ref()
            .context("The active track has no EDG collision records")?
            .prepare_additions(additions, self.selected_edge)?;
        Ok(PreparedEdges {
            edit: mutation.edit,
            affected: mutation.affected,
            changed: mutation.changed,
        })
    }

    fn prepare_edge_deletions(&self, ids: &[usize]) -> Result<PreparedEdges> {
        let mutation = self
            .edges
            .as_ref()
            .context("The active track has no EDG collision records")?
            .prepare_deletions(ids, self.selected_edge)?;
        Ok(PreparedEdges {
            edit: mutation.edit,
            affected: mutation.affected,
            changed: mutation.changed,
        })
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo and redo stack depths. Test support for asserting that one MCP
    /// batch produced exactly one history entry.
    #[cfg(test)]
    pub(crate) fn history_lengths(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    /// Number of reversible edits in the newest undo entry when it is a
    /// compound batch. Test support for inspecting published envelopes.
    #[cfg(test)]
    pub(crate) fn last_undo_compound_len(&self) -> Option<usize> {
        match self.undo.last() {
            Some(Edit::Compound(edits)) => Some(edits.len()),
            _ => None,
        }
    }

    /// Effective forward-scene bytes. Test support for asserting that history
    /// restores the exact scene after a mesh edit.
    #[cfg(test)]
    pub(crate) fn scene_bytes_for_test(&self) -> Result<Vec<u8>> {
        self.scene_bytes()
    }

    pub fn undo(&mut self) {
        if let Some(edit) = self.undo.pop() {
            self.apply(&edit, false);
            self.redo.push(edit);
            self.revision += 1;
        }
    }

    pub fn redo(&mut self) {
        if let Some(edit) = self.redo.pop() {
            self.apply(&edit, true);
            self.undo.push(edit);
            self.revision += 1;
        }
    }

    fn commit(&mut self, edit: Edit) {
        self.apply(&edit, true);
        self.undo.push(edit);
        self.redo.clear();
        self.revision += 1;
    }

    fn apply(&mut self, edit: &Edit, forward: bool) {
        match *edit {
            Edit::Compound(ref edits) => {
                if forward {
                    for edit in edits {
                        self.apply(edit, true);
                    }
                } else {
                    for edit in edits.iter().rev() {
                        self.apply(edit, false);
                    }
                }
            }
            Edit::Edges(ref edit) => {
                let selection = edit.selection(forward);
                self.edges
                    .as_mut()
                    .expect("Edge history has an EDG")
                    .apply(edit, forward);
                if let Some(selection) = selection {
                    self.selected_edge = selection;
                }
            }
            Edit::IntroCamera {
                ref before,
                ref after,
            } => {
                self.intro_cameras = Arc::clone(if forward { after } else { before });
            }
            Edit::Sky {
                ref before,
                ref after,
            } => {
                self.sky = if forward { after } else { before }.clone();
            }
            Edit::Environment {
                ref before,
                ref after,
            } => {
                self.environment = Ok(if forward { after } else { before }.clone());
            }
            Edit::Gameplay {
                ref before,
                ref after,
            } => {
                self.gameplay = Arc::clone(if forward { after } else { before });
            }
            Edit::CircuitRoad {
                ref before,
                ref after,
            } => self.apply_circuit_road(if forward { after } else { before }),
            Edit::Camera(ref movement) => {
                self.cameras[movement.id].position = if forward {
                    movement.after
                } else {
                    movement.before
                };
            }
            Edit::Object { id, before, after } => {
                let state = if forward { after } else { before };
                let object = &mut self.objects[id];
                object.deleted = state.is_none();
                if let Some(placement) = state {
                    object.set_placement(placement);
                }
            }
            Edit::Mesh {
                object_id,
                ref before,
                ref after,
            } => {
                let binding = if forward { after } else { before };
                self.objects[object_id].source = binding.source;
                if let Some(asset) = &binding.asset {
                    debug_assert_eq!(binding.source, MeshKey::Scn(asset.tag()));
                    self.mesh_assets.insert(asset.tag(), asset.clone());
                } else if let Some(asset) = (if forward { before } else { after }).asset.as_ref()
                    && !self.mesh_tag_shared_by_other_placement(asset.tag(), object_id)
                {
                    self.mesh_assets.remove(&asset.tag());
                }
                // A retarget or private asset version changes visual library
                // content. Bumping the visual generation makes the viewport
                // rebuild its draw cache on commit, undo and redo, sharing the
                // refresh path an import already uses.
                self.import_generation += 1;
            }
            Edit::Texture {
                index,
                ref before,
                ref after,
            } => {
                if let Some(image) = if forward { after } else { before } {
                    self.replacements.insert(index, image.clone());
                } else {
                    self.replacements.remove(&index);
                }
            }
            Edit::GroupTransform { ref members } | Edit::GroundSnap(ref members) => {
                for member in members {
                    self.objects[member.id].set_placement(if forward {
                        member.after
                    } else {
                        member.before
                    });
                }
            }
            Edit::Clone { ref placements } => {
                for &(id, placement) in placements {
                    let object = &mut self.objects[id];
                    object.deleted = !forward;
                    if forward {
                        object.set_placement(placement);
                    }
                }
            }
            Edit::Import {
                ref assets,
                mut first_texture,
                first_placement,
            } => {
                let catalog = self
                    .textures
                    .as_mut()
                    .expect("Imported asset has a texture archive");
                if forward {
                    for asset in assets {
                        self.assets.push(asset.library.clone());
                        catalog.register_asset(asset, first_texture);
                        first_texture += asset.textures.len();
                        self.imports.push(asset.clone());
                    }
                } else {
                    for asset in assets.iter().rev() {
                        self.assets.pop();
                        catalog.unregister_asset(asset);
                        self.imports.pop();
                    }
                }
                for object in &mut self.objects[first_placement..first_placement + assets.len()] {
                    object.deleted = !forward;
                }
                self.import_generation += 1;
            }
        }
    }

    fn camera_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.original.len());
        let mut cursor = 0;
        for camera in &self.cameras {
            for (axis, token) in camera.tokens.iter().enumerate() {
                if camera.original[axis] == camera.position[axis] {
                    continue;
                }
                bytes.extend_from_slice(&self.original[cursor..token.start]);
                write!(bytes, "{}", camera.position[axis])?;
                cursor = token.end;
            }
        }
        bytes.extend_from_slice(&self.original[cursor..]);
        let parsed =
            Scene::parse(std::str::from_utf8(&bytes)?).context("Cannot reparse camera scene")?;
        ensure!(
            parsed
                .of_kind(&ElementKind::Camera)
                .map(|camera| camera.position)
                .eq(self.cameras.iter().map(|camera| camera.position)),
            "Camera coordinates did not round-trip"
        );
        Ok(bytes)
    }

    pub(crate) fn intro_cameras(&self) -> Result<Vec<crate::intro_camera::IntroClip>> {
        let mut bytes = crate::crp_export::read_intro_cameras(&self.track_geometry)?;
        for (&slot, data) in self.intro_cameras.iter() {
            if slot == bytes.len() {
                bytes.push(data.clone());
            } else {
                *bytes
                    .get_mut(slot)
                    .context("Intro camera slot no longer exists")? = data.clone();
            }
        }
        bytes
            .iter()
            .map(|bytes| crate::intro_camera::IntroClip::decode(bytes))
            .collect()
    }

    pub(crate) fn set_intro_camera(
        &mut self,
        slot: usize,
        clip: crate::intro_camera::IntroClip,
    ) -> Result<bool> {
        let base = crate::crp_export::read_intro_cameras(&self.track_geometry)?;
        ensure!(slot < base.len().max(1), "Intro camera slot does not exist");
        let bytes = clip.encode()?;
        let current = self.intro_cameras.get(&slot).or_else(|| base.get(slot));
        if current == Some(&bytes) {
            return Ok(false);
        }
        let mut after = self.intro_cameras.as_ref().clone();
        if base.get(slot) == Some(&bytes) {
            after.remove(&slot);
        } else {
            after.insert(slot, bytes);
        }
        self.commit(Edit::IntroCamera {
            before: self.intro_cameras.clone(),
            after: Arc::new(after),
        });
        Ok(true)
    }

    /// Discard this session's edit. For a newly created slot this removes it;
    /// for an inherited slot it restores the native payload byte for byte.
    pub(crate) fn reset_intro_camera(&mut self, slot: usize) -> Result<bool> {
        let base = crate::crp_export::read_intro_cameras(&self.track_geometry)?;
        ensure!(slot < base.len().max(1), "Intro camera slot does not exist");
        let mut after = self.intro_cameras.as_ref().clone();
        if after.remove(&slot).is_none() {
            return Ok(false);
        }
        self.commit(Edit::IntroCamera {
            before: self.intro_cameras.clone(),
            after: Arc::new(after),
        });
        Ok(true)
    }

    fn camera_positions(&self) -> impl Iterator<Item = Position> + '_ {
        self.cameras.iter().map(|camera| camera.position)
    }

    fn cameras_changed(&self) -> bool {
        match &self.saved_cameras {
            Some(saved) => self.camera_positions().ne(saved.state.iter().copied()),
            None => self
                .cameras
                .iter()
                .any(|camera| camera.position != camera.original),
        }
    }

    /// Whether the real document differs from its saved baselines, EDG source
    /// or gameplay baseline. This must not be called on a working copy: save
    /// baselines, textures and imports are intentionally absent there, so the
    /// answer would be meaningless. Use [`WorkingState::differs_from`] before
    /// publishing a prepared batch instead.
    pub fn has_unsaved_changes(&self) -> bool {
        self.has_in_place_changes()
            || self.has_edge_changes()
            || self.gameplay.route.is_some()
            || !self.gameplay.installed_surfaces.is_empty()
            || self.gameplay.native_road != self.saved_native_road
            || self.sky.changed()
            || !self.intro_cameras.is_empty()
            || self.has_knockables()
            || self.environment_changed()
    }

    /// Compares the state that the batch edit allowlist can change. Revision,
    /// history, textures, assets and imports are excluded. The dense edge
    /// selection is included: a topology edit can change it even when the
    /// serialized EDG bytes return to their initial value. Object sources and
    /// private mesh versions are included because a mesh edit changes both
    /// even when every placement transform stays put.
    fn editable_state_differs(&self, other: &Self) -> bool {
        self.cameras.len() != other.cameras.len()
            || self.camera_positions().ne(other.camera_positions())
            || self.objects.len() != other.objects.len()
            || self.objects.iter().zip(&other.objects).any(|(a, b)| {
                a.deleted != b.deleted || a.source != b.source || a.transform != b.transform
            })
            || self.mesh_assets != other.mesh_assets
            || Self::edges_differ(self.edges.as_ref(), other.edges.as_ref())
            || self.selected_edge != other.selected_edge
            || self.gameplay_differs(other)
    }

    fn edges_differ(a: Option<&CollisionEdges>, b: Option<&CollisionEdges>) -> bool {
        match (a, b) {
            (None, None) => false,
            (Some(a), Some(b)) => match (a.serialize(), b.serialize()) {
                (Ok(a), Ok(b)) => a != b,
                _ => true,
            },
            _ => true,
        }
    }

    /// Compares only the effective geometry bytes, which is all the current
    /// allowlist can change. Racing lines, the exact start position and the
    /// race direction are not compared: any future union operation that
    /// touches them must extend [`WorkingState::differs_from`] as well, or a
    /// net cancellation would silently discard a real change.
    fn gameplay_differs(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.gameplay, &other.gameplay) {
            return false;
        }
        match (
            self.gameplay_geometry_bytes(),
            other.gameplay_geometry_bytes(),
        ) {
            (Ok(a), Ok(b)) => a != b,
            _ => true,
        }
    }

    pub(crate) fn racing_line(
        &self,
        direction: crate::circuit_gameplay::Direction,
    ) -> Result<crate::circuit_gameplay::EffectiveRacingLine> {
        use crate::circuit_gameplay::{self, EffectiveRacingLine};

        if let Some(route) = self.generated_circuit()? {
            return circuit_gameplay::read_generated_racing_line(&route, direction)
                .map(EffectiveRacingLine::Generated);
        }
        circuit_gameplay::read_native_racing_line(
            &self.installation,
            &self.files,
            direction,
            self.native_slice_count(),
        )
        .map(EffectiveRacingLine::Native)
    }

    fn native_slice_count(&self) -> Option<usize> {
        let bytes = nfs_formats::refpack::maybe_decompress(&self.track_geometry).ok()?;
        let crp = nfs_formats::crp::Crp::parse(&bytes).ok()?;
        let entry = crp.level.iter().find(|entry| entry.is_level(b"SimD"))?;
        usize::try_from(entry.b()).ok()
    }

    pub fn has_edge_changes(&self) -> bool {
        self.edges.as_ref().is_some_and(CollisionEdges::changed)
    }

    pub fn has_in_place_changes(&self) -> bool {
        self.circuit_road.is_none()
            && (self.gameplay.native_road != self.saved_native_road
                || self.cameras_changed()
                || objects_changed(self.scene_objects(), &self.saved_scene)
                || self.geometry_objects_changed()
                || self.textures_changed()
                || self.imports_changed()
                || self.mesh_assets_changed())
    }

    fn imports_changed(&self) -> bool {
        self.imports.len() != self.saved_imports.len()
            || self
                .imports
                .iter()
                .zip(&self.saved_imports)
                .any(|(current, saved)| !Arc::ptr_eq(current, saved))
    }

    fn textures_changed(&self) -> bool {
        let replacements = self.current_replacements();
        match &self.saved_textures {
            Some(saved) => replacements != saved.state,
            None => !replacements.is_empty(),
        }
    }

    pub fn has_pending_textures(&self) -> bool {
        self.independent_replacements() != self.exported_textures
    }

    fn independent_replacements(&self) -> Replacements {
        let count = self
            .textures
            .as_ref()
            .map_or(0, TextureCatalog::source_count);
        self.replacements
            .range(..count)
            .map(|(&index, pixels)| (index, pixels.clone()))
            .collect()
    }

    fn current_replacements(&self) -> Replacements {
        let count = self
            .textures
            .as_ref()
            .map_or(0, TextureCatalog::source_count)
            + self
                .imports
                .iter()
                .map(|asset| asset.textures.len())
                .sum::<usize>();
        self.replacements
            .range(..count)
            .map(|(&index, pixels)| (index, pixels.clone()))
            .collect()
    }

    pub fn export_textures(&mut self, parent: &Path) -> Result<PathBuf> {
        let catalog = self
            .textures
            .as_ref()
            .context("No track texture archive is loaded")?;
        let parent = parent
            .canonicalize()
            .context("Cannot open staging directory")?;
        let installation = self
            .installation
            .canonicalize()
            .context("Cannot open source installation")?;
        ensure!(
            !parent.starts_with(installation),
            "Choose a staging directory outside the source installation"
        );
        let replacements = self.independent_replacements();
        let bytes = crate::fsh_export::write(catalog.source(), &replacements)
            .context("Cannot serialize track texture archive")?;
        let snapshot = tempfile::Builder::new()
            .prefix("track-textures-")
            .tempdir_in(parent)
            .context("Cannot create texture snapshot")?;
        let path = snapshot.path().join(&self.files.fsh);
        let directory = path.parent().context("Invalid texture archive path")?;
        fs::create_dir_all(directory).context("Cannot create staged track directories")?;
        let mut pending =
            tempfile::NamedTempFile::new_in(directory).context("Cannot create staging file")?;
        pending
            .write_all(&bytes)
            .context("Cannot write staged texture archive")?;
        pending
            .as_file()
            .sync_all()
            .context("Cannot flush staged texture archive")?;
        pending
            .persist_noclobber(&path)
            .context("Cannot publish staged texture archive")?;
        let _ = snapshot.keep();
        self.exported_textures = replacements;
        Ok(path)
    }

    pub fn can_stage_track(&self) -> bool {
        self.can_import_objects()
            || ((self.gameplay.changed() || self.environment.is_ok()) && self.textures.is_some())
            || (self.edges.is_some() && self.files.edg.is_some() && self.textures.is_some())
    }

    pub fn stage_track(&self, parent: &Path) -> Result<PathBuf> {
        self.stage_track_for(parent, &[])
    }

    pub fn is_generated_circuit(&self) -> bool {
        self.installation.join(self.files.marker()).is_file()
    }

    pub fn can_export_track_loader_package(&self) -> bool {
        self.files.package.is_some() || self.is_generated_circuit()
    }

    pub fn package_metadata(&self) -> Option<crate::enhanced_export::Metadata> {
        self.files
            .package
            .as_ref()
            .map(|package| package.manifest.metadata())
    }

    fn staging_parent(&self, parent: &Path) -> Result<PathBuf> {
        let parent = parent
            .canonicalize()
            .context("Cannot open staging directory")?;
        ensure!(
            !parent.starts_with(self.installation.canonicalize()?),
            "Choose a staging directory outside the source installation"
        );
        Ok(parent)
    }

    fn prepare_track_snapshot(
        &self,
        parent: &Path,
        targets: &[crate::circuit_registration::Target],
        racer_count: usize,
        distributable: bool,
        collision: Option<&crate::runoff::Options>,
    ) -> Result<StagedTrack> {
        use crate::circuit_registration as registration;
        ensure!(
            self.can_stage_track(),
            "This track has no editable forward scene or EDG"
        );
        let parent = self.staging_parent(parent)?;
        let marker = crate::circuit::marker(&self.files.id);
        let circuit = self.generated_circuit()?;
        let generated = circuit.is_some();
        ensure!(
            generated || targets.is_empty(),
            "Registration requires a generated circuit"
        );
        let crp = self.gameplay_geometry_bytes()?;
        let (crp, baked) = if let Some(circuit) = &circuit {
            crate::crp_export::static_circuit(
                &crp,
                &crp,
                &self.files.id,
                &self.objects,
                circuit.use_imported_road,
            )
            .with_context(|| format!("Circuit geometry {}", self.files.geometry.display()))?
        } else {
            (crp, Default::default())
        };
        let crp = self.append_knockables(crp)?;
        let fsh = self.texture_bytes(distributable)?;
        self.validate_import_textures(&fsh)?;
        let native_path = |current: &Path, suffix| {
            if self.files.package.is_some() {
                crate::import::package_track_path(&self.files.id, suffix)
            } else {
                current.to_owned()
            }
        };
        let mut resources = vec![
            (native_path(&self.files.geometry, ".crp"), crp),
            (native_path(&self.files.fsh, ".fsh"), fsh),
        ];
        let active_road = circuit
            .as_ref()
            .filter(|circuit| {
                self.gameplay.route.is_some()
                    || circuit.gameplay.start_position.is_some()
                    || circuit.gameplay.direction.is_some()
            })
            .map(|circuit| circuit.prepare_road())
            .transpose()?;
        let active_gameplay = active_road.as_ref().map(|road| &road.gameplay);
        if let Some((path, _)) = self
            .files
            .object_scene
            .as_ref()
            .zip(self.object_scene.as_ref())
        {
            let scene = crate::objects::write_scn_without(
                self.object_scene
                    .as_deref()
                    .context("Missing forward scene")?,
                self.scene_objects(),
                |object| matches!(object.source, MeshKey::Scn(tag) if baked.contains(&tag)),
            )?;
            let path = native_path(path, "_fstart.scn");
            if generated {
                let backwards = active_gameplay.map_or_else(
                    || {
                        if let Some(package) = &self.files.package {
                            let backwards =
                                crate::import::package_track_path(&self.files.id, "_bstart.scn");
                            if let Some(source) = package.resource(&backwards) {
                                return Ok(fs::read(self.installation.join(source))?);
                            }
                        }
                        Ok(scene.clone())
                    },
                    |gameplay| {
                        crate::circuit_gameplay::merge_start_scene(&scene, &gameplay.scenes[1])
                    },
                )?;
                resources.push((
                    path.with_file_name(format!("{}_bstart.scn", self.files.id)),
                    backwards,
                ));
            }
            let scene = if let Some(gameplay) = active_gameplay {
                crate::circuit_gameplay::merge_start_scene(&scene, &gameplay.scenes[0])?
            } else {
                scene
            };
            resources.push((path, scene));
        }
        if let Some((path, edges)) = self.files.edg.as_ref().zip(self.edges.as_ref()) {
            resources.push((native_path(path, ".edg"), edges.serialize()?));
        }
        if generated {
            if let Some(path) = &self.files.camera_scene {
                resources.push((native_path(path, "_cameras.scn"), self.camera_bytes()?));
            }
            let mut registrations = registration::registrations(&self.installation)?;
            if !targets.is_empty() {
                registrations.retain(|entry| entry.directory.as_os_str().is_empty());
            }
            let mut paths = Vec::new();
            if let (Some(circuit), Some(road)) = (&self.gameplay.route, &active_road) {
                resources.push((marker, serde_json::to_vec(circuit.as_ref())?));
                for (index, bytes) in road.gameplay.lines.iter().enumerate() {
                    resources.push((
                        crate::circuit::line_path(&self.files.id, index != 0),
                        bytes.clone(),
                    ));
                }
            } else {
                resources.push((
                    marker,
                    fs::read(self.installation.join(self.files.marker()))?,
                ));
                paths.extend(
                    [false, true].map(|reverse| crate::circuit::line_path(&self.files.id, reverse)),
                );
            }
            // A staged package without a registration manifest carries track
            // resources only. Copying the catalogue alone would demand a locale
            // table that the package does not ship.
            resources.extend(registration::saved_files(
                &self.installation,
                &registrations,
            )?);
            if !distributable && self.files.package.is_some() {
                let (primary, files) = registration::prepare(
                    &registration::Target {
                        installation: self.installation.clone(),
                        save_directory: None,
                    },
                    &self.files.id,
                    PathBuf::new(),
                )?;
                registrations.push(primary);
                resources.extend(files);
            }
            registration::add_targets(
                &mut resources,
                &mut registrations,
                targets,
                &self.files.id,
                &parent,
            )?;
            if !registrations.is_empty() {
                resources.push(registration::manifest(&registrations)?);
            }
            for suffix in crate::circuit::EXTRA_FILES {
                let path = crate::import::package_track_path(&self.files.id, suffix);
                if *suffix == ".map"
                    && let (Some(_), Some(road)) = (&self.circuit_road, &active_road)
                {
                    resources.push((path, road.map.to_vec()));
                } else {
                    paths.push(path);
                }
            }
            if !self.sky.changed() && self.environment.is_err() {
                paths.extend(
                    crate::circuit::SKY_EXTENSIONS
                        .iter()
                        .filter_map(|extension| {
                            let path = crate::circuit::sky_path(&self.files.id, extension);
                            self.files
                                .source_path(&path)
                                .is_some_and(|source| self.installation.join(source).is_file())
                                .then_some(path)
                        }),
                );
            }
            for path in paths {
                let source = self
                    .files
                    .source_path(&path)
                    .with_context(|| format!("Missing circuit resource {}", path.display()))?;
                let bytes = fs::read(self.installation.join(source))
                    .with_context(|| format!("Missing circuit resource {}", path.display()))?;
                resources.push((path, bytes));
            }
        }
        if !self.sky.changed()
            && let Ok(state) = &self.environment
        {
            resources.extend(state.snapshot(&self.installation, &self.files)?);
        }
        let snapshot = tempfile::Builder::new()
            .prefix(".track-pending-")
            .tempdir_in(&parent)?;
        for (relative, bytes) in resources {
            let path = snapshot.path().join(relative);
            fs::create_dir_all(path.parent().context("Invalid staged track path")?)?;
            let mut file = fs::File::create(path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        self.sky.stage(snapshot.path(), &self.files.id)?;
        self.stage_native_markers(
            &snapshot
                .path()
                .join(native_path(&self.files.geometry, ".crp")),
            !generated,
        )?;
        let (validation_slices, validation_prepared) = match &circuit {
            Some(circuit) => (circuit.slices()?, Some(circuit.prepare_gameplay()?)),
            None => (Vec::new(), None),
        };
        let input = crate::validation::PackageInput {
            root: snapshot.path(),
            track_id: &self.files.id,
            circuit: circuit.as_deref(),
            slices: &validation_slices,
            gameplay: circuit.as_ref().map(|circuit| &circuit.gameplay),
            prepared: validation_prepared.as_ref(),
            source_installation: self
                .files
                .package
                .is_none()
                .then_some(self.installation.as_path()),
            source_track_id: self
                .files
                .package
                .is_none()
                .then_some(self.files.id.as_str()),
            primary_target: None,
            targets,
            racer_count,
            collision: None,
            visual: None,
        };
        let collision = collision
            .map(|options| {
                let route = circuit
                    .as_deref()
                    .context("Runoff export requires a generated circuit")?;
                crate::runoff::stage(snapshot.path(), route, options)
            })
            .transpose()?;
        let mut report = if distributable {
            crate::validation::validate_distributable(snapshot.path(), &self.files.id)
        } else {
            crate::validation::validate(&input)
        };
        self.add_blend_warning(&mut report);
        crate::validation::write_report(snapshot.path(), &report)?;
        Ok(StagedTrack {
            snapshot,
            report,
            collision,
        })
    }

    fn add_blend_warning(&self, report: &mut crate::validation::ValidationReport) {
        if self
            .imports
            .iter()
            .flat_map(|asset| asset.materials.values())
            .any(|material| material.alpha_mode == object_import::AlphaMode::Blend)
        {
            report
                .diagnostics
                .push(crate::validation::Diagnostic::warning(
                    "track_alpha_blend",
                    object_import::BLEND_WARNING,
                ));
            report.warning_count += 1;
        }
    }

    // World transforms/deletion alter positions, normals, bounds or remove
    // draws, not the remaining diffuse or sampler bindings. Road subdivision,
    // physics-only material clones, CmAn and native props likewise preserve
    // them. New materials/private meshes and regenerated roads need proof.
    fn marker_semantics_preserved(&self) -> bool {
        self.gameplay.route.is_none()
            && self.circuit_road.is_none()
            && self.imports.is_empty()
            && !self.mesh_assets_changed()
    }
    fn stage_native_markers(&self, destination: &Path, native_pipeline: bool) -> Result<()> {
        crate::enhanced_export::preserve_geometry_markers_from_snapshot(
            &self.installation.join(&self.files.geometry),
            self.saved_geometry
                .as_ref()
                .map_or(self.track_geometry.as_slice(), |s| s.bytes.as_slice()),
            destination,
            native_pipeline && self.marker_semantics_preserved(),
        )
    }

    fn prepare_installed_export(
        &self,
        package: &InstalledPackage,
        parent: &Path,
    ) -> Result<StagedTrack> {
        let parent = self.staging_parent(parent)?;
        let snapshot = tempfile::Builder::new()
            .prefix(".track-pending-")
            .tempdir_in(parent)?;
        let mut edits = BTreeMap::<&Path, Vec<u8>>::new();
        let mut add_edit = |path, bytes| -> Result<()> {
            if let Some(previous) = edits.insert(path, bytes) {
                ensure!(
                    edits[path] == previous,
                    "The manifest shares {} between separately edited resources",
                    path.display()
                );
            }
            Ok(())
        };
        let imports_changed = self.imports_changed();
        if self.gameplay.changed()
            || self.gameplay.native_road != self.saved_native_road
            || imports_changed
            || self.geometry_objects_changed()
            || !self.intro_cameras.is_empty()
            || self.has_knockables()
        {
            add_edit(
                self.files.geometry.as_path(),
                self.append_knockables(self.gameplay_geometry_bytes()?)?,
            )?;
        }
        if imports_changed || self.textures_changed() || self.has_knockables() {
            let fsh = self.texture_bytes(true)?;
            self.validate_import_textures(&fsh)?;
            add_edit(self.files.fsh.as_path(), fsh)?;
        }
        if let Some(path) = self.files.object_scene.as_deref()
            && (imports_changed || objects_changed(self.scene_objects(), &self.saved_scene))
        {
            add_edit(path, self.scene_bytes()?)?;
        }
        if let Some(path) = self.files.camera_scene.as_deref()
            && self.cameras_changed()
        {
            add_edit(path, self.camera_bytes()?)?;
        }
        if let Some((path, edges)) = self.files.edg.as_deref().zip(self.edges.as_ref())
            && edges.changed()
        {
            add_edit(path, edges.serialize()?)?;
        }
        if !self.sky.changed()
            && let Ok(state) = &self.environment
        {
            for (native, bytes) in state.snapshot(&self.installation, &self.files)? {
                let relative = package.resource(&native).context("Missing Sky resource")?;
                add_edit(relative, bytes)?;
            }
        }
        for (native, name) in package.manifest.files() {
            if self.sky.changed()
                && crate::circuit::SKY_EXTENSIONS
                    .iter()
                    .any(|ext| crate::circuit::sky_path(&self.files.id, ext) == native)
            {
                continue;
            }
            let relative = package
                .resource(&native)
                .with_context(|| format!("Missing package file {name}"))?;
            let destination = snapshot.path().join(native);
            fs::create_dir_all(destination.parent().context("Invalid staged track path")?)?;
            if let Some(bytes) = edits.get(relative) {
                fs::write(&destination, bytes)
                    .with_context(|| format!("Cannot stage package file {name}"))?;
            } else {
                fs::copy(self.installation.join(relative), &destination)
                    .with_context(|| format!("Cannot copy package file {name}"))?;
            }
        }
        self.stage_native_markers(
            &snapshot
                .path()
                .join(crate::import::package_track_path(&self.files.id, ".crp")),
            true,
        )?;
        self.sky.stage(snapshot.path(), &self.files.id)?;
        let mut report = crate::validation::validate_distributable(snapshot.path(), &self.files.id);
        self.add_blend_warning(&mut report);
        Ok(StagedTrack {
            snapshot,
            report,
            collision: None,
        })
    }

    pub fn stage_track_for(
        &self,
        parent: &Path,
        targets: &[crate::circuit_registration::Target],
    ) -> Result<PathBuf> {
        let staged = self.prepare_track_snapshot(
            parent,
            targets,
            crate::validation::DEFAULT_RACER_COUNT,
            false,
            None,
        )?;
        if !staged.report.publishable {
            let package = staged.snapshot.keep();
            return Err(crate::validation::ValidationFailed::new(staged.report, package).into());
        }
        let parent = parent
            .canonicalize()
            .context("Cannot open staging directory")?;
        let path = parent.join(format!("track-{}-{}", self.files.id, Uuid::new_v4()));
        crate::file_transaction::publish_snapshot(staged.snapshot.path(), &path)
            .context("Cannot publish track snapshot")?;
        Ok(path)
    }

    /// Export a redistributable Track Loader package from a freshly validated snapshot.
    pub fn export_enhanced_package(
        &self,
        parent: &Path,
        metadata: &crate::enhanced_export::Metadata,
    ) -> Result<crate::enhanced_export::Export> {
        Ok(self.export_with_collision(parent, metadata, None)?.0)
    }

    pub(crate) fn export_with_collision(
        &self,
        parent: &Path,
        metadata: &crate::enhanced_export::Metadata,
        collision: Option<&crate::runoff::Options>,
    ) -> Result<(crate::enhanced_export::Export, Option<crate::runoff::Stats>)> {
        ensure!(
            collision.is_none() || self.is_generated_circuit(),
            "Runoff export requires a generated circuit"
        );
        ensure!(
            self.can_export_track_loader_package(),
            "Track Loader package export requires a generated circuit or an installed CustomTracks package"
        );
        crate::enhanced_export::validate(&self.files.id, metadata)?;
        let installed = self
            .files
            .package
            .as_ref()
            .map(|package| package.refresh(&self.installation))
            .transpose()?;
        let StagedTrack {
            snapshot,
            mut report,
            collision,
        } = match &installed {
            Some(package) if !self.is_generated_circuit() => {
                self.prepare_installed_export(package, parent)?
            }
            _ => self.prepare_track_snapshot(
                parent,
                &[],
                crate::validation::DEFAULT_RACER_COUNT,
                true,
                collision,
            )?,
        };
        if installed.is_none()
            || self
                .installation
                .join(crate::circuit_registration::CATALOGUE)
                .try_exists()?
        {
            report.merge(crate::validation::validate_stock_identity(
                &self.files.id,
                &metadata.name,
                &self.installation,
            ));
        }
        crate::validation::write_report(snapshot.path(), &report)?;
        if !report.publishable {
            let package = snapshot.keep();
            return Err(crate::validation::ValidationFailed::new(report, package).into());
        }
        let archive = match installed {
            Some(package) => crate::enhanced_export::export_installed(
                snapshot.path(),
                package.manifest.with_sky(&self.sky)?,
                metadata,
                parent,
                report,
            ),
            None => crate::enhanced_export::export(
                snapshot.path(),
                &self.files.id,
                metadata,
                parent,
                report,
            ),
        }?;
        Ok((archive, collision))
    }

    /// Validate the active document's staged output without publishing it.
    pub fn validate_staged_for(
        &self,
        parent: &Path,
        targets: &[crate::circuit_registration::Target],
        racer_count: usize,
    ) -> Result<(crate::validation::ValidationReport, PathBuf)> {
        let staged = self.prepare_track_snapshot(parent, targets, racer_count, false, None)?;
        let package = staged.snapshot.keep();
        Ok((staged.report, package))
    }

    fn scene_bytes(&self) -> Result<Vec<u8>> {
        let source = self
            .object_scene
            .as_ref()
            .context("This track has no editable forward scene")?;
        crate::objects::write_scn_objects(source, self.objects.iter())
    }

    fn geometry_bytes(&self) -> Result<Vec<u8>> {
        let crp = crate::crp_export::write(&self.track_geometry, &self.objects)?;
        let crp = crate::crp_export::append_assets(&crp, &self.imports)?;
        self.append_mesh_assets(&crp)
    }

    fn texture_bytes(&self, enhanced: bool) -> Result<Vec<u8>> {
        let catalog = self
            .textures
            .as_ref()
            .context("No track texture archive is loaded")?;
        let textures = self.imports.iter().flat_map(|asset| {
            asset
                .textures
                .iter()
                .map(|(name, pixels)| (name, pixels.as_ref()))
        });
        let donor = self
            .has_knockables()
            .then(|| self.knockable_prefab())
            .transpose()?;
        let donor_texture = donor.map(|_| self.knockable_texture_choice()).transpose()?;
        let fsh = crate::fsh_export::append_entries(
            catalog.source(),
            textures.chain(
                donor_texture
                    .as_ref()
                    .and_then(|(key, append)| append.then_some(key))
                    .zip(donor.map(|donor| &donor.pixels)),
            ),
        )?;
        // The common case already owns the complete archive. Do not copy all
        // imported mip chains again just to apply an empty replacement map.
        let replacements = self.current_replacements();
        let fsh = if replacements.is_empty() {
            fsh
        } else {
            crate::fsh_export::write(&fsh, &replacements)?
        };
        if enhanced {
            crate::fsh_export::validate_enhanced_archive(&fsh)?;
        } else {
            crate::fsh_export::validate_archive(&fsh)?;
        }
        Ok(fsh)
    }

    fn validate_import_textures(&self, fsh: &[u8]) -> Result<()> {
        let textures = object_import::fsh_names(fsh)?;
        ensure!(
            self.imports
                .iter()
                .flat_map(|asset| asset.materials.values())
                .all(|material| textures.contains(&material.texture)),
            "Saved CRP refers to a missing texture"
        );
        Ok(())
    }

    fn scene_objects(&self) -> impl Iterator<Item = &Object> + Clone {
        self.objects
            .iter()
            .filter(|object| matches!(object.source, MeshKey::Scn(_)))
    }

    fn geometry_objects(&self) -> impl Iterator<Item = &Object> {
        self.objects
            .iter()
            .filter(|object| matches!(object.source, MeshKey::Crp(_)))
    }

    fn has_pending_staged_object_edits(&self) -> bool {
        use std::collections::{HashMap, HashSet};

        // Undo removes edits from this stack. A later manual Y edit replaces
        // the snap, while rotation and horizontal movement leave it pending.
        let mut last_y_edit = HashMap::new();
        let mut clone_ids = HashSet::new();
        // A batch stores its steps in order; an explicit move in a batch can
        // supersede a snap in the same way as a standalone move.
        for edit in self.undo.iter().flat_map(|edit| match edit {
            Edit::Compound(edits) => edits.as_slice(),
            _ => std::slice::from_ref(edit),
        }) {
            match edit {
                Edit::GroundSnap(members) | Edit::GroupTransform { members } => {
                    let is_snap = matches!(edit, Edit::GroundSnap(_));
                    for member in members {
                        if member.before.transform.position[1] != member.after.transform.position[1]
                        {
                            last_y_edit.insert(member.id, is_snap);
                        }
                    }
                }
                Edit::Object {
                    id,
                    before: Some(before),
                    after: Some(after),
                } if before.transform.position[1] != after.transform.position[1] => {
                    last_y_edit.insert(*id, false);
                }
                Edit::Clone { placements } => {
                    clone_ids.extend(placements.iter().map(|(id, _)| *id))
                }
                _ => {}
            }
        }
        self.scene_objects().enumerate().any(|(index, object)| {
            if object.deleted {
                return false;
            }
            let placement = object.placement();
            let saved = self
                .saved_scene
                .as_ref()
                .and_then(|saved| saved.state.get(index).copied().flatten())
                .unwrap_or_else(|| object.original_placement());
            clone_ids.contains(&object.id)
                || placement.scale != saved.scale
                || (last_y_edit.get(&object.id) == Some(&true)
                    && placement.transform.position[1] != saved.transform.position[1])
        })
    }

    fn geometry_objects_changed(&self) -> bool {
        self.geometry_objects().any(|object| {
            let generated = self.circuit_road.as_ref().is_some_and(|road| {
                matches!(object.source, MeshKey::Crp(article) if road.generated.contains(&article))
            });
            let saved = self
                .saved_geometry
                .as_ref()
                .filter(|_| !generated)
                .and_then(|saved| saved.state.get(&object.id));
            saved.map_or_else(|| object.changed(), |state| object_state(object) != *state)
        })
    }

    pub fn save_changes(&mut self) -> SaveReport {
        self.save_changes_internal(false)
    }
    fn save_changes_internal(&mut self, preview: bool) -> SaveReport {
        let mut report = SaveReport::default();
        if self.files.package.is_none() && !self.gameplay.native_road.is_empty() {
            report.failed.push("Native collision on a stock track requires Stage track or an enhanced package export".to_owned());
            return report;
        }
        if self.has_knockables() || self.native_geometry_edited() {
            report.failed.push(
                "Pending native prop placements require Stage track or an enhanced package export"
                    .to_owned(),
            );
            return report;
        }
        if !self.intro_cameras.is_empty() {
            report.failed.push(
                "Pending intro camera edits require Stage track or an enhanced package export"
                    .to_owned(),
            );
            return report;
        }
        if self.sky.changed() {
            report.failed.push(
                "Pending sky edits require Stage track or an enhanced package export".to_owned(),
            );
            return report;
        }
        if self.environment_changed() {
            report.failed.push(
                "Pending environment edits require Stage track or a Track Loader export".to_owned(),
            );
            return report;
        }
        if self.circuit_road.is_some() {
            report
                .failed
                .push("Stage the regenerated circuit to save its changes".to_owned());
            return report;
        }
        // A mesh or surface edit appends a private article (and may append
        // material rows) and retargets one SCN record. Publish both resources
        // together through staging instead of rewriting the source installation
        // around still-pending geometry.
        if self.mesh_assets_changed() {
            report
                .failed
                .push("Pending mesh edits require Stage track".to_owned());
            return report;
        }
        let imports_changed = self.imports_changed();
        let scene_changed = objects_changed(self.scene_objects(), &self.saved_scene);
        let geometry_changed = self.geometry_objects_changed();
        let textures_changed = self.textures_changed();
        let mut prepared = Vec::new();
        let result = (|| -> Result<()> {
            ensure!(
                !scene_changed || !self.has_pending_staged_object_edits(),
                "Pending object scale, clone or ground snap edits require Stage track"
            );
            ensure!(
                !imports_changed || self.files.object_scene.is_some(),
                "Imported assets require an editable forward scene"
            );
            if self.cameras_changed() {
                let expected = self
                    .saved_cameras
                    .as_ref()
                    .map_or_else(|| self.original.clone(), |saved| saved.bytes.clone());
                push_prepared(
                    &mut prepared,
                    SavedResource::Camera,
                    &self.installation,
                    self.files
                        .camera_scene
                        .as_deref()
                        .context("This track has no editable camera scene")?,
                    expected,
                    self.camera_bytes(),
                )?;
            }
            if (scene_changed || imports_changed)
                && let Some(relative) = self.files.object_scene.as_ref()
            {
                let source = self
                    .object_scene
                    .as_ref()
                    .context("This track has no editable forward scene")?;
                let expected = self
                    .saved_scene
                    .as_ref()
                    .map_or_else(|| source.clone(), |saved| saved.bytes.clone());
                push_prepared(
                    &mut prepared,
                    SavedResource::Scene,
                    &self.installation,
                    relative,
                    expected,
                    self.scene_bytes(),
                )?;
            }
            if geometry_changed
                || imports_changed
                || self.gameplay.native_road != self.saved_native_road
            {
                let expected = self
                    .saved_geometry
                    .as_ref()
                    .map_or_else(|| self.track_geometry.clone(), |saved| saved.bytes.clone());
                let bytes = if self.gameplay.native_road.is_empty() {
                    self.geometry_bytes()?
                } else {
                    anyhow::ensure!(
                        self.gameplay.route.is_none()
                            && self.gameplay.installed_surfaces.is_empty(),
                        "Stage mixed gameplay edits"
                    );
                    self.gameplay_geometry_bytes()?
                };
                if bytes != expected {
                    let write = PendingWrite {
                        path: self.installation.join(&self.files.geometry),
                        expected,
                        bytes,
                    };
                    self.prepare_geometry_markers(&mut prepared, &write)?;
                    prepared.push(PreparedSave {
                        kind: SavedResource::Geometry,
                        write,
                    });
                }
            }
            if textures_changed || imports_changed {
                let catalog = self
                    .textures
                    .as_ref()
                    .context("No track texture archive is loaded")?;
                let expected = self
                    .saved_textures
                    .as_ref()
                    .map_or_else(|| catalog.source().to_vec(), |saved| saved.bytes.clone());
                push_prepared(
                    &mut prepared,
                    SavedResource::Textures,
                    &self.installation,
                    &self.files.fsh,
                    expected,
                    self.texture_bytes(false),
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            report
                .failed
                .push(format!("Cannot prepare save: {error:#}"));
            return report;
        }
        if prepared.is_empty() {
            return report;
        }
        if let Some(package) = self.files.package.as_ref() {
            let verify = (|| -> Result<()> {
                package.refresh(&self.installation)?;
                let dir = self.installation.join(&package.directory).canonicalize()?;
                ensure!(
                    file_transaction::pending_recovery(&dir)?.is_none(),
                    "Reopen the package to recover a pending save"
                );
                let mut unique = BTreeSet::new();
                for item in &prepared {
                    let p = &item.write.path;
                    let canonical = p.canonicalize()?;
                    ensure!(
                        fs::symlink_metadata(p)?.file_type().is_file()
                            && canonical.parent() == Some(&dir),
                        "Save target is outside the open package"
                    );
                    ensure!(
                        unique.insert(canonical),
                        "Two prepared resources refer to the same installed file"
                    );
                }
                Ok(())
            })();
            if let Err(e) = verify {
                report.failed.push(format!("{e:#}"));
                return report;
            }
        }
        if preview {
            for i in &prepared {
                if !fs::read(&i.write.path).is_ok_and(|v| v == i.write.expected) {
                    report
                        .failed
                        .push("Resource changed on disk; reopen the package".into());
                    return report;
                }
            }
            report.saved = prepared.into_iter().map(|p| p.write.path).collect();
            return report;
        }
        let saved = file_transaction::save(
            &self.installation,
            prepared.iter().map(|prepared| &prepared.write),
        );
        let paths = match saved {
            Ok(paths) => paths,
            Err(error) => {
                report.failed.push(format!("{error:#}"));
                return report;
            }
        };
        for prepared in prepared {
            let bytes = prepared.write.bytes;
            match prepared.kind {
                SavedResource::Marker(i) => {
                    self.native_markers[i] = native_save::MarkerState::Bytes(bytes);
                }
                SavedResource::Camera => {
                    let state = self.camera_positions().collect();
                    self.saved_cameras = Some(Saved { state, bytes });
                }
                SavedResource::Scene => {
                    let state = self.scene_objects().map(object_state).collect();
                    self.saved_scene = Some(Saved { state, bytes });
                }
                SavedResource::Geometry => {
                    let state = self
                        .geometry_objects()
                        .map(|object| (object.id, object_state(object)))
                        .collect();
                    self.saved_native_road = self.gameplay.native_road.clone();
                    self.saved_geometry = Some(Saved { state, bytes });
                }
                SavedResource::Textures => {
                    let state = self.current_replacements();
                    self.saved_textures = Some(Saved { state, bytes });
                }
            }
        }
        self.saved_imports = self.imports.clone();
        self.saved_mesh_assets = self.mesh_assets.clone();
        report.saved = paths;
        report
    }
}

impl surface_material::SurfaceEditDocument for Document {
    fn assign_texture(
        &mut self,
        object_id: usize,
        target: SurfaceTarget,
        texture: &str,
    ) -> Result<surface_material::SurfaceAssignment> {
        Document::assign_texture(self, object_id, target, texture)
    }

    fn edit_uv(
        &mut self,
        object_id: usize,
        mesh_id: usize,
        edits: &[UvEdit],
    ) -> Result<SurfaceUvEdit> {
        Document::edit_uv(self, object_id, mesh_id, edits)
    }
}

impl terrain_edit::TerrainEditDocument for Document {
    fn edit_terrain(
        &mut self,
        request: &terrain_edit::TerrainHeightRequest,
    ) -> Result<terrain_edit::TerrainEditResult> {
        Document::edit_terrain(self, request)
    }
}

impl WorkingState {
    pub(crate) fn move_camera(
        &mut self,
        camera_id: usize,
        position: Position,
    ) -> Result<MoveResult> {
        if self.document.selected != Some(camera_id) {
            return Err(EditConflict.into());
        }
        let prepared = self.document.prepare_camera_move(camera_id, position)?;
        if let Some(edit) = prepared.edit {
            self.apply(edit);
        }
        Ok(MoveResult {
            revision: self.document.revision,
            position: prepared.position,
            changed: prepared.changed,
        })
    }

    pub(crate) fn edit_object(&mut self, id: usize, edit: ObjectEdit) -> Result<ObjectStep> {
        let prepared = self.document.prepare_object_edit(id, edit)?;
        if let Some(edit) = prepared.edit {
            self.apply(edit);
        }
        Ok(ObjectStep {
            changed: prepared.changed,
            object: self.document.object(id).cloned(),
        })
    }

    pub(crate) fn replace_edges(
        &mut self,
        replacements: &[collision_edges::EdgeReplacement],
    ) -> Result<Vec<usize>> {
        let prepared = self.document.prepare_edge_replacements(replacements)?;
        let affected = prepared.affected;
        if prepared.changed {
            self.apply(Edit::Edges(prepared.edit));
        }
        Ok(affected)
    }

    pub(crate) fn add_edges(
        &mut self,
        additions: &[collision_edges::EdgeAddition],
    ) -> Result<Vec<usize>> {
        let prepared = self.document.prepare_edge_additions(additions)?;
        let affected = prepared.affected;
        self.apply(Edit::Edges(prepared.edit));
        Ok(affected)
    }

    pub(crate) fn delete_edges(&mut self, ids: &[usize]) -> Result<Vec<usize>> {
        let prepared = self.document.prepare_edge_deletions(ids)?;
        let affected = prepared.affected;
        self.apply(Edit::Edges(prepared.edit));
        Ok(affected)
    }

    pub(crate) fn assign_surfaces(
        &mut self,
        sections: &[SurfaceAssignment],
        primitives: &[PrimitiveSurfaceAssignment],
    ) -> Result<(bool, Vec<SurfaceEntry>)> {
        let prepared = self.document.prepare_surfaces(sections, primitives)?;
        let changed = prepared.changed;
        if let Some(edit) = prepared.edit {
            self.apply(edit);
        }
        Ok((changed, prepared.surfaces))
    }

    pub(crate) fn finish(self) -> PreparedBatch {
        PreparedBatch { edits: self.edits }
    }

    /// True when publishing the prepared edits would change any field the
    /// batch allowlist can touch. A false answer means the batch's net effect
    /// is zero, so it must not create a revision or history entry.
    pub(crate) fn differs_from(&self, initial: &Document) -> bool {
        self.document.editable_state_differs(initial)
    }

    fn apply(&mut self, edit: Edit) {
        self.document.apply(&edit, true);
        self.edits.push(edit);
    }
}

impl PreparedBatch {
    pub(crate) fn commit(self, document: &mut Document) {
        if !self.edits.is_empty() {
            document.commit(Edit::Compound(self.edits));
        }
    }
}

fn push_prepared(
    prepared: &mut Vec<PreparedSave>,
    kind: SavedResource,
    installation: &Path,
    relative: &Path,
    expected: Vec<u8>,
    bytes: Result<Vec<u8>>,
) -> Result<()> {
    let bytes = bytes?;
    if bytes != expected {
        prepared.push(PreparedSave {
            kind,
            write: PendingWrite {
                path: installation.join(relative),
                expected,
                bytes,
            },
        });
    }
    Ok(())
}

fn placement_transform(position: Position, rotation_degrees: Position) -> Result<Transform> {
    ensure!(
        position.iter().all(|axis| axis.is_finite()),
        "Object coordinates must be finite numbers"
    );
    ensure!(
        rotation_degrees.iter().all(|axis| axis.is_finite()),
        "Object rotation angles must be finite numbers"
    );
    Ok(Transform {
        position,
        rotation_degrees: normalize_rotation(rotation_degrees),
    })
}

fn object_state(object: &Object) -> Option<ObjectTransform> {
    (!object.deleted).then(|| object.placement())
}

fn objects_changed<'a>(
    mut objects: impl Iterator<Item = &'a Object>,
    saved: &Option<Saved<Vec<Option<ObjectTransform>>>>,
) -> bool {
    match saved {
        Some(saved) => {
            let current: Vec<_> = objects.map(object_state).collect();
            let mut current_len = current.len();
            while current_len > 0 && current[current_len - 1].is_none() {
                current_len -= 1;
            }
            // Deleting or undoing a clone leaves tombstones past the last live
            // placement. The serialized scene has no record for them, so trim
            // trailing `None` entries on both sides before comparing. Interior
            // tombstones still count: they remove a record from the output.
            let mut saved_len = saved.state.len();
            while saved_len > 0 && saved.state[saved_len - 1].is_none() {
                saved_len -= 1;
            }
            current_len != saved_len || current[..current_len] != saved.state[..saved_len]
        }
        None => objects.any(Object::changed),
    }
}

fn normalize_rotation(rotation: Position) -> Position {
    rotation.map(|axis| {
        let angle = axis % 360.0;
        if angle >= 180.0 {
            angle - 360.0
        } else if angle < -180.0 {
            angle + 360.0
        } else {
            angle
        }
    })
}

fn validate_position(position: Position) -> Result<()> {
    ensure!(
        position.iter().all(|axis| axis.is_finite()),
        "Camera coordinates must be finite numbers"
    );
    Ok(())
}

#[cfg(test)]
pub fn track_fixture() -> TrackFiles {
    TrackFiles {
        id: "coastal".into(),
        camera_scene: Some("GameData/Track/Coastal_Cameras.scn".into()),
        object_scene: Some("GameData/Track/Coastal_FStart.scn".into()),
        geometry: "GameData/Track/Coastal.crp".into(),
        fsh: "GameData/Track/Coastal.FSH".into(),
        edg: None,
        package: None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::stream_binding::fixtures::opaque_parts as primitive_parts;

    const SOURCE: &str = "CAMERA_ELEMENT 4\r\n\t1.000  2\t3.00\r\n1 0 0 0 1 0 0 0 1\r\nFirst\r\n\r\nTRIGGER_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n\r\nCAMERA_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\nSecond";

    fn document(root: &Path) -> Document {
        Document::new(
            root.canonicalize().unwrap(),
            track_fixture(),
            SOURCE.as_bytes().to_vec(),
            &Scene::parse(SOURCE).unwrap(),
        )
        .unwrap()
    }

    fn write_resource(root: &Path, relative: &Path, bytes: &[u8]) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// A one-article track with an opaque material and a native primitive that
    /// proves the measured `Opaque` stream slots.
    pub(crate) fn minimal_crp() -> Vec<u8> {
        use crate::crp_export::{NewPart, write_circuit};
        use crate::stream_binding::fixtures;

        let mut material = vec![0; 76];
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        let mut article = vec![
            NewPart::level(nfs_formats::crp::tags::BASE, vec![0; 112]),
            NewPart::level(nfs_formats::crp::tags::NAME, b"test\0".to_vec()),
        ];
        article.extend(fixtures::opaque_parts(&[fixtures::opaque_primitive(0)]).unwrap());
        write_circuit(
            vec![article],
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                NewPart::part(nfs_formats::crp::tags::MT, 0, 1, material),
            ],
        )
        .unwrap()
    }

    #[test]
    fn opening_camera_history_is_independent_of_replay_cameras() {
        use crate::intro_camera::{IntroClip, IntroKeyframe};
        let root = tempfile::tempdir().unwrap();
        let mut doc = document(root.path());
        doc.track_geometry = minimal_crp();
        let original = doc.gameplay_geometry_bytes().unwrap();
        let replay = doc.camera_bytes().unwrap();
        let key = IntroKeyframe::new([2., 3., 4.], [0., 0., 0., 1.]);
        let clip =
            IntroClip::from_two_poses("camera00".to_owned(), 4.25, key.clone(), key).unwrap();
        assert!(doc.intro_cameras().unwrap().is_empty());
        assert!(doc.set_intro_camera(0, clip.clone()).unwrap());
        assert!(!doc.set_intro_camera(0, clip.clone()).unwrap());
        assert!(doc.set_intro_camera(1, clip.clone()).is_err());
        assert!(doc.has_unsaved_changes());
        let staged = doc.gameplay_geometry_bytes().unwrap();
        assert_eq!(
            doc.intro_cameras().unwrap()[0].encode().unwrap(),
            clip.encode().unwrap()
        );
        assert_eq!(doc.camera_bytes().unwrap(), replay);
        doc.undo();
        assert_eq!(doc.gameplay_geometry_bytes().unwrap(), original);
        doc.redo();
        assert_eq!(doc.gameplay_geometry_bytes().unwrap(), staged);
        assert_eq!(doc.camera_bytes().unwrap(), replay);
    }

    const SNAP_TAG: u32 = 1213419078;

    fn library_crp(tag: u32, vertices: &[[f32; 3]], indices: &[u8]) -> Vec<u8> {
        use crate::crp_export::{NewPart, write_circuit};
        use crate::stream_binding::fixtures;
        use nfs_formats::crp::{Primitive, prim_type, tags};

        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&0x8040_u32.to_le_bytes());
        base[12..16].copy_from_slice(&0_u32.to_le_bytes());
        base[68..72].copy_from_slice(&tag.to_le_bytes());
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, b"Snap asset\0".to_vec()),
        ];
        parts.extend(
            primitive_parts(&[Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: 0,
                material: 0,
                key_hi: 0,
                sphere: [0.0; 4],
                positions: vertices.to_vec(),
                normals: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                vertex_indices: indices.to_vec(),
                uv_indices: indices.to_vec(),
                vt_first: 0,
            }])
            .unwrap(),
        );
        let mut material = vec![0; 76];
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        write_circuit(
            vec![parts, fixtures::native_opaque_article("Native fixture")],
            vec![
                fixtures::method("Opaque", &fixtures::OPAQUE_OPS),
                NewPart::part(tags::MT, 0, 1, material),
            ],
        )
        .unwrap()
    }

    fn snap_scene(records: &[(&str, [f32; 3], &str)]) -> String {
        records
            .iter()
            .map(|(orientation, position, name)| {
                format!(
                    "GEOM_ELEMENT 5\r\n{} {} {}\r\n{orientation}\r\n0 {SNAP_TAG} 0 0 -1 1 1 100 100 100\r\n{name}\r\n",
                    position[0], position[1], position[2]
                )
            })
            .collect()
    }

    /// One world ground patch at 2.5 m plus a drawable library prop whose mesh
    /// lies below the ground, so the active collision grid resolves contact to
    /// the ground article and keeps a repeated snap on that same patch.
    fn transform_geometry() -> Vec<u8> {
        let ground = [
            [-10.0, 2.5, -10.0],
            [10.0, 2.5, -10.0],
            [10.0, 2.5, 10.0],
            [-10.0, 2.5, 10.0],
        ];
        let prop = [[0.0, -20.0, 0.0], [1.0, -20.0, 0.0], [0.0, -20.0, 1.0]];
        scene_geometry(&ground, &[(&prop, &[0, 1, 2])])
    }

    /// Ground at 1 m and a drivable library asset with a bottom at -10 m and a
    /// deck at -2 m. With a 2 m pivot the group bottom starts at -8 m and its
    /// deck at 0 m, so an active snap must follow external ground instead of
    /// climbing onto the deck it has just raised.
    fn self_surface_geometry() -> Vec<u8> {
        let ground = [
            [-10.0, 1.0, -10.0],
            [10.0, 1.0, -10.0],
            [10.0, 1.0, 10.0],
            [-10.0, 1.0, 10.0],
        ];
        let bottom = [
            [-10.0, -10.0, -10.0],
            [10.0, -10.0, -10.0],
            [10.0, -10.0, 10.0],
            [-10.0, -10.0, 10.0],
        ];
        let deck = [
            [-10.0, -2.0, -10.0],
            [10.0, -2.0, -10.0],
            [10.0, -2.0, 10.0],
            [-10.0, -2.0, 10.0],
        ];
        scene_geometry(
            &ground,
            &[(&bottom, &[0, 1, 2, 0, 2, 3]), (&deck, &[0, 1, 2, 0, 2, 3])],
        )
    }

    fn scene_geometry(ground: &[[f32; 3]], asset_primitives: &[(&[[f32; 3]], &[u8])]) -> Vec<u8> {
        use crate::crp_export::{NewPart, write_circuit};
        use nfs_formats::crp::{Primitive, prim_type, tags};

        let base = |flags: u32, tag: u32| {
            let mut base = vec![0; 112];
            base[..4].copy_from_slice(&flags.to_le_bytes());
            base[68..72].copy_from_slice(&tag.to_le_bytes());
            base
        };
        let primitive = |vertices: &[[f32; 3]], indices: &[u8]| Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0,
            material: 0,
            key_hi: 0,
            sphere: [0.0; 4],
            positions: vertices.to_vec(),
            normals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            vertex_indices: indices.to_vec(),
            uv_indices: indices.to_vec(),
            vt_first: 0,
        };
        let mut asset = vec![
            NewPart::level(tags::BASE, base(0x8040, SNAP_TAG)),
            NewPart::level(tags::NAME, b"Snap asset\0".to_vec()),
        ];
        let asset_primitives = asset_primitives
            .iter()
            .map(|(vertices, indices)| primitive(vertices, indices))
            .collect::<Vec<_>>();
        asset.extend(primitive_parts(&asset_primitives).unwrap());
        let articles = vec![
            vec![
                NewPart::level(tags::BASE, base(0, 0)),
                NewPart::level(tags::NAME, b"Ground\0".to_vec()),
            ]
            .into_iter()
            .chain(primitive_parts(&[primitive(ground, &[0, 1, 2, 0, 2, 3])]).unwrap())
            .collect::<Vec<_>>(),
            asset,
        ];
        let mut material = vec![0; 76];
        material[..4].copy_from_slice(&3u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[40..44].copy_from_slice(b"base");
        write_circuit(
            articles,
            vec![NewPart::part(nfs_formats::crp::tags::MT, 0, 1, material)],
        )
        .unwrap()
    }

    /// A track directory, scene, and collision grid used by the HTTP
    /// transform-tool examples.
    pub(crate) fn transform_fixture(root: &Path) -> Document {
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Left"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 10.0, 0.0], "Right"),
        ]);
        let geometry = transform_geometry();
        let mut document = document(root);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.as_bytes().to_vec()), geometry.clone());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(1);
        write_track_resources(&document, &geometry, &scene);
        document
    }

    /// A grouped target whose own asset carries a drivable bottom and a higher
    /// deck, one external non-group placement of the same asset at
    /// `external_y`, and a world ground below both.
    fn active_snap_fixture(root: &Path, external_y: f32) -> Document {
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 2.0, 0.0], "Target"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 2.0, 0.0], "Peer"),
            ("1 0 0 0 1 0 0 0 1", [0.0, external_y, 0.0], "External"),
        ]);
        let geometry = self_surface_geometry();
        let mut document = document(root);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.as_bytes().to_vec()), geometry.clone());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(1);
        write_track_resources(&document, &geometry, &scene);
        document
    }

    /// A grouped scene whose first member can store an anisotropic scale and
    /// whose second legacy record cannot, with one undoable move in the redo
    /// stack.
    pub(crate) fn mixed_scale_fixture(root: &Path) -> Document {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 100 100\r\nFirst\r\n";
        const SECOND: &str = "GEOM_ELEMENT 4\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nSecond\r\n";
        let scene = format!("{FIRST}{SECOND}");
        let mut document = document(root);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.as_bytes().to_vec()), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(1);
        document
            .edit_object(0, ObjectEdit::Move([0.0, 2.0, 0.0]))
            .unwrap();
        document.undo();
        document
    }

    fn write_track_resources(document: &Document, geometry: &[u8], scene: &str) {
        let track = |suffix: &str| PathBuf::from("GameData/Track").join(format!("Coastal{suffix}"));
        write_resource(&document.installation, &track(".crp"), geometry);
        let textures = crate::textures::test_support::archive();
        write_resource(&document.installation, &track(".FSH"), &textures);
        write_resource(&document.installation, &track(".env"), &textures);
        write_resource(&document.installation, &track(".map"), b"[header]\n");
        write_resource(
            &document.installation,
            &track("_FStart.scn"),
            scene.as_bytes(),
        );
        write_resource(
            &document.installation,
            &track("_Cameras.scn"),
            SOURCE.as_bytes(),
        );
    }

    const SHARED_MESH_TAG: u32 = u32::from_le_bytes(*b"MESH");
    /// The tag of the native binding-evidence article inside synthetic fixtures.
    const NATIVE_TAG: u32 = u32::from_le_bytes(*b"nats");

    fn shared_mesh_geometry() -> Vec<u8> {
        use crate::crp_export::{NewPart, write_circuit};
        use nfs_formats::crp::{Primitive, prim_type, tags};

        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&0x8000_u32.to_le_bytes());
        base[68..72].copy_from_slice(&SHARED_MESH_TAG.to_le_bytes());
        let mut material = vec![0; 76];
        material[..4].copy_from_slice(&3u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"mesh");
        let primitive = Primitive {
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
        };
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, b"Shared mesh\0".to_vec()),
            NewPart::part(
                tags::TR,
                0,
                1,
                crate::crp_export::floats(glam::Mat4::IDENTITY.to_cols_array()),
            ),
        ];
        parts.extend(primitive_parts(&[primitive]).unwrap());
        crate::crp_export::sort_parts(&mut parts[2..]);
        write_circuit(
            vec![
                parts,
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                NewPart::part(tags::MT, 0, 1, material),
            ],
        )
        .unwrap()
    }

    fn shared_mesh_scene() -> String {
        format!(
            "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 {SHARED_MESH_TAG} 0 0 -1 1 1 100 100 100\r\nLeft\r\n\r\nGEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 {SHARED_MESH_TAG} 0 0 -1 1 1 100 100 100\r\nRight\r\n"
        )
    }

    pub(crate) fn shared_mesh_fixture(root: &Path) -> Document {
        shared_mesh_fixture_with(root, shared_mesh_geometry())
    }

    /// Non-article levels and material rows of a fixture CRP, so a synthetic
    /// track assembled from one keeps its render methods and binding evidence.
    fn copied_levels(crp: &Crp, bytes: &[u8]) -> Vec<crate::crp_export::NewPart> {
        use crate::crp_export::copy_parts;
        use nfs_formats::crp::tags;

        copy_parts(
            crp,
            bytes,
            crp.level
                .iter()
                .filter(|entry| !entry.is_level(tags::ARTI))
                .chain(&crp.material_entries),
        )
        .unwrap()
    }

    const TERRAIN_TAG: u32 = u32::from_le_bytes(*b"I001");

    /// A 2x2 cell grid with a shared interior position and four boundary sides.
    fn terrain_grid_primitive() -> nfs_formats::crp::Primitive {
        use nfs_formats::crp::{Primitive, prim_type};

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

    fn terrain_geometry_with_libraries(libraries: &[(u32, u32, &[u8])]) -> Vec<u8> {
        use crate::crp_export::{NewPart, floats, sort_parts, write_circuit};
        use nfs_formats::crp::{Primitive, prim_type, tags};

        // A world article stays the road/physics stream and must survive a
        // visual terrain edit. Each library article is one selected tile.
        let mut world_base = vec![0; 112];
        world_base[68..72].copy_from_slice(b"WRLD");
        let mut world = vec![
            NewPart::level(tags::BASE, world_base),
            NewPart::level(tags::NAME, b"Road\0".to_vec()),
        ];
        world.extend(
            primitive_parts(&[Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: 0,
                material: 0,
                key_hi: 0,
                sphere: [0.0; 4],
                positions: vec![[-10.0, 0.0, -10.0], [10.0, 0.0, -10.0], [0.0, 0.0, 10.0]],
                normals: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                vertex_indices: vec![0, 1, 2],
                // The CRP writer always emits a `uI` descriptor, so a world
                // primitive with corner indices needs a same-length UV index
                // stream or `Crp::article_geometry` reads past the part.
                uv_indices: vec![0, 1, 2],
                vt_first: 0,
            }])
            .unwrap(),
        );

        let mut articles = vec![world];
        for &(flags, tag, name) in libraries {
            let mut base = vec![0; 112];
            base[..4].copy_from_slice(&flags.to_le_bytes());
            base[68..72].copy_from_slice(&tag.to_le_bytes());
            let mut library = vec![
                NewPart::level(tags::BASE, base),
                NewPart::level(tags::NAME, name.to_vec()),
                NewPart::part(tags::TR, 0, 1, floats(glam::Mat4::IDENTITY.to_cols_array())),
            ];
            library.extend(primitive_parts(&[terrain_grid_primitive()]).unwrap());
            sort_parts(&mut library[2..]);
            articles.push(library);
        }

        let mut material = vec![0; 76];
        material[..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"tile");
        articles.push(crate::stream_binding::fixtures::native_opaque_article(
            "Native fixture",
        ));
        write_circuit(
            articles,
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                NewPart::part(tags::MT, 0, 1, material),
            ],
        )
        .unwrap()
    }

    fn terrain_geometry() -> Vec<u8> {
        terrain_geometry_with_libraries(&[(0x8650, TERRAIN_TAG, b"Terrain tile\0")])
    }

    /// Three imported tiles in the positive 3-tile corner junction: tile 0 at
    /// the origin, tile 1 to its right and tile 2 yaw-rotated by 90 degrees.
    pub(crate) fn terrain_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let scene = mesh_scene(&[
            (TERRAIN_TAG, "Terrain tile 0"),
            (TERRAIN_TAG, "Terrain tile 1"),
            (TERRAIN_TAG, "Terrain tile 2"),
        ]);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        let placements = [
            Transform::new([0.0; 3]),
            Transform {
                position: [4.0, 0.0, 0.0],
                rotation_degrees: [0.0; 3],
            },
            Transform {
                position: [0.0, 0.0, 8.0],
                rotation_degrees: [0.0, 90.0, 0.0],
            },
        ];
        for (object, transform) in objects.iter_mut().zip(placements) {
            object.transform = transform;
        }
        document.load_objects(objects, Some(scene.into_bytes()), terrain_geometry());
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for x in [0.0f32, 1.0, 2.0] {
            edg.extend(0x40000010u32.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.files.edg = Some(PathBuf::from("GameData/Track/coastal.edg"));
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document.set_objects_mode(true);
        document
    }

    /// Two imported tiles sharing one straight seam along world `x = 4`.
    ///
    /// Unlike [`terrain_fixture`], the placement transforms live in the SCN
    /// records themselves, so the fixture can be written to an installation,
    /// discovered and loaded again. Both records reference the same imported
    /// library article, so a seam height edit must privatize each placement.
    pub(crate) fn terrain_pair_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let identity = "1 0 0 0 1 0 0 0 1";
        let scene = format!(
            "GEOM_ELEMENT 5\r\n0 0 0\r\n{identity}\r\n0 {TERRAIN_TAG} 0 0 -1 1 1 100 100 100\r\nTerrain tile 0\r\n\r\nGEOM_ELEMENT 5\r\n4 0 0\r\n{identity}\r\n0 {TERRAIN_TAG} 0 0 -1 1 1 100 100 100\r\nTerrain tile 1\r\n"
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.into_bytes()), terrain_geometry());
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for x in [0.0f32, 1.0, 2.0] {
            edg.extend(0x40000010u32.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.files.edg = Some(PathBuf::from("GameData/Track/Coastal.edg"));
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document.set_objects_mode(true);
        document
    }

    const NATIVE_TERRAIN_TAG: u32 = u32::from_le_bytes(*b"NATV");

    /// One imported tile at the origin beside a native layout that stays
    /// read-only, so the shared edge is a protected boundary.
    pub(crate) fn terrain_protected_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let scene = mesh_scene(&[
            (TERRAIN_TAG, "Terrain tile"),
            (NATIVE_TERRAIN_TAG, "Native tile"),
        ]);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        objects[0].transform = Transform::new([0.0; 3]);
        objects[1].transform = Transform {
            position: [4.0, 0.0, 0.0],
            rotation_degrees: [0.0; 3],
        };
        document.load_objects(
            objects,
            Some(scene.into_bytes()),
            terrain_geometry_with_libraries(&[
                (0x8650, TERRAIN_TAG, b"Terrain tile\0"),
                (0x8000, NATIVE_TERRAIN_TAG, b"Native tile\0"),
            ]),
        );
        document.set_objects_mode(true);
        document
    }

    /// Three imported tiles whose boundaries overlap within the world
    /// tolerance, so the shared edges are ambiguous and reject any height.
    pub(crate) fn terrain_ambiguous_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let scene = mesh_scene(&[
            (TERRAIN_TAG, "Terrain tile 0"),
            (TERRAIN_TAG, "Terrain tile 1"),
            (TERRAIN_TAG, "Terrain tile 2"),
        ]);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        let placements = [
            Transform::new([0.0; 3]),
            Transform {
                position: [4.0005, 0.0, 0.0],
                rotation_degrees: [0.0; 3],
            },
            Transform {
                position: [4.0015, 0.0, 0.0],
                rotation_degrees: [0.0; 3],
            },
        ];
        for (object, transform) in objects.iter_mut().zip(placements) {
            object.transform = transform;
        }
        document.load_objects(objects, Some(scene.into_bytes()), terrain_geometry());
        document.set_objects_mode(true);
        document
    }

    /// One singular, tilted, reflected and non-finite imported placement, all
    /// read-only.
    pub(crate) fn terrain_unsupported_transform_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let tag = TERRAIN_TAG;
        let scene = format!(
            "GEOM_ELEMENT 5\r\n0 0 0\r\n0 0 0 0 0 0 0 0 0\r\n0 {tag} 0 0 -1 1 1 100 100 100\r\nSingular terrain\r\n\r\nGEOM_ELEMENT 5\r\n4 0 0\r\n1 0 0 0 1 0 0 0 1\r\n0 {tag} 0 0 -1 1 1 100 100 100\r\nTilted terrain\r\n\r\nGEOM_ELEMENT 5\r\n0 0 0\r\n-1 0 0 0 1 0 0 0 1\r\n0 {tag} 0 0 -1 1 1 100 100 100\r\nReflected terrain\r\n\r\nGEOM_ELEMENT 5\r\nNaN 0 0\r\n1 0 0 0 1 0 0 0 1\r\n0 {tag} 0 0 -1 1 1 100 100 100\r\nNon-finite terrain\r\n"
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        objects[1].transform.rotation_degrees = [20.0, 0.0, 0.0];
        document.load_objects(objects, Some(scene.into_bytes()), terrain_geometry());
        document.set_objects_mode(true);
        document
    }

    /// Raw payloads of every non-library article, the road/physics stream that
    /// a visual terrain edit must leave byte-identical.
    fn non_visual_article_payloads(bytes: &[u8]) -> Vec<(u32, Vec<Vec<u8>>)> {
        let crp = Crp::parse(bytes).unwrap();
        let mut payloads = Vec::new();
        for article in crp.articles(bytes).unwrap() {
            let Some(entry) = article.level(tags::BASE) else {
                continue;
            };
            let base =
                Base::parse(crp.entry_data(bytes, entry).unwrap(), entry.data_offset()).unwrap();
            if base.is_library() {
                continue;
            }
            let mut parts = Vec::new();
            for part in &article.parts {
                parts.push(crp.entry_data(bytes, part).unwrap().to_vec());
            }
            payloads.push((base.tag_u32(), parts));
        }
        payloads
    }

    /// Every `material_entries` record (MT, SN and SF), so terrain staging
    /// comparisons also cover shader rows. Surface tests use the MT-only
    /// `material_payloads` helper instead.
    fn terrain_material_payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
        let crp = Crp::parse(bytes).unwrap();
        crp.material_entries
            .iter()
            .map(|entry| crp.entry_data(bytes, entry).unwrap().to_vec())
            .collect()
    }

    fn terrain_height(
        object_id: usize,
        vertex_id: usize,
        world_y: f32,
    ) -> terrain_edit::TerrainHeightAssignment {
        terrain_edit::TerrainHeightAssignment {
            vertex: terrain_edit::TerrainVertexRef {
                object_id,
                mesh_id: 0,
                vertex_id,
            },
            world_y,
        }
    }

    fn terrain_matches(point: [f32; 3], expected: [f32; 3]) -> bool {
        point.into_iter().zip(expected).all(|(left, right)| {
            (left - right).abs()
                <= terrain_edit::TERRAIN_WORLD_TOLERANCE_M
                    + terrain_edit::TERRAIN_WORLD_RELATIVE_TOLERANCE * left.abs().max(right.abs())
        })
    }

    fn encoded_terrain_geometry(
        document: &Document,
        object_id: usize,
    ) -> nfs_formats::crp::ArticleGeometry {
        let bytes = document.gameplay_geometry_bytes().unwrap();
        let crp = Crp::parse(&bytes).unwrap();
        let tag = match document.object(object_id).unwrap().source {
            MeshKey::Scn(tag) => tag,
            other => panic!("terrain object {object_id} has source {other:?}"),
        };
        let articles = crp.articles(&bytes).unwrap();
        for article in &articles {
            let Some(entry) = article.level(tags::BASE) else {
                continue;
            };
            let base =
                Base::parse(crp.entry_data(&bytes, entry).unwrap(), entry.data_offset()).unwrap();
            if base.is_library() && base.tag_u32() == tag {
                return crp.article_geometry(&bytes, article).unwrap();
            }
        }
        panic!("no encoded article for terrain object {object_id}");
    }

    fn shared_mesh_fixture_with(root: &Path, geometry: Vec<u8>) -> Document {
        let mut document = document(root);
        let scene = shared_mesh_scene();
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.into_bytes()), geometry);
        document.set_objects_mode(true);
        document
    }

    const SURFACE_TAG: u32 = 1213419078;

    fn surface_material_bytes(texture: &[u8; 4]) -> Vec<u8> {
        let mut material = vec![0; 76];
        material[..4].copy_from_slice(&3u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(texture);
        material[68..72].copy_from_slice(&1u32.to_le_bytes());
        material[72..76].copy_from_slice(&1u32.to_le_bytes());
        material
    }

    fn surface_geometry(texture: &[u8; 4]) -> Vec<u8> {
        use crate::crp_export::{NewPart, sort_parts, write_circuit};
        use nfs_formats::crp::{Primitive, prim_type, tags};

        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&0x8000_u32.to_le_bytes());
        base[68..72].copy_from_slice(&SURFACE_TAG.to_le_bytes());
        let primitive = Primitive {
            lod: 0,
            prim_type: prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x1234,
            sphere: [0.0; 4],
            positions: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 0.0, 2.0],
                [2.0, 0.0, 2.0],
            ],
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]],
            colors: vec![u32::MAX; 6],
            vertex_indices: vec![0, 1, 2, 1, 3, 2],
            uv_indices: vec![0, 1, 2, 2, 3, 3],
            vt_first: 0,
        };
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, b"Surface fixture\0".to_vec()),
            NewPart::part(
                tags::TR,
                0,
                1,
                crate::crp_export::floats(glam::Mat4::IDENTITY.to_cols_array()),
            ),
        ];
        parts.extend(primitive_parts(&[primitive]).unwrap());
        sort_parts(&mut parts[2..]);
        write_circuit(
            vec![
                parts,
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                NewPart::part(tags::MT, 0, 1, surface_material_bytes(texture)),
            ],
        )
        .unwrap()
    }

    fn surface_scene() -> String {
        format!(
            "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 {SURFACE_TAG} 0 0 -1 1 1 100 100 100\r\nLeft\r\n\r\nGEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 {SURFACE_TAG} 0 0 -1 1 1 100 100 100\r\nRight\r\n"
        )
    }

    /// Two placements sharing one textured library article plus the standard
    /// track texture catalogue, so texture discovery and shared material rows
    /// can be compared before and after a local surface edit.
    pub(crate) fn surface_fixture(root: &Path) -> Document {
        let mut document = document(root);
        let scene = surface_scene();
        let geometry = surface_geometry(b"base");
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.as_bytes().to_vec()), geometry.clone());
        document.load_textures(crate::textures::test_support::catalog());
        document.set_objects_mode(true);
        write_track_resources(&document, &geometry, &scene);
        document
    }

    fn library_payloads(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
        let crp = Crp::parse(bytes).unwrap();
        crp.articles(bytes)
            .unwrap()
            .iter()
            .map(|article| {
                article
                    .parts
                    .iter()
                    .map(|entry| {
                        bytes[entry.data_offset()..entry.data_offset() + entry.data_len()].to_vec()
                    })
                    .collect()
            })
            .collect()
    }

    fn material_payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
        let crp = Crp::parse(bytes).unwrap();
        crp.material_entries
            .iter()
            .filter(|entry| entry.is_part(tags::MT))
            .map(|entry| crp.entry_data(bytes, entry).unwrap().to_vec())
            .collect()
    }

    fn material_flags(bytes: &[u8]) -> Vec<(u32, u32, String, [u32; 2])> {
        let crp = Crp::parse(bytes).unwrap();
        crp.materials(bytes)
            .unwrap()
            .into_iter()
            .map(|material| {
                (
                    material.flags,
                    material.class,
                    material.render_method,
                    material.address,
                )
            })
            .collect()
    }

    fn texture_names(document: &Document, object_id: usize) -> Vec<String> {
        document
            .object_textures(object_id)
            .unwrap()
            .into_iter()
            .map(|texture| texture.name.to_owned())
            .collect()
    }

    fn surface_error(error: anyhow::Error) -> crate::surface_material::SurfaceError {
        error
            .downcast::<crate::surface_material::SurfaceError>()
            .unwrap()
    }

    /// Compares the drawable content of a placement before and after a private
    /// article is appended. Appending shifts internal part indices such as
    /// `vertex_part`, but positions, corners, materials and polygon order must
    /// stay identical.
    fn assert_same_surface(actual: &mesh_edit::PlacementMesh, expected: &mesh_edit::PlacementMesh) {
        assert_eq!(actual.object_id, expected.object_id);
        assert_eq!(actual.asset_tag, expected.asset_tag);
        assert_eq!(actual.meshes.len(), expected.meshes.len());
        for (actual, expected) in actual.meshes.iter().zip(&expected.meshes) {
            assert_eq!(actual.name, expected.name);
            assert_eq!(actual.tag, expected.tag);
            assert_eq!(actual.materials, expected.materials);
            assert_eq!(
                actual
                    .vertices
                    .iter()
                    .map(|vertex| { (vertex.vertex_id, vertex.position, vertex.source_index,) })
                    .collect::<Vec<_>>(),
                expected
                    .vertices
                    .iter()
                    .map(|vertex| { (vertex.vertex_id, vertex.position, vertex.source_index,) })
                    .collect::<Vec<_>>()
            );
            assert_eq!(actual.polygons, expected.polygons);
        }
    }

    /// The shared mesh article plus `extra` empty article runs, so a fixture
    /// can fill the article table without building drawable geometry for it.
    fn padded_shared_mesh_geometry(extra: usize) -> Vec<u8> {
        use crate::crp_export::{NewPart, write_circuit};

        let bytes = shared_mesh_geometry();
        let crp = Crp::parse(&bytes).unwrap();
        let articles = crp.articles(&bytes).unwrap();
        let parts = articles[0]
            .parts
            .iter()
            .map(|entry| NewPart::copy(&crp, &bytes, entry).unwrap())
            .collect::<Vec<_>>();
        let materials = crp
            .material_entries
            .iter()
            .map(|entry| NewPart::copy(&crp, &bytes, entry).unwrap())
            .collect::<Vec<_>>();
        let mut all = vec![parts];
        all.extend((0..extra).map(|_| Vec::new()));
        write_circuit(all, materials).unwrap()
    }

    /// The shared mesh geometry with one extra library article reserved under
    /// `tag`, so tag allocation has to skip an existing imported name.
    fn shared_mesh_geometry_with_library_tag(tag: &[u8; 4]) -> Vec<u8> {
        use crate::crp_export::{append_articles, private_article_parts};

        let bytes = shared_mesh_geometry();
        let geometry = nfs_formats::crp::ArticleGeometry {
            name: "Reserved".into(),
            base: None,
            transform: Some(glam::Mat4::IDENTITY.to_cols_array()),
            transforms: Vec::new(),
            primitives: vec![nfs_formats::crp::Primitive {
                lod: 0,
                prim_type: nfs_formats::crp::prim_type::LIST,
                flags: 0x0202,
                material: 0,
                key_hi: 0x8000,
                sphere: [0.5, 0.0, 0.5, 1.0],
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
                normals: Vec::new(),
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                colors: vec![u32::MAX; 3],
                vertex_indices: vec![0, 1, 2],
                uv_indices: vec![0, 1, 2],
                vt_first: 0,
            }],
        };
        let bindings = crate::stream_binding::fixtures::opaque_bindings();
        let parts = private_article_parts(
            u32::from_le_bytes(*tag),
            &geometry.name,
            &geometry,
            &bindings.table(),
        )
        .unwrap();
        append_articles(&bytes, vec![parts], &bindings.table()).unwrap()
    }

    /// A one-placement scene per tag, in object order.
    fn mesh_scene(tags: &[(u32, &str)]) -> String {
        let mut scene = String::new();
        for (index, (tag, name)) in tags.iter().enumerate() {
            if index != 0 {
                scene.push_str("\r\n");
            }
            scene.push_str(&format!(
                "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 {tag} 0 0 -1 1 1 100 100 100\r\n{name}\r\n"
            ));
        }
        scene
    }

    const PLAIN_MESH_TAG: u32 = u32::from_le_bytes(*b"PLIN");
    const MIXED_MESH_TAG: u32 = u32::from_le_bytes(*b"MIXD");
    const WORLD_MESH_TAG: u32 = u32::from_le_bytes(*b"WRLD");
    const ABSENT_MESH_TAG: u32 = u32::from_le_bytes(*b"NONE");

    fn layout_primitive(offset: f32, textured: bool) -> nfs_formats::crp::Primitive {
        nfs_formats::crp::Primitive {
            lod: 0,
            prim_type: nfs_formats::crp::prim_type::LIST,
            flags: 0x0202,
            material: 0,
            key_hi: 0x8000,
            sphere: [0.0; 4],
            positions: vec![
                [offset, 0.0, 0.0],
                [offset + 1.0, 0.0, 0.0],
                [offset, 0.0, 1.0],
            ],
            normals: Vec::new(),
            uvs: if textured {
                vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]
            } else {
                Vec::new()
            },
            colors: vec![u32::MAX; 3],
            vertex_indices: vec![0, 1, 2],
            uv_indices: if textured { vec![0, 1, 2] } else { Vec::new() },
            vt_first: 0,
        }
    }

    /// Packs primitives while allowing an article with no UV stream.
    ///
    /// `crp_export::primitive_parts` always emits a `uI` device, so it cannot
    /// write the untextured and mixed layouts this fixture needs. The fixture
    /// emits `uI` only when indices are present and omits the UV stream for
    /// untextured primitives.
    fn layout_primitive_parts(
        primitives: &[nfs_formats::crp::Primitive],
    ) -> Vec<crate::crp_export::NewPart> {
        use crate::crp_export::NewPart;
        use nfs_formats::crp::tags;

        fn put_u32(data: &mut [u8], offset: usize, value: u32) {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        fn put_f32(data: &mut [u8], offset: usize, value: f32) {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        let mut parts = Vec::new();
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut colors = Vec::new();
        for (index, primitive) in primitives.iter().enumerate() {
            let offsets = [colors.len(), uvs.len(), positions.len()];
            colors.extend(
                primitive
                    .colors
                    .iter()
                    .flat_map(|value| value.to_le_bytes()),
            );
            uvs.extend(
                primitive
                    .uvs
                    .iter()
                    .flat_map(|value| value.iter().flat_map(|axis| axis.to_le_bytes())),
            );
            for position in &primitive.positions {
                positions.extend(
                    position
                        .iter()
                        .copied()
                        .chain([1.0])
                        .flat_map(f32::to_le_bytes),
                );
            }
            let mut data = vec![0u8; 48];
            data[..2].copy_from_slice(&primitive.prim_type.to_le_bytes());
            data[2..4].copy_from_slice(&primitive.flags.to_le_bytes());
            data[4..6].copy_from_slice(&primitive.material.to_le_bytes());
            data[6..8].copy_from_slice(&primitive.key_hi.to_le_bytes());
            for (axis, value) in primitive.sphere.iter().enumerate() {
                put_f32(&mut data, 8 + axis * 4, *value);
            }
            let streams = [
                (!primitive.colors.is_empty()).then_some((
                    9u32,
                    offsets[0],
                    primitive.colors.len() * 4,
                    3u16,
                    0xffffu16,
                )),
                (!primitive.uvs.is_empty()).then_some((
                    10,
                    offsets[1],
                    primitive.uvs.len() * 8,
                    2,
                    1,
                )),
                (!primitive.positions.is_empty()).then_some((
                    11,
                    offsets[2],
                    primitive.positions.len() * 16,
                    0,
                    0,
                )),
            ];
            let streams: Vec<_> = streams.into_iter().flatten().collect();
            put_u32(&mut data, 40, streams.len() as u32);
            let indexed_uv = !primitive.uv_indices.is_empty();
            put_u32(&mut data, 44, if indexed_uv { 2 } else { 1 });
            for (slot, offset, size, kind, format) in streams {
                data.extend(slot.to_le_bytes());
                data.extend((offset as u32).to_le_bytes());
                data.extend((size as u16).to_le_bytes());
                data.extend(kind.to_le_bytes());
                data.extend(0u16.to_le_bytes());
                data.extend(format.to_le_bytes());
            }
            // The file stores each device tag reversed. A `vI` device alone has
            // no explicit count: the remaining index area is that array.
            data.extend(b"\x01\x00vI\0\0\0\0");
            if indexed_uv {
                data.extend(b"\x01\x00uI");
                data.extend((primitive.vertex_indices.len() as u32).to_le_bytes());
            }
            data.extend_from_slice(&primitive.vertex_indices);
            data.extend_from_slice(&primitive.uv_indices);
            parts.push(NewPart::part(
                tags::PR,
                u16::try_from(index).unwrap(),
                primitive.vertex_indices.len() as u32,
                data,
            ));
        }
        if !positions.is_empty() {
            parts.push(NewPart::part(
                tags::VT,
                0,
                (positions.len() / 16) as u32,
                positions,
            ));
        }
        if !uvs.is_empty() {
            parts.push(NewPart::part(tags::UV, 0, (uvs.len() / 8) as u32, uvs));
        }
        if !colors.is_empty() {
            parts.push(NewPart::part(
                tags::DF,
                0,
                (colors.len() / 4) as u32,
                colors,
            ));
        }
        parts
    }

    fn layout_article(
        tag: u32,
        name: &str,
        library: bool,
        primitives: &[nfs_formats::crp::Primitive],
    ) -> Vec<crate::crp_export::NewPart> {
        use crate::crp_export::{NewPart, floats, sort_parts};
        use nfs_formats::crp::tags;

        let mut base = vec![0; 112];
        base[..4].copy_from_slice(&(if library { 0x8000_u32 } else { 0 }).to_le_bytes());
        base[68..72].copy_from_slice(&tag.to_le_bytes());
        let mut parts = vec![
            NewPart::level(tags::BASE, base),
            NewPart::level(tags::NAME, name.bytes().chain([0]).collect()),
            NewPart::part(tags::TR, 0, 1, floats(glam::Mat4::IDENTITY.to_cols_array())),
        ];
        parts.extend(layout_primitive_parts(primitives));
        sort_parts(&mut parts[2..]);
        parts
    }

    /// Placements with a fully untextured mesh, a mixed UV layout, a world
    /// article target and a missing library tag, in object order.
    pub(crate) fn mesh_layout_fixture(root: &Path) -> Document {
        use crate::crp_export::{NewPart, write_circuit};
        use nfs_formats::crp::tags;

        let mut material = vec![0; 76];
        material[..4].copy_from_slice(&3u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"mesh");
        let geometry = write_circuit(
            vec![
                layout_article(
                    PLAIN_MESH_TAG,
                    "Plain mesh",
                    true,
                    &[layout_primitive(0.0, false)],
                ),
                layout_article(
                    MIXED_MESH_TAG,
                    "Mixed mesh",
                    true,
                    &[layout_primitive(10.0, true), layout_primitive(20.0, false)],
                ),
                layout_article(
                    WORLD_MESH_TAG,
                    "World mesh",
                    false,
                    &[layout_primitive(30.0, true)],
                ),
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                NewPart::part(tags::MT, 0, 1, material),
            ],
        )
        .unwrap();
        let scene = mesh_scene(&[
            (PLAIN_MESH_TAG, "Plain"),
            (MIXED_MESH_TAG, "Mixed"),
            (WORLD_MESH_TAG, "World"),
            (ABSENT_MESH_TAG, "Absent"),
        ]);
        let mut document = document(root);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.into_bytes()), geometry);
        document.set_objects_mode(true);
        document
    }

    fn decoded_object(
        document: &Document,
        bytes: &[u8],
        object_id: usize,
    ) -> crate::mesh_edit::PlacementMesh {
        let crp = Crp::parse(bytes).unwrap();
        crate::mesh_edit::decode_placement(&crp, bytes, document.object(object_id).unwrap())
            .unwrap()
    }

    fn article_tags(bytes: &[u8]) -> Vec<u32> {
        let crp = Crp::parse(bytes).unwrap();
        crp.articles(bytes)
            .unwrap()
            .iter()
            .filter_map(|article| {
                let entry = article.level(tags::BASE)?;
                Some(
                    Base::parse(crp.entry_data(bytes, entry).ok()?, entry.data_offset())
                        .ok()?
                        .tag_u32(),
                )
            })
            .collect()
    }

    #[test]
    fn mesh_edits_privatize_only_the_target_and_recover_the_binding_on_undo() {
        use crate::mesh_edit::{MeshOperation, MeshTriangleFace, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = shared_mesh_fixture(root.path());
        let original_scene = document.object_scene.clone().unwrap();
        let original_geometry = document.gameplay_geometry_bytes().unwrap();
        let original_placement = decoded_object(&document, &original_geometry, 0);
        assert_eq!(original_placement.meshes[0].polygons.len(), 2);
        let right_start = std::str::from_utf8(&original_scene)
            .unwrap()
            .match_indices("GEOM_ELEMENT")
            .nth(1)
            .unwrap()
            .0;
        let right_record = String::from_utf8(original_scene[right_start..].to_vec()).unwrap();

        let result = document
            .edit_mesh(
                0,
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
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(result.changed);
        assert_eq!(result.moved_vertices, 1);
        assert_eq!(result.replaced_polygons, 1);
        let asset = result.asset.as_ref().unwrap();
        let private_tag = asset.tag;
        assert_ne!(private_tag, SHARED_MESH_TAG);
        assert_eq!(asset.name, "Shared mesh");
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(private_tag)
        );
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(document.mesh_assets.len(), 1);
        assert!(document.has_unsaved_changes());

        let edited_geometry = document.gameplay_geometry_bytes().unwrap();
        let tags = article_tags(&edited_geometry);
        assert_eq!(
            tags.iter().filter(|&&tag| tag == SHARED_MESH_TAG).count(),
            1
        );
        assert_eq!(tags.iter().filter(|&&tag| tag == private_tag).count(), 1);
        let target = decoded_object(&document, &edited_geometry, 0);
        assert_eq!(
            target.meshes[0].vertices[0].position,
            Vec3::new(0.0, 2.0, 0.0)
        );
        assert_eq!(target.meshes[0].polygons[1].vertex_ids, [1, 3, 0]);
        assert_eq!(
            target.meshes[0].polygons[1].uvs,
            Some([[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]])
        );
        let sibling = decoded_object(&document, &edited_geometry, 1);
        assert_eq!(
            sibling.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>(),
            original_placement.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            sibling.meshes[0].polygons,
            original_placement.meshes[0].polygons
        );
        let before_crp = Crp::parse(&original_geometry).unwrap();
        let after_crp = Crp::parse(&edited_geometry).unwrap();
        let before_articles = before_crp.articles(&original_geometry).unwrap();
        let after_articles = after_crp.articles(&edited_geometry).unwrap();
        assert_eq!(
            before_crp
                .article_geometry(&original_geometry, &before_articles[0])
                .unwrap(),
            after_crp
                .article_geometry(&edited_geometry, &after_articles[0])
                .unwrap()
        );

        let edited_scene = document.scene_bytes().unwrap();
        let edited_text = std::str::from_utf8(&edited_scene).unwrap();
        assert!(edited_text.contains(&right_record));
        let parsed = Scene::parse(edited_text).unwrap();
        assert_eq!(
            Scene::param_u32(&parsed.elements[0], 0, 1),
            Some(private_tag)
        );
        assert_eq!(
            Scene::param_u32(&parsed.elements[1], 0, 1),
            Some(SHARED_MESH_TAG)
        );
        let edited_asset = document.mesh_assets[&private_tag].clone();

        document.undo();
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (0, 1));
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert!(document.mesh_assets.is_empty());
        assert_eq!(document.scene_bytes().unwrap(), original_scene);
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            original_geometry
        );
        assert!(!document.has_unsaved_changes());

        document.redo();
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(private_tag)
        );
        assert_eq!(document.mesh_assets.len(), 1);
        assert_eq!(document.mesh_assets[&private_tag], edited_asset);
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        assert!(document.has_unsaved_changes());

        for _ in 0..2 {
            document.undo();
            assert!(document.mesh_assets.is_empty());
            assert_eq!(document.scene_bytes().unwrap(), original_scene);
            assert_eq!(
                document.gameplay_geometry_bytes().unwrap(),
                original_geometry
            );
            document.redo();
            assert_eq!(document.mesh_assets[&private_tag], edited_asset);
            assert_eq!(document.scene_bytes().unwrap(), edited_scene);
            assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        }
    }

    #[test]
    fn terrain_height_edit_updates_buffers_and_leaves_gameplay_bytes_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let mut document = terrain_fixture(root.path());
        let before_geometry = document.gameplay_geometry_bytes().unwrap();
        let before_edges = document.edges.as_ref().unwrap().serialize().unwrap();
        let before_world = non_visual_article_payloads(&before_geometry);
        let before_materials = terrain_material_payloads(&before_geometry);
        let before_generation = document.import_generation();
        assert!(!before_world.is_empty());
        assert!(document.gameplay.route.is_none());

        let request = terrain_edit::TerrainHeightRequest {
            object_ids: vec![0, 1, 2],
            heights: vec![terrain_height(0, 8, 1.25)],
        };
        let result = document.edit_terrain(&request).unwrap();
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(result.moved_vertices, 3);
        assert_eq!(result.object_ids, vec![0, 1, 2]);
        assert_eq!(result.applied.len(), 1);
        assert_eq!(result.applied[0].world_y, 1.25);
        assert_eq!(result.applied[0].vertices.len(), 3);
        assert_eq!(result.assets.len(), 3);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(3));
        assert!(document.import_generation() > before_generation);
        assert!(
            result
                .assets
                .iter()
                .all(|asset| document.mesh_assets.contains_key(&asset.tag))
        );
        for (object_id, asset) in result.object_ids.iter().zip(&result.assets) {
            assert_eq!(
                document.object(*object_id).unwrap().source,
                MeshKey::Scn(asset.tag)
            );
            assert_ne!(asset.tag, TERRAIN_TAG);
        }

        // Each edited tile re-encodes the raised junction point, recomputed
        // normals and a bounds sphere that contains the new geometry.
        let joined = [4.0, 1.25, 4.0];
        for object_id in 0..3 {
            let geometry = encoded_terrain_geometry(&document, object_id);
            assert!(geometry.primitives.iter().all(|primitive| {
                primitive.normals.len() == primitive.positions.len()
                    && primitive.sphere[1] > 0.0
                    && primitive.positions.iter().all(|position| {
                        let centre = glam::Vec3::new(
                            primitive.sphere[0],
                            primitive.sphere[1],
                            primitive.sphere[2],
                        );
                        glam::Vec3::from_array(*position).distance(centre)
                            <= primitive.sphere[3] + 1e-5
                    })
            }));
            assert!(
                geometry
                    .primitives
                    .iter()
                    .any(|primitive| primitive.sphere[3] > 2.0),
                "raised terrain must refresh its bounds"
            );
        }

        // Re-inspecting the encoded geometry proves the seams survive the full
        // edit cycle: both junction seams still carry the raised world point.
        let edited_bytes = document.gameplay_geometry_bytes().unwrap();
        let edited_crp = Crp::parse(&edited_bytes).unwrap();
        let inspection = terrain_edit::inspect_terrain(
            &edited_crp,
            &edited_bytes,
            &document.objects,
            &[0, 1, 2],
        )
        .unwrap();
        assert!(inspection.require_unambiguous().is_ok());
        assert_eq!(inspection.seams.len(), 4);
        let raised_seams = inspection
            .seams
            .iter()
            .filter(|seam| {
                seam.world
                    .iter()
                    .any(|point| terrain_matches(*point, joined))
            })
            .count();
        assert_eq!(raised_seams, 2);
        for tile in &inspection.tiles {
            assert!(tile.editable);
            assert!(
                tile.meshes[0]
                    .vertices
                    .iter()
                    .any(|vertex| terrain_matches(vertex.world, joined))
            );
        }

        // Terrain is visual-only: the world article, its materials and the
        // collision/gameplay streams keep their exact payloads.
        assert_eq!(non_visual_article_payloads(&edited_bytes), before_world);
        assert_eq!(terrain_material_payloads(&edited_bytes), before_materials);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            before_edges
        );
        assert!(document.gameplay.route.is_none());

        // One undo restores every tile; redo reapplies the shared height.
        document.undo();
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (0, 1));
        assert!(document.mesh_assets.is_empty());
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), before_geometry);
        assert!(document.import_generation() > before_generation);
        document.redo();
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.mesh_assets.len(), 3);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_bytes);

        // A later height reuses each tile's active private tag instead of
        // allocating another article version namespace.
        let raised_vertex = inspection.tiles[0].meshes[0]
            .vertices
            .iter()
            .find(|vertex| terrain_matches(vertex.world, joined))
            .unwrap()
            .vertex_id;
        let second = document
            .edit_terrain(&terrain_edit::TerrainHeightRequest {
                object_ids: vec![0, 1, 2],
                heights: vec![terrain_height(0, raised_vertex, 1.5)],
            })
            .unwrap();
        assert!(second.changed);
        assert_eq!(second.revision, 4);
        assert_eq!(
            second
                .assets
                .iter()
                .map(|asset| asset.tag)
                .collect::<Vec<_>>(),
            result
                .assets
                .iter()
                .map(|asset| asset.tag)
                .collect::<Vec<_>>()
        );
        assert_eq!(document.mesh_assets.len(), 3);
        assert_eq!(document.history_lengths(), (2, 0));
    }

    #[test]
    fn mixed_mesh_and_terrain_history_restores_every_step_byte_exactly() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = terrain_fixture(root.path());
        let original_scene = document.scene_bytes_for_test().unwrap();
        let original_geometry = document.gameplay_geometry_bytes().unwrap();
        let original_dirty = document.has_unsaved_changes();

        // A mesh edit first, then a terrain batch on top. History order is
        // [mesh, compound terrain], so undo must unwind the compound entry
        // atomically before the mesh entry.
        let mesh_edit = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 4,
                    position: [2.0, 0.5, 2.0],
                })],
            )
            .unwrap();
        assert!(mesh_edit.changed);
        let mesh_tag = mesh_edit.asset.as_ref().unwrap().tag;
        let mesh_asset = document.mesh_assets[&mesh_tag].clone();
        let mesh_scene = document.scene_bytes_for_test().unwrap();
        let mesh_geometry = document.gameplay_geometry_bytes().unwrap();
        let mesh_dirty = document.has_unsaved_changes();
        assert_eq!(document.history_lengths(), (1, 0));

        // The terrain batch joins all three tiles at the [4, 0, 4] junction.
        let inspection = {
            let bytes = document.gameplay_geometry_bytes().unwrap();
            let crp = Crp::parse(&bytes).unwrap();
            terrain_edit::inspect_terrain(&crp, &bytes, &document.objects, &[0, 1, 2]).unwrap()
        };
        let junction = inspection.tiles[0].meshes[0]
            .vertices
            .iter()
            .find(|vertex| terrain_matches(vertex.world, [4.0, 0.0, 4.0]))
            .unwrap()
            .vertex_id;
        let terrain_edit = document
            .edit_terrain(&terrain_edit::TerrainHeightRequest {
                object_ids: vec![0, 1, 2],
                heights: vec![terrain_height(0, junction, 1.25)],
            })
            .unwrap();
        assert!(terrain_edit.changed);
        assert_eq!(terrain_edit.moved_vertices, 3);
        assert_eq!(terrain_edit.assets.len(), 3);
        assert_eq!(terrain_edit.assets[0].tag, mesh_tag);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.last_undo_compound_len(), Some(3));
        let terrain_scene = document.scene_bytes_for_test().unwrap();
        let terrain_geometry = document.gameplay_geometry_bytes().unwrap();
        let terrain_dirty = document.has_unsaved_changes();
        assert_ne!(terrain_geometry, mesh_geometry);

        // Undo the compound terrain entry as one unit.
        document.undo();
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (1, 1));
        assert_eq!(document.scene_bytes_for_test().unwrap(), mesh_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), mesh_geometry);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(mesh_tag));
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(TERRAIN_TAG)
        );
        assert_eq!(
            document.object(2).unwrap().source,
            MeshKey::Scn(TERRAIN_TAG)
        );
        assert_eq!(document.mesh_assets.len(), 1);
        assert_eq!(document.mesh_assets[&mesh_tag], mesh_asset);
        assert_eq!(document.has_unsaved_changes(), mesh_dirty);

        // Then the mesh entry, back to the loaded document.
        document.undo();
        assert_eq!(document.revision(), 4);
        assert_eq!(document.history_lengths(), (0, 2));
        assert_eq!(document.scene_bytes_for_test().unwrap(), original_scene);
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            original_geometry
        );
        assert!(document.mesh_assets.is_empty());
        for object_id in 0..3 {
            assert_eq!(
                document.object(object_id).unwrap().source,
                MeshKey::Scn(TERRAIN_TAG)
            );
        }
        assert_eq!(document.has_unsaved_changes(), original_dirty);

        // Redo in reverse: mesh entry, then the compound terrain entry.
        document.redo();
        assert_eq!(document.revision(), 5);
        assert_eq!(document.history_lengths(), (1, 1));
        assert_eq!(document.scene_bytes_for_test().unwrap(), mesh_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), mesh_geometry);
        assert_eq!(document.mesh_assets[&mesh_tag], mesh_asset);
        assert_eq!(document.has_unsaved_changes(), mesh_dirty);
        document.redo();
        assert_eq!(document.revision(), 6);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.scene_bytes_for_test().unwrap(), terrain_scene);
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            terrain_geometry
        );
        assert_eq!(document.mesh_assets.len(), 3);
        assert_eq!(document.has_unsaved_changes(), terrain_dirty);
    }

    #[test]
    fn a_terrain_request_that_repeats_current_heights_is_a_true_no_op() {
        let root = tempfile::tempdir().unwrap();
        let mut document = terrain_fixture(root.path());
        let before_geometry = document.gameplay_geometry_bytes().unwrap();
        let before_scene = document.scene_bytes_for_test().unwrap();
        let before_generation = document.import_generation();
        let before_dirty = document.has_unsaved_changes();
        assert_eq!(document.history_lengths(), (0, 0));

        let result = document
            .edit_terrain(&terrain_edit::TerrainHeightRequest {
                object_ids: vec![0, 1, 2],
                heights: vec![terrain_height(0, 8, 0.0)],
            })
            .unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, document.revision());
        assert_eq!(result.moved_vertices, 0);
        assert!(result.assets.is_empty());
        assert!(result.object_ids.is_empty());
        // The seam set still resolves the requested junction and reports the
        // height it would have applied; nothing is committed for it.
        assert_eq!(result.applied.len(), 1);
        assert_eq!(result.applied[0].world_y, 0.0);
        assert_eq!(result.applied[0].vertices.len(), 3);

        assert_eq!(document.history_lengths(), (0, 0));
        assert!(document.mesh_assets.is_empty());
        assert_eq!(document.import_generation(), before_generation);
        assert_eq!(document.has_unsaved_changes(), before_dirty);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), before_geometry);
        assert_eq!(document.scene_bytes_for_test().unwrap(), before_scene);
    }

    #[test]
    fn later_mesh_edits_reuse_the_private_tag_and_history_restores_versions() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = shared_mesh_fixture(root.path());
        let original_geometry = document.gameplay_geometry_bytes().unwrap();

        let first = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        let tag = first.asset.as_ref().unwrap().tag;
        let first_asset = document.mesh_assets[&tag].clone();
        let first_geometry = document.gameplay_geometry_bytes().unwrap();

        let second = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 1,
                    position: [2.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        assert_eq!(second.asset.as_ref().unwrap().tag, tag);
        assert_eq!(document.mesh_assets.len(), 1);
        let second_asset = document.mesh_assets[&tag].clone();
        assert_ne!(second_asset, first_asset);
        let second_geometry = document.gameplay_geometry_bytes().unwrap();
        assert_ne!(second_geometry, first_geometry);
        assert_eq!(document.history_lengths(), (2, 0));

        document.undo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.mesh_assets[&tag], first_asset);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), first_geometry);
        document.undo();
        assert!(document.mesh_assets.is_empty());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            original_geometry
        );

        document.redo();
        assert_eq!(document.mesh_assets[&tag], first_asset);
        document.redo();
        assert_eq!(document.mesh_assets[&tag], second_asset);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), second_geometry);
    }

    #[test]
    fn editing_a_clone_privatizes_it_instead_of_rewriting_the_shared_tag() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = shared_mesh_fixture(root.path());
        let first = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        let tag = first.asset.as_ref().unwrap().tag;
        let first_asset = document.mesh_assets[&tag].clone();
        let first_geometry = document.gameplay_geometry_bytes().unwrap();
        let sibling = decoded_object(&document, &first_geometry, 0);

        let cloned = document.duplicate_object(0, [8.0, 0.0, 0.0]).unwrap();
        let clone_id = cloned.object_ids[0];
        assert_eq!(document.object(clone_id).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), first_geometry);

        let second = document
            .edit_mesh(
                clone_id,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 1,
                    position: [2.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        let clone_tag = second.asset.as_ref().unwrap().tag;
        assert_ne!(clone_tag, tag);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(
            document.object(clone_id).unwrap().source,
            MeshKey::Scn(clone_tag)
        );
        assert_eq!(document.mesh_assets.len(), 2);
        assert_eq!(document.mesh_assets[&tag], first_asset);

        let edited_geometry = document.gameplay_geometry_bytes().unwrap();
        let unchanged = decoded_object(&document, &edited_geometry, 0);
        assert_eq!(unchanged.meshes[0].polygons, sibling.meshes[0].polygons);
        assert_eq!(
            unchanged.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>(),
            sibling.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>()
        );
        let clone = decoded_object(&document, &edited_geometry, clone_id);
        assert_eq!(
            clone.meshes[0].vertices[1].position,
            Vec3::new(2.0, 2.0, 0.0)
        );
        let tags = article_tags(&edited_geometry);
        assert_eq!(tags.iter().filter(|&&value| value == tag).count(), 1);
        assert_eq!(tags.iter().filter(|&&value| value == clone_tag).count(), 1);

        document.undo();
        assert_eq!(document.object(clone_id).unwrap().source, MeshKey::Scn(tag));
        assert!(!document.mesh_assets.contains_key(&clone_tag));
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), first_geometry);
        document.redo();
        assert_eq!(
            document.object(clone_id).unwrap().source,
            MeshKey::Scn(clone_tag)
        );
        assert_eq!(document.mesh_assets[&tag], first_asset);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
    }

    #[test]
    fn undoing_a_shared_private_edit_keeps_the_referenced_version() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = shared_mesh_fixture(root.path());
        let first = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        let tag = first.asset.as_ref().unwrap().tag;
        let first_asset = document.mesh_assets[&tag].clone();
        let cloned = document.duplicate_object(0, [8.0, 0.0, 0.0]).unwrap();
        let clone_id = cloned.object_ids[0];
        let shared_geometry = document.gameplay_geometry_bytes().unwrap();
        let shared_clone = decoded_object(&document, &shared_geometry, clone_id);

        // History must unwind the clone before the mesh edit, so the clone is
        // a deleted record when the edit is undone. Its SCN source still names
        // the private tag so redo can revive it, which keeps the version alive.
        document.undo();
        document.undo();
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(
            document.objects[clone_id].source,
            MeshKey::Scn(tag),
            "an undone clone keeps its source so redo can revive it"
        );
        assert_eq!(document.mesh_assets[&tag], first_asset);

        document.redo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        document.redo();
        assert_eq!(document.object(clone_id).unwrap().source, MeshKey::Scn(tag));
        let redone_geometry = document.gameplay_geometry_bytes().unwrap();
        assert_eq!(redone_geometry, shared_geometry);
        let redone_clone = decoded_object(&document, &redone_geometry, clone_id);
        assert_eq!(
            redone_clone.meshes[0].polygons,
            shared_clone.meshes[0].polygons
        );
        assert_eq!(
            redone_clone.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>(),
            shared_clone.meshes[0]
                .vertices
                .iter()
                .map(|vertex| vertex.position)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn mesh_edit_rejects_a_full_article_table_without_side_effects() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document =
            shared_mesh_fixture_with(root.path(), padded_shared_mesh_geometry(65_534));
        let original_scene = document.scene_bytes().unwrap();
        let original_geometry = document.gameplay_geometry_bytes().unwrap();
        assert_eq!(
            Crp::parse(&original_geometry)
                .unwrap()
                .articles(&original_geometry)
                .unwrap()
                .len(),
            65_535
        );

        let error = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no room for another private article"),
            "{error}"
        );
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert!(document.mesh_assets.is_empty());
        assert_eq!(document.scene_bytes().unwrap(), original_scene);
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            original_geometry
        );
    }

    #[test]
    fn private_tag_allocation_skips_a_reserved_imported_tag() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document =
            shared_mesh_fixture_with(root.path(), shared_mesh_geometry_with_library_tag(b"I000"));
        let result = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 2.0, 0.0],
                })],
            )
            .unwrap();
        let tag = result.asset.as_ref().unwrap().tag;
        assert_eq!(tag, u32::from_le_bytes(*b"I001"));
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        let tags = article_tags(&document.gameplay_geometry_bytes().unwrap());
        assert!(tags.contains(&u32::from_le_bytes(*b"I000")));
        assert!(tags.contains(&tag));
    }

    #[test]
    fn rejected_or_noop_mesh_edits_create_no_asset_or_history() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let root = tempfile::tempdir().unwrap();
        let mut document = shared_mesh_fixture(root.path());
        let original_scene = document.scene_bytes().unwrap();
        let original_geometry = document.gameplay_geometry_bytes().unwrap();

        let noop = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 0,
                    position: [0.0, 0.0, 0.0],
                })],
            )
            .unwrap();
        assert!(!noop.changed);
        assert!(noop.asset.is_none());
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert!(document.mesh_assets.is_empty());

        let error = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 99,
                    position: [1.0, 1.0, 1.0],
                })],
            )
            .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<crate::mesh_edit::MeshError>()
                .unwrap()
                .code,
            "invalid_reference"
        );
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert!(document.mesh_assets.is_empty());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(document.scene_bytes().unwrap(), original_scene);
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            original_geometry
        );
    }

    #[test]
    fn shared_mesh_edit_stages_and_reopens_only_the_reshaped_placement() {
        use crate::import::{Installation, Track};
        use crate::mesh_edit::{MeshOperation, MeshTriangleFace, MeshVertexMove};

        /// Raw part payloads per article, in table order. Table offsets may
        /// move when an article is appended, but the shared article's payload
        /// must stay byte-identical.
        fn library_payloads(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
            let crp = Crp::parse(bytes).unwrap();
            crp.articles(bytes)
                .unwrap()
                .iter()
                .map(|article| {
                    article
                        .parts
                        .iter()
                        .map(|entry| {
                            bytes[entry.data_offset()..entry.data_offset() + entry.data_len()]
                                .to_vec()
                        })
                        .collect()
                })
                .collect()
        }

        fn load_document(track: Track) -> Document {
            let mut document =
                Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
            document.load_objects(track.objects, track.object_scene, track.track_geometry);
            document.load_assets(track.assets);
            document.load_textures(track.texture_catalog);
            document.edges = track.edges;
            document
        }

        /// Compares the drawable content of a shared article before and after
        /// a private article is appended. Appending shifts internal table
        /// indices such as `vertex_part`, but positions, corners and material
        /// bindings must stay identical.
        fn assert_same_visual(
            actual: &crate::mesh_edit::DecodedMesh,
            expected: &crate::mesh_edit::DecodedMesh,
        ) {
            assert_eq!(actual.name, expected.name);
            assert_eq!(actual.tag, expected.tag);
            assert_eq!(actual.materials, expected.materials);
            assert_eq!(
                actual
                    .vertices
                    .iter()
                    .map(|vertex| (vertex.vertex_id, vertex.position, vertex.source_index))
                    .collect::<Vec<_>>(),
                expected
                    .vertices
                    .iter()
                    .map(|vertex| (vertex.vertex_id, vertex.position, vertex.source_index))
                    .collect::<Vec<_>>()
            );
            assert_eq!(actual.polygons, expected.polygons);
        }

        /// The shared-mesh library article behind one world ground article, so
        /// the synthetic track survives `Installation::load`.
        fn shared_mesh_track_geometry() -> Vec<u8> {
            use crate::crp_export::{NewPart, copy_parts, write_circuit};
            use nfs_formats::crp::{Primitive, prim_type, tags};

            let mesh_bytes = shared_mesh_geometry();
            let mesh_crp = Crp::parse(&mesh_bytes).unwrap();
            let mesh_articles = mesh_crp.articles(&mesh_bytes).unwrap();
            let ground = Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: 0,
                material: 0,
                key_hi: 0,
                sphere: [0.0; 4],
                positions: vec![
                    [-10.0, 0.0, -10.0],
                    [10.0, 0.0, -10.0],
                    [10.0, 0.0, 10.0],
                    [-10.0, 0.0, 10.0],
                ],
                normals: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                vertex_indices: vec![0, 1, 2, 0, 2, 3],
                uv_indices: vec![0, 1, 2, 0, 2, 3],
                vt_first: 0,
            };
            let mut base = vec![0; 112];
            base[68..72].copy_from_slice(b"WRLD");
            let mut world = vec![
                NewPart::level(tags::BASE, base),
                NewPart::level(tags::NAME, b"Ground\0".to_vec()),
            ];
            world.extend(primitive_parts(&[ground]).unwrap());
            let mut articles = vec![world];
            for article in &mesh_articles {
                articles.push(copy_parts(&mesh_crp, &mesh_bytes, &article.parts).unwrap());
            }
            write_circuit(articles, copied_levels(&mesh_crp, &mesh_bytes)).unwrap()
        }

        const WORLD_TAG: u32 = u32::from_le_bytes(*b"WRLD");

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let restaging = tempfile::tempdir().unwrap();
        let isolated = tempfile::tempdir().unwrap();
        let scene_path = PathBuf::from("GameData/Track/Coastal_FStart.scn");
        let geometry_path = PathBuf::from("GameData/Track/Coastal.crp");
        let fsh_path = PathBuf::from("GameData/Track/Coastal.FSH");
        let untouched = [
            fsh_path.clone(),
            PathBuf::from("GameData/Track/Coastal.env"),
            PathBuf::from("GameData/Track/Coastal.map"),
            PathBuf::from("GameData/Track/Coastal_Cameras.scn"),
        ];

        let fixture = shared_mesh_fixture_with(source.path(), shared_mesh_track_geometry());
        let source_scene = fixture.object_scene.clone().unwrap();
        let source_geometry = fixture.gameplay_geometry_bytes().unwrap();
        write_track_resources(
            &fixture,
            &source_geometry,
            std::str::from_utf8(&source_scene).unwrap(),
        );
        drop(fixture);
        let source_hashes = tree_fingerprint(source.path());
        let source_contents = tree_contents(source.path());
        assert_eq!(source_contents[&scene_path], source_scene);
        assert_eq!(source_contents[&geometry_path], source_geometry);

        macro_rules! source_unchanged {
            ($operation:expr) => {{
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "before {}",
                    stringify!($operation)
                );
                let result = $operation;
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "after {}",
                    stringify!($operation)
                );
                assert_eq!(
                    tree_contents(source.path()),
                    source_contents,
                    "after {}",
                    stringify!($operation)
                );
                result
            }};
        }

        // Open the written source installation rather than reusing the fixture's
        // in-memory state, so every later byte comparison starts from disk.
        let installation =
            source_unchanged!(Installation::discover(source.path()).expect("discover source"));
        let track = source_unchanged!(installation.load("coastal").expect("load source"));
        let mut document = load_document(track);
        assert!(!document.has_unsaved_changes());
        assert!(document.can_stage_track());
        assert_eq!(document.scene_objects().count(), 2);
        let baseline = document.inspect_mesh(0).unwrap();
        let sibling_baseline = document.inspect_mesh(1).unwrap();
        assert_eq!(baseline.asset_tag, SHARED_MESH_TAG);
        assert_eq!(sibling_baseline.asset_tag, SHARED_MESH_TAG);
        assert_eq!(baseline.meshes, sibling_baseline.meshes);
        assert_eq!(baseline.meshes[0].vertices[0].position, Vec3::ZERO);
        assert_eq!(baseline.meshes[0].polygons[1].vertex_ids, [1, 3, 2]);

        let result = source_unchanged!(
            document
                .edit_mesh(
                    0,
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
                .unwrap()
        );
        let private_tag = result.asset.as_ref().unwrap().tag;
        assert_ne!(private_tag, SHARED_MESH_TAG);
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(private_tag)
        );
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        let edited_scene = source_unchanged!(document.scene_bytes().unwrap());
        let edited_geometry = source_unchanged!(document.gameplay_geometry_bytes().unwrap());
        let edited_text = std::str::from_utf8(&edited_scene).unwrap();
        let parsed = Scene::parse(edited_text).unwrap();
        assert_eq!(
            Scene::param_u32(&parsed.elements[0], 0, 1),
            Some(private_tag)
        );
        assert_eq!(
            Scene::param_u32(&parsed.elements[1], 0, 1),
            Some(SHARED_MESH_TAG)
        );
        let source_text = std::str::from_utf8(&source_scene).unwrap();
        let sibling_record =
            &source_text[source_text.match_indices("GEOM_ELEMENT").nth(1).unwrap().0..];
        assert!(
            edited_text.contains(sibling_record),
            "the sibling SCN record must keep its exact source bytes"
        );
        assert_eq!(
            article_tags(&edited_geometry),
            [WORLD_TAG, SHARED_MESH_TAG, NATIVE_TAG, private_tag]
        );
        let source_articles = library_payloads(&source_geometry);
        assert_eq!(source_articles.len(), 3);
        let edited_articles = library_payloads(&edited_geometry);
        assert_eq!(edited_articles.len(), source_articles.len() + 1);
        assert_eq!(
            &edited_articles[..source_articles.len()],
            &source_articles[..],
            "existing article payloads must stay byte-identical"
        );
        assert_ne!(edited_articles[source_articles.len()], source_articles[1]);
        let edited_target = decoded_object(&document, &edited_geometry, 0);
        assert_eq!(
            edited_target.meshes[0].vertices[0].position,
            Vec3::new(0.0, 2.0, 0.0)
        );
        assert_eq!(edited_target.meshes[0].polygons[1].vertex_ids, [1, 3, 0]);
        let edited_sibling = decoded_object(&document, &edited_geometry, 1);
        assert_eq!(edited_sibling.meshes.len(), 1);
        assert_same_visual(&edited_sibling.meshes[0], &baseline.meshes[0]);

        // An independently writable camera change proves the save gate rejects
        // the whole save instead of writing that resource around the pending
        // scene and geometry.
        source_unchanged!(document.select(0));
        source_unchanged!(document.move_selected([25.0, 4.0, 5.0]).unwrap());
        assert_eq!(document.revision(), 2);
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty());
        assert_eq!(report.failed, ["Pending mesh edits require Stage track"]);
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);

        let staged = source_unchanged!(document.stage_track(staging.path()).unwrap());
        assert!(document.has_unsaved_changes(), "staging must stay pending");
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        let staged_contents = tree_contents(&staged);
        assert_eq!(staged_contents[&scene_path], edited_scene);
        assert_eq!(staged_contents[&geometry_path], edited_geometry);
        assert_eq!(staged_contents[&fsh_path], source_contents[&fsh_path]);
        let staged_scene_text = std::str::from_utf8(&staged_contents[&scene_path]).unwrap();
        assert!(staged_scene_text.contains(sibling_record));
        let staged_scene = Scene::parse(staged_scene_text).unwrap();
        assert_eq!(
            Scene::param_u32(&staged_scene.elements[0], 0, 1),
            Some(private_tag)
        );
        assert_eq!(
            Scene::param_u32(&staged_scene.elements[1], 0, 1),
            Some(SHARED_MESH_TAG)
        );
        let staged_articles = library_payloads(&staged_contents[&geometry_path]);
        assert_eq!(staged_articles.len(), source_articles.len() + 1);
        assert_eq!(
            &staged_articles[..source_articles.len()],
            &source_articles[..]
        );
        assert_ne!(staged_articles[source_articles.len()], source_articles[1]);
        let staged_target = decoded_object(&document, &staged_contents[&geometry_path], 0);
        assert_eq!(
            staged_target.meshes[0].vertices[0].position,
            Vec3::new(0.0, 2.0, 0.0)
        );
        assert_eq!(staged_target.meshes[0].polygons[1].vertex_ids, [1, 3, 0]);
        assert_eq!(
            staged_target.meshes[0].polygons[1].uvs,
            Some([[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]])
        );
        let staged_sibling = decoded_object(&document, &staged_contents[&geometry_path], 1);
        assert_eq!(staged_sibling.meshes.len(), 1);
        assert_same_visual(&staged_sibling.meshes[0], &baseline.meshes[0]);

        // Overlay the actual staged resources on a separate synthetic copy,
        // retaining the stock discovery files that Stage track does not emit.
        with_unchanged_sources(&[source.path()], || {
            for (path, bytes) in &source_contents {
                write_resource(isolated.path(), path, bytes);
            }
            for (path, bytes) in &staged_contents {
                write_resource(isolated.path(), path, bytes);
            }
        });
        let isolated_hashes = tree_fingerprint(isolated.path());
        let isolated_contents = tree_contents(isolated.path());
        for path in &untouched {
            assert_eq!(isolated_hashes[path], source_hashes[path], "{path:?}");
            assert_eq!(isolated_contents[path], source_contents[path], "{path:?}");
        }
        let reopened_track = source_unchanged!(
            Installation::discover(isolated.path())
                .expect("discover staged copy")
                .load("coastal")
                .expect("load staged copy")
        );
        let mut library_tags: Vec<u32> = reopened_track
            .geometry
            .library
            .iter()
            .map(|asset| asset.tag)
            .collect();
        library_tags.sort_unstable();
        let mut expected_tags = vec![SHARED_MESH_TAG, NATIVE_TAG, private_tag];
        expected_tags.sort_unstable();
        assert_eq!(library_tags, expected_tags);
        let mut reopened = load_document(reopened_track);
        assert_eq!(reopened.revision(), 0);
        assert_eq!(reopened.selected_object_id, None);
        assert_eq!(reopened.history_lengths(), (0, 0));
        assert!(!reopened.has_unsaved_changes());
        let placements: Vec<_> = reopened
            .scene_objects()
            .map(|object| (object.name.clone(), object.source))
            .collect();
        assert_eq!(placements.len(), 2);
        assert!(placements[0].0.starts_with("Left"), "{}", placements[0].0);
        assert_eq!(placements[0].1, MeshKey::Scn(private_tag));
        assert!(placements[1].0.starts_with("Right"), "{}", placements[1].0);
        assert_eq!(placements[1].1, MeshKey::Scn(SHARED_MESH_TAG));
        let reopened_target = reopened.inspect_mesh(0).unwrap();
        assert_eq!(reopened_target.asset_tag, private_tag);
        assert_eq!(reopened_target.meshes[0].tag, private_tag);
        assert_eq!(
            reopened_target.meshes[0].vertices[0].position,
            Vec3::new(0.0, 2.0, 0.0)
        );
        assert_eq!(reopened_target.meshes[0].polygons[1].vertex_ids, [1, 3, 0]);
        assert_eq!(
            reopened_target.meshes[0].polygons[1].uvs,
            Some([[0.1, 0.2], [0.3, 0.4], [0.5, 0.6]])
        );
        let reopened_sibling = reopened.inspect_mesh(1).unwrap();
        assert_eq!(reopened_sibling.asset_tag, SHARED_MESH_TAG);
        assert_eq!(reopened_sibling.meshes.len(), 1);
        assert_same_visual(&reopened_sibling.meshes[0], &baseline.meshes[0]);
        assert_eq!(
            reopened.scene_bytes().unwrap(),
            staged_contents[&scene_path]
        );
        assert_eq!(
            reopened.gameplay_geometry_bytes().unwrap(),
            staged_contents[&geometry_path]
        );

        // A reopened document edits the target through another private tag and
        // restores the exact staged bytes on undo.
        let loaded_scene = reopened.scene_bytes().unwrap();
        let loaded_geometry = reopened.gameplay_geometry_bytes().unwrap();
        let second = with_unchanged_sources(&[source.path(), isolated.path()], || {
            reopened
                .edit_mesh(
                    0,
                    0,
                    &[MeshOperation::MoveVertex(MeshVertexMove {
                        vertex_id: 1,
                        position: [3.0, 0.0, 0.0],
                    })],
                )
                .unwrap()
        });
        let second_tag = second.asset.as_ref().unwrap().tag;
        assert_ne!(second_tag, private_tag);
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(second_tag));
        assert_eq!(reopened.revision(), 1);
        assert!(reopened.has_unsaved_changes());
        let second_scene = reopened.scene_bytes().unwrap();
        let second_geometry = reopened.gameplay_geometry_bytes().unwrap();
        assert_ne!(second_scene, loaded_scene);
        assert_ne!(second_geometry, loaded_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert_eq!(reopened.revision(), 2);
        assert_eq!(reopened.history_lengths(), (0, 1));
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(
            reopened.object(0).unwrap().source,
            MeshKey::Scn(private_tag)
        );
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.redo());
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(second_tag));
        assert_eq!(reopened.scene_bytes().unwrap(), second_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), second_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        assert_eq!(tree_contents(isolated.path()), isolated_contents);

        // Undo the camera and mesh edits on the original document: the exact
        // source scene and geometry return, Save has nothing to publish, and a
        // fresh stage reproduces the source resources byte for byte.
        source_unchanged!(document.undo());
        assert!(document.has_unsaved_changes());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(private_tag)
        );
        source_unchanged!(document.undo());
        assert_eq!(document.revision(), 4);
        assert_eq!(document.history_lengths(), (0, 2));
        assert!(!document.has_unsaved_changes());
        assert!(document.mesh_assets.is_empty());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SHARED_MESH_TAG)
        );
        assert_eq!(document.scene_bytes().unwrap(), source_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), source_geometry);
        assert_eq!(document.camera_positions().next(), Some([1.0, 2.0, 3.0]));
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty() && report.failed.is_empty());
        let restored = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let restored_contents = tree_contents(&restored);
        assert_eq!(restored_contents[&scene_path], source_contents[&scene_path]);
        assert_eq!(
            restored_contents[&geometry_path],
            source_contents[&geometry_path]
        );
        assert_eq!(restored_contents[&fsh_path], source_contents[&fsh_path]);

        // Redo both edits: staging reproduces the first edited snapshot, and
        // the source tree still matches its initial hashes and bytes.
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        assert!(document.has_unsaved_changes());
        assert_eq!(document.revision(), 6);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        let redone = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let redone_contents = tree_contents(&redone);
        assert_eq!(redone_contents[&scene_path], staged_contents[&scene_path]);
        assert_eq!(
            redone_contents[&geometry_path],
            staged_contents[&geometry_path]
        );
        assert_eq!(redone_contents[&fsh_path], staged_contents[&fsh_path]);
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
        assert_eq!(tree_contents(source.path()), source_contents);
    }

    #[test]
    fn terrain_pair_stages_and_reopens_at_the_requested_height() {
        use crate::import::{Installation, Track};

        /// Raw part payloads per article, in table order. Appending private
        /// articles may move table offsets, but every source payload and every
        /// material row must stay byte-identical.
        fn library_payloads(bytes: &[u8]) -> Vec<Vec<Vec<u8>>> {
            let crp = Crp::parse(bytes).unwrap();
            crp.articles(bytes)
                .unwrap()
                .iter()
                .map(|article| {
                    article
                        .parts
                        .iter()
                        .map(|entry| {
                            bytes[entry.data_offset()..entry.data_offset() + entry.data_len()]
                                .to_vec()
                        })
                        .collect()
                })
                .collect()
        }

        fn load_document(track: Track) -> Document {
            let mut document =
                Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
            document.load_objects(track.objects, track.object_scene, track.track_geometry);
            document.load_assets(track.assets);
            document.load_textures(track.texture_catalog);
            document.edges = track.edges;
            document
        }

        fn article_geometry(bytes: &[u8], tag: u32) -> nfs_formats::crp::ArticleGeometry {
            let crp = Crp::parse(bytes).unwrap();
            let articles = crp.articles(bytes).unwrap();
            let article = articles
                .iter()
                .find(|article| {
                    article.level(tags::BASE).is_some_and(|entry| {
                        Base::parse(crp.entry_data(bytes, entry).unwrap(), entry.data_offset())
                            .unwrap()
                            .tag_u32()
                            == tag
                    })
                })
                .unwrap_or_else(|| panic!("no article for tag {tag}"));
            crp.article_geometry(bytes, article).unwrap()
        }

        /// The writer's encoded normal and bound conventions: one unit normal
        /// per packed position and a bounding sphere that contains all of them.
        fn assert_terrain_normals_and_bounds(bytes: &[u8], tag: u32) {
            let geometry = article_geometry(bytes, tag);
            assert!(!geometry.primitives.is_empty());
            for primitive in &geometry.primitives {
                assert!(!primitive.positions.is_empty());
                assert_eq!(primitive.normals.len(), primitive.positions.len());
                assert!(primitive.sphere[3] > 0.0);
                let centre = glam::Vec3::new(
                    primitive.sphere[0],
                    primitive.sphere[1],
                    primitive.sphere[2],
                );
                for (position, normal) in primitive.positions.iter().zip(&primitive.normals) {
                    assert!((glam::Vec3::from_array(*normal).length() - 1.0).abs() <= 1e-4);
                    assert!(
                        glam::Vec3::from_array(*position).distance(centre)
                            <= primitive.sphere[3] + 1e-5
                    );
                }
            }
        }

        /// Positions that disappeared and appeared between two copies. The
        /// private writer packs positions again, so decoded vertex IDs are not
        /// stable; the drawn geometry is compared as a position multiset.
        fn position_delta(
            before: &mesh_edit::PlacementMesh,
            after: &mesh_edit::PlacementMesh,
        ) -> (Vec<glam::Vec3>, Vec<glam::Vec3>) {
            assert_eq!(after.meshes.len(), before.meshes.len());
            let mut remaining: Vec<_> = after
                .meshes
                .iter()
                .flat_map(|mesh| mesh.vertices.iter().map(|vertex| vertex.position))
                .collect();
            let mut removed = Vec::new();
            for position in before
                .meshes
                .iter()
                .flat_map(|mesh| mesh.vertices.iter().map(|vertex| vertex.position))
            {
                if let Some(index) = remaining
                    .iter()
                    .position(|candidate| *candidate == position)
                {
                    remaining.remove(index);
                } else {
                    removed.push(position);
                }
            }
            (removed, remaining)
        }

        const WORLD_TAG: u32 = u32::from_le_bytes(*b"WRLD");
        const REQUESTED_HEIGHT: f32 = 1.25;

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let restaging = tempfile::tempdir().unwrap();
        let isolated = tempfile::tempdir().unwrap();
        let scene_path = PathBuf::from("GameData/Track/Coastal_FStart.scn");
        let geometry_path = PathBuf::from("GameData/Track/Coastal.crp");
        let fsh_path = PathBuf::from("GameData/Track/Coastal.FSH");
        let edg_path = PathBuf::from("GameData/Track/Coastal.edg");
        let untouched = [
            fsh_path.clone(),
            PathBuf::from("GameData/Track/Coastal.env"),
            PathBuf::from("GameData/Track/Coastal.map"),
            PathBuf::from("GameData/Track/Coastal_Cameras.scn"),
        ];

        let fixture = terrain_pair_fixture(source.path());
        let source_scene = fixture.object_scene.clone().unwrap();
        let source_geometry = fixture.gameplay_geometry_bytes().unwrap();
        let source_edges = fixture.edges.as_ref().unwrap().serialize().unwrap();
        write_track_resources(
            &fixture,
            &source_geometry,
            std::str::from_utf8(&source_scene).unwrap(),
        );
        write_resource(&fixture.installation, &edg_path, &source_edges);
        drop(fixture);
        let source_hashes = tree_fingerprint(source.path());
        let source_contents = tree_contents(source.path());
        assert_eq!(source_contents[&scene_path], source_scene);
        assert_eq!(source_contents[&geometry_path], source_geometry);
        assert_eq!(source_contents[&edg_path], source_edges);
        let source_articles = library_payloads(&source_geometry);
        assert_eq!(
            article_tags(&source_geometry),
            [WORLD_TAG, TERRAIN_TAG, NATIVE_TAG]
        );
        let source_world_payloads = non_visual_article_payloads(&source_geometry);
        let source_materials = terrain_material_payloads(&source_geometry);
        let source_tile = article_geometry(&source_geometry, TERRAIN_TAG);
        assert_eq!(source_tile.primitives.len(), 1);

        macro_rules! source_unchanged {
            ($operation:expr) => {{
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "before {}",
                    stringify!($operation)
                );
                let result = $operation;
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "after {}",
                    stringify!($operation)
                );
                assert_eq!(
                    tree_contents(source.path()),
                    source_contents,
                    "after {}",
                    stringify!($operation)
                );
                result
            }};
        }

        // Open the written source installation rather than reusing the
        // fixture's in-memory state, so every later byte comparison starts
        // from disk.
        let installation =
            source_unchanged!(Installation::discover(source.path()).expect("discover source"));
        let track = source_unchanged!(installation.load("coastal").expect("load source"));
        let mut document = load_document(track);
        assert!(!document.has_unsaved_changes());
        assert!(document.can_stage_track());
        assert_eq!(document.scene_bytes().unwrap(), source_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), source_geometry);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            source_edges
        );
        assert!(document.gameplay.route.is_none());

        let inspection = source_unchanged!(document.inspect_terrain(&[0, 1]).unwrap());
        inspection.require_unambiguous().unwrap();
        assert_eq!(inspection.seams.len(), 2);
        assert!(inspection.tiles.iter().all(|tile| tile.editable));
        let seam_vertex = inspection.tile(0).unwrap().meshes[0]
            .vertices
            .iter()
            .find(|vertex| terrain_matches(vertex.world, [4.0, 0.0, 2.0]))
            .copied()
            .expect("the centre seam vertex");
        assert!(seam_vertex.boundary && seam_vertex.editable);
        let source_left = decoded_object(&document, &source_geometry, 0);
        let source_right = decoded_object(&document, &source_geometry, 1);

        // One absolute world height on the seam joins both copies: the seam
        // set moves one position per tile and commits one compound history
        // entry.
        let result = source_unchanged!(
            document
                .edit_terrain(&terrain_edit::TerrainHeightRequest {
                    object_ids: vec![0, 1],
                    heights: vec![terrain_height(0, seam_vertex.vertex_id, REQUESTED_HEIGHT)],
                })
                .unwrap()
        );
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(result.moved_vertices, 2);
        assert_eq!(result.object_ids, vec![0, 1]);
        assert_eq!(result.applied.len(), 1);
        assert_eq!(result.applied[0].world_y, REQUESTED_HEIGHT);
        assert_eq!(result.applied[0].vertices.len(), 2);
        assert_eq!(result.assets.len(), 2);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(2));
        assert!(document.has_unsaved_changes());
        let left_tag = result.assets[0].tag;
        let right_tag = result.assets[1].tag;
        assert_ne!(left_tag, TERRAIN_TAG);
        assert_ne!(right_tag, TERRAIN_TAG);
        assert_ne!(left_tag, right_tag);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(left_tag));
        assert_eq!(document.object(1).unwrap().source, MeshKey::Scn(right_tag));

        let edited_scene = source_unchanged!(document.scene_bytes().unwrap());
        let edited_geometry = source_unchanged!(document.gameplay_geometry_bytes().unwrap());
        assert_ne!(edited_scene, source_scene);
        assert_ne!(edited_geometry, source_geometry);
        let parsed = Scene::parse(std::str::from_utf8(&edited_scene).unwrap()).unwrap();
        assert_eq!(Scene::param_u32(&parsed.elements[0], 0, 1), Some(left_tag));
        assert_eq!(Scene::param_u32(&parsed.elements[1], 0, 1), Some(right_tag));

        // Both edited placements get their own imported library article; the
        // source world and library payloads stay byte-identical.
        assert_eq!(
            article_tags(&edited_geometry),
            [WORLD_TAG, TERRAIN_TAG, NATIVE_TAG, left_tag, right_tag]
        );
        let edited_articles = library_payloads(&edited_geometry);
        assert_eq!(edited_articles.len(), source_articles.len() + 2);
        assert_eq!(
            &edited_articles[..source_articles.len()],
            &source_articles[..]
        );
        assert_ne!(edited_articles[2], source_articles[1]);
        assert_ne!(edited_articles[3], source_articles[1]);
        assert_ne!(edited_articles[2], edited_articles[3]);
        let imported = crate::crp_export::imported_asset_tags(
            &Crp::parse(&edited_geometry).unwrap(),
            &edited_geometry,
        )
        .unwrap();
        assert!(imported.contains(&left_tag));
        assert!(imported.contains(&right_tag));

        // Only the seam position moved on each tile; the polygon count,
        // per-corner UVs and material bindings are untouched. The private
        // writer packs positions again, so polygon vertex indices may be
        // renumbered even though the drawn triangles are identical.
        fn assert_same_uv_layout(
            actual: &mesh_edit::DecodedMesh,
            expected: &mesh_edit::DecodedMesh,
        ) {
            assert_eq!(actual.polygons.len(), expected.polygons.len());
            for (actual, expected) in actual.polygons.iter().zip(&expected.polygons) {
                assert_eq!(actual.polygon_id, expected.polygon_id);
                assert_eq!(actual.uvs, expected.uvs);
                assert_eq!(actual.material, expected.material);
                assert_eq!(actual.primitive_index, expected.primitive_index);
            }
        }

        let edited_left = decoded_object(&document, &edited_geometry, 0);
        let edited_right = decoded_object(&document, &edited_geometry, 1);
        assert_same_uv_layout(&edited_left.meshes[0], &source_left.meshes[0]);
        assert_same_uv_layout(&edited_right.meshes[0], &source_right.meshes[0]);
        assert_eq!(
            position_delta(&source_left, &edited_left),
            (
                vec![glam::Vec3::new(4.0, 0.0, 2.0)],
                vec![glam::Vec3::new(4.0, REQUESTED_HEIGHT, 2.0)]
            )
        );
        assert_eq!(
            position_delta(&source_right, &edited_right),
            (
                vec![glam::Vec3::new(0.0, 0.0, 2.0)],
                vec![glam::Vec3::new(0.0, REQUESTED_HEIGHT, 2.0)]
            )
        );
        assert!(
            edited_left.meshes[0]
                .vertices
                .iter()
                .any(|vertex| terrain_matches(
                    vertex.position.to_array(),
                    [4.0, REQUESTED_HEIGHT, 2.0]
                ))
        );
        assert!(
            edited_right.meshes[0]
                .vertices
                .iter()
                .any(|vertex| terrain_matches(
                    vertex.position.to_array(),
                    [0.0, REQUESTED_HEIGHT, 2.0]
                ))
        );

        // Re-inspecting the encoded geometry proves the seam survives, both
        // copies reach the requested height and the encoded normals and bounds
        // were refreshed with the raised positions.
        assert_terrain_normals_and_bounds(&edited_geometry, left_tag);
        assert_terrain_normals_and_bounds(&edited_geometry, right_tag);
        let edited_tile = article_geometry(&edited_geometry, left_tag);
        assert_eq!(edited_tile.primitives.len(), source_tile.primitives.len());
        assert_ne!(
            edited_tile.primitives[0].sphere,
            source_tile.primitives[0].sphere
        );
        assert!(
            edited_tile.primitives[0].sphere[3] > source_tile.primitives[0].sphere[3],
            "the raised seam must refresh the bounding sphere"
        );
        let edited_inspection = source_unchanged!(document.inspect_terrain(&[0, 1]).unwrap());
        edited_inspection.require_unambiguous().unwrap();
        assert_eq!(edited_inspection.seams.len(), 2);
        for tile in &edited_inspection.tiles {
            assert!(tile.editable);
            assert!(tile.meshes[0].vertices.iter().any(|vertex| {
                vertex.boundary && terrain_matches(vertex.world, [4.0, REQUESTED_HEIGHT, 2.0])
            }));
        }
        assert_eq!(
            edited_inspection
                .seams
                .iter()
                .filter(|seam| seam
                    .world
                    .iter()
                    .any(|point| terrain_matches(*point, [4.0, REQUESTED_HEIGHT, 2.0])))
                .count(),
            2
        );

        // Terrain is visual-only: the world article, its materials, the EDG
        // stream and the route stay exactly as loaded.
        assert_eq!(
            non_visual_article_payloads(&edited_geometry),
            source_world_payloads
        );
        assert_eq!(
            terrain_material_payloads(&edited_geometry),
            source_materials
        );
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            source_edges
        );
        assert!(document.gameplay.route.is_none());

        // An independently writable camera change proves the save gate rejects
        // the whole save instead of writing that resource around the pending
        // terrain geometry.
        source_unchanged!(document.select(0));
        source_unchanged!(document.move_selected([25.0, 4.0, 5.0]).unwrap());
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty());
        assert_eq!(report.failed, ["Pending mesh edits require Stage track"]);
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));

        let staged = source_unchanged!(document.stage_track(staging.path()).unwrap());
        assert!(document.has_unsaved_changes(), "staging must stay pending");
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        let staged_contents = tree_contents(&staged);
        assert_eq!(staged_contents[&scene_path], edited_scene);
        assert_eq!(staged_contents[&geometry_path], edited_geometry);
        assert_eq!(staged_contents[&edg_path], source_edges);
        assert_eq!(staged_contents[&fsh_path], source_contents[&fsh_path]);
        assert_eq!(
            article_tags(&staged_contents[&geometry_path]),
            [WORLD_TAG, TERRAIN_TAG, NATIVE_TAG, left_tag, right_tag]
        );
        let staged_articles = library_payloads(&staged_contents[&geometry_path]);
        assert_eq!(
            &staged_articles[..source_articles.len()],
            &source_articles[..]
        );
        assert_eq!(
            non_visual_article_payloads(&staged_contents[&geometry_path]),
            source_world_payloads
        );
        assert_eq!(
            terrain_material_payloads(&staged_contents[&geometry_path]),
            source_materials
        );
        assert_terrain_normals_and_bounds(&staged_contents[&geometry_path], left_tag);
        assert_terrain_normals_and_bounds(&staged_contents[&geometry_path], right_tag);

        // Overlay the actual staged resources on a separate synthetic copy,
        // retaining the stock discovery files that Stage track does not emit.
        with_unchanged_sources(&[source.path()], || {
            for (path, bytes) in &source_contents {
                write_resource(isolated.path(), path, bytes);
            }
            for (path, bytes) in &staged_contents {
                write_resource(isolated.path(), path, bytes);
            }
        });
        let isolated_contents = tree_contents(isolated.path());
        for path in &untouched {
            assert_eq!(isolated_contents[path], source_contents[path], "{path:?}");
        }
        let reopened_track = source_unchanged!(
            Installation::discover(isolated.path())
                .expect("discover staged copy")
                .load("coastal")
                .expect("load staged copy")
        );
        let mut reopened = load_document(reopened_track);
        assert_eq!(reopened.revision(), 0);
        assert_eq!(reopened.history_lengths(), (0, 0));
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.selected_object_id, None);
        let placements: Vec<_> = reopened
            .scene_objects()
            .map(|object| (object.name.clone(), object.source))
            .collect();
        assert_eq!(placements.len(), 2);
        assert!(placements[0].0.starts_with("Terrain tile 0"));
        assert_eq!(placements[0].1, MeshKey::Scn(left_tag));
        assert!(placements[1].0.starts_with("Terrain tile 1"));
        assert_eq!(placements[1].1, MeshKey::Scn(right_tag));
        let loaded_scene = reopened.scene_bytes().unwrap();
        let loaded_geometry = reopened.gameplay_geometry_bytes().unwrap();
        assert_eq!(loaded_scene, edited_scene);
        assert_eq!(loaded_geometry, edited_geometry);
        assert_eq!(
            reopened.edges.as_ref().unwrap().serialize().unwrap(),
            source_edges
        );
        assert!(reopened.gameplay.route.is_none());
        assert_eq!(
            article_tags(&loaded_geometry),
            [WORLD_TAG, TERRAIN_TAG, NATIVE_TAG, left_tag, right_tag]
        );
        assert_eq!(
            non_visual_article_payloads(&loaded_geometry),
            source_world_payloads
        );
        assert_eq!(
            terrain_material_payloads(&loaded_geometry),
            source_materials
        );
        let loaded_articles = library_payloads(&loaded_geometry);
        assert_eq!(
            &loaded_articles[..source_articles.len()],
            &source_articles[..]
        );
        assert_terrain_normals_and_bounds(&loaded_geometry, left_tag);
        assert_terrain_normals_and_bounds(&loaded_geometry, right_tag);

        // The reopened document resolves both private assets and re-decodes
        // the requested world heights and the still-sealed seam.
        let reopened_inspection = source_unchanged!(reopened.inspect_terrain(&[0, 1]).unwrap());
        assert!(reopened_inspection.require_unambiguous().is_ok());
        assert_eq!(reopened_inspection.seams.len(), 2);
        for tile in &reopened_inspection.tiles {
            assert!(tile.editable);
            assert!(tile.meshes[0].vertices.iter().any(|vertex| {
                vertex.boundary && terrain_matches(vertex.world, [4.0, REQUESTED_HEIGHT, 2.0])
            }));
        }
        assert_eq!(
            reopened_inspection
                .seams
                .iter()
                .filter(|seam| seam
                    .world
                    .iter()
                    .any(|point| terrain_matches(*point, [4.0, REQUESTED_HEIGHT, 2.0])))
                .count(),
            2
        );
        let reopened_left = decoded_object(&reopened, &loaded_geometry, 0);
        let reopened_right = decoded_object(&reopened, &loaded_geometry, 1);
        assert!(reopened_left.meshes[0].vertices.iter().any(|vertex| {
            terrain_matches(vertex.position.to_array(), [4.0, REQUESTED_HEIGHT, 2.0])
        }));
        assert!(reopened_right.meshes[0].vertices.iter().any(|vertex| {
            terrain_matches(vertex.position.to_array(), [0.0, REQUESTED_HEIGHT, 2.0])
        }));

        // Undo the camera and terrain edits on the original document: the exact
        // source scene, geometry and EDG return and a fresh stage reproduces
        // the source resources byte for byte.
        source_unchanged!(document.undo());
        assert!(document.has_unsaved_changes());
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(left_tag));
        source_unchanged!(document.undo());
        assert_eq!(document.revision(), 4);
        assert_eq!(document.history_lengths(), (0, 2));
        assert!(!document.has_unsaved_changes());
        assert!(document.mesh_assets.is_empty());
        for object_id in [0, 1] {
            assert_eq!(
                document.object(object_id).unwrap().source,
                MeshKey::Scn(TERRAIN_TAG)
            );
        }
        assert_eq!(document.scene_bytes().unwrap(), source_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), source_geometry);
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            source_edges
        );
        assert_eq!(document.camera_positions().next(), Some([1.0, 2.0, 3.0]));
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty() && report.failed.is_empty());
        let restored = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let restored_contents = tree_contents(&restored);
        assert_eq!(restored_contents[&scene_path], source_contents[&scene_path]);
        assert_eq!(
            restored_contents[&geometry_path],
            source_contents[&geometry_path]
        );
        assert_eq!(restored_contents[&fsh_path], source_contents[&fsh_path]);
        assert_eq!(restored_contents[&edg_path], source_contents[&edg_path]);

        // Redo both edits: staging reproduces the first staged snapshot while
        // the source tree still matches its initial hashes and bytes.
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        assert_eq!(document.revision(), 6);
        assert_eq!(document.history_lengths(), (2, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        let redone = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let redone_contents = tree_contents(&redone);
        for path in [&scene_path, &geometry_path, &fsh_path, &edg_path] {
            assert_eq!(redone_contents[path], staged_contents[path], "{path:?}");
        }

        // A reopened document supports another seam height and undo/redo with
        // byte identity, without writing either installation.
        let raised_vertex = reopened_inspection.tile(0).unwrap().meshes[0]
            .vertices
            .iter()
            .find(|vertex| terrain_matches(vertex.world, [4.0, REQUESTED_HEIGHT, 2.0]))
            .copied()
            .expect("the reopened seam vertex");
        let second = with_unchanged_sources(&[source.path(), isolated.path()], || {
            reopened
                .edit_terrain(&terrain_edit::TerrainHeightRequest {
                    object_ids: vec![0, 1],
                    heights: vec![terrain_height(0, raised_vertex.vertex_id, 2.0)],
                })
                .unwrap()
        });
        assert!(second.changed);
        assert_eq!(second.revision, 1);
        assert_eq!(second.moved_vertices, 2);
        assert_eq!(second.object_ids, vec![0, 1]);
        assert_eq!(second.assets.len(), 2);
        assert_ne!(second.assets[0].tag, left_tag);
        assert_ne!(second.assets[1].tag, right_tag);
        assert_eq!(reopened.history_lengths(), (1, 0));
        assert!(reopened.has_unsaved_changes());
        let second_scene = reopened.scene_bytes().unwrap();
        let second_geometry = reopened.gameplay_geometry_bytes().unwrap();
        assert_ne!(second_scene, loaded_scene);
        assert_ne!(second_geometry, loaded_geometry);
        for asset in &second.assets {
            assert_terrain_normals_and_bounds(&second_geometry, asset.tag);
        }
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert_eq!(reopened.revision(), 2);
        assert_eq!(reopened.history_lengths(), (0, 1));
        assert!(!reopened.has_unsaved_changes());
        assert!(reopened.mesh_assets.is_empty());
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(left_tag));
        assert_eq!(reopened.object(1).unwrap().source, MeshKey::Scn(right_tag));
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.redo());
        assert_eq!(reopened.revision(), 3);
        assert_eq!(reopened.history_lengths(), (1, 0));
        assert_eq!(reopened.scene_bytes().unwrap(), second_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), second_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        assert_eq!(tree_contents(isolated.path()), isolated_contents);
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
        assert_eq!(tree_contents(source.path()), source_contents);
    }

    #[test]
    fn surface_assignment_rebinds_only_the_target_and_undo_restores_exact_bytes() {
        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let scene_before = document.scene_bytes().unwrap();
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let fsh_before = document.texture_bytes(false).unwrap();
        let articles_before = library_payloads(&geometry_before);
        let materials_before = material_payloads(&geometry_before);
        let flags_before = material_flags(&geometry_before);
        let target_before = document.inspect_mesh(0).unwrap();
        let sibling_before = document.inspect_mesh(1).unwrap();
        let target_textures_before = texture_names(&document, 0);
        let sibling_textures_before = texture_names(&document, 1);
        let preview_before = document.texture_preview("othr").unwrap().rgba.to_vec();
        assert_eq!(target_textures_before, ["base", "othr"]);
        assert_eq!(sibling_textures_before, target_textures_before);
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.revision(), 0);

        let assignment = document
            .assign_texture(0, SurfaceTarget::Placement, "othr")
            .unwrap();
        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 2);
        assert_eq!(assignment.texture.name, "othr");
        assert_eq!(assignment.material_copies.len(), 1);
        let tag = assignment.asset.as_ref().unwrap().tag;
        assert_ne!(tag, SURFACE_TAG);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.has_unsaved_changes());

        let scene_after = document.scene_bytes().unwrap();
        let geometry_after = document.gameplay_geometry_bytes().unwrap();
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert!(document.replacements().is_empty());
        assert_eq!(
            document.texture_preview("othr").unwrap().rgba,
            preview_before
        );

        // The shared source article and its material row stay byte-identical;
        // only the target's private article and one copied material row grow
        // the effective geometry.
        let articles_after = library_payloads(&geometry_after);
        assert_eq!(articles_after.len(), articles_before.len() + 1);
        assert_eq!(
            &articles_after[..articles_before.len()],
            &articles_before[..]
        );
        let materials_after = material_payloads(&geometry_after);
        assert_eq!(materials_after.len(), materials_before.len() + 1);
        assert_eq!(
            &materials_after[..materials_before.len()],
            &materials_before[..]
        );
        let copied = &materials_after[materials_before.len()];
        assert_eq!(&copied[..40], &materials_before[0][..40]);
        assert_eq!(&copied[40..44], b"othr");
        assert_eq!(&copied[44..], &materials_before[0][44..]);
        let flags_after = material_flags(&geometry_after);
        assert_eq!(
            &flags_after[..flags_before.len()],
            &flags_before[..],
            "source material flags must not change"
        );
        assert_eq!(flags_after[flags_before.len()], flags_before[0]);

        // A sibling placement keeps its source tag, article bytes and texture
        // discovery. The target reads its new binding from the private asset.
        let sibling_after = document.inspect_mesh(1).unwrap();
        assert_same_surface(&sibling_after, &sibling_before);
        assert_eq!(texture_names(&document, 1), sibling_textures_before);
        let target_after = document.inspect_mesh(0).unwrap();
        assert_eq!(target_after.asset_tag, tag);
        assert!(
            target_after.meshes[0]
                .materials
                .values()
                .all(|name| name.as_deref() == Some("othr"))
        );
        assert_eq!(
            target_after.meshes[0]
                .polygons
                .iter()
                .map(|polygon| polygon.uvs)
                .collect::<Vec<_>>(),
            target_before.meshes[0]
                .polygons
                .iter()
                .map(|polygon| polygon.uvs)
                .collect::<Vec<_>>(),
            "a texture assignment must preserve every corner UV"
        );
        assert_eq!(texture_names(&document, 0), ["othr"]);
        assert!(!document.gameplay.changed());
        assert!(!document.has_edge_changes());

        // A surface edit changes a resource pair and must be published through
        // Stage, so in-place Save rejects without touching the document.
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert!(
            report
                .failed
                .iter()
                .any(|message| message.contains("Stage track")),
            "{:?}",
            report.failed
        );
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_after);

        document.undo();
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (0, 1));
        assert!(!document.has_unsaved_changes());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(document.scene_bytes().unwrap(), scene_before);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_before);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_same_surface(&document.inspect_mesh(0).unwrap(), &target_before);
        assert_eq!(texture_names(&document, 0), target_textures_before);
        assert!(document.mesh_assets.is_empty());

        document.redo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.scene_bytes().unwrap(), scene_after);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_after);
        assert_eq!(texture_names(&document, 0), ["othr"]);
        assert_same_surface(&sibling_after, &document.inspect_mesh(1).unwrap());
    }

    #[test]
    fn polygon_assignment_changes_one_face_and_reuses_existing_material_records() {
        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let materials_before = material_payloads(&geometry_before);
        let sibling_before = document.inspect_mesh(1).unwrap();

        let assignment = document
            .assign_texture(
                0,
                SurfaceTarget::Polygon {
                    mesh_id: 0,
                    polygon_id: 0,
                },
                "othr",
            )
            .unwrap();
        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 1);
        let first_tag = assignment.asset.as_ref().unwrap().tag;
        let mesh = &document.inspect_mesh(0).unwrap().meshes[0];
        assert_eq!(mesh.polygons.len(), 2);
        assert_eq!(
            mesh.materials
                .get(&mesh.polygons[0].material)
                .and_then(Option::as_deref),
            Some("othr")
        );
        assert_eq!(
            mesh.materials
                .get(&mesh.polygons[1].material)
                .and_then(Option::as_deref),
            Some("base")
        );
        assert_eq!(texture_names(&document, 0), ["base", "othr"]);
        assert_same_surface(&document.inspect_mesh(1).unwrap(), &sibling_before);

        // A second placement requesting the same texture reuses the record
        // appended by the first assignment instead of duplicating it.
        let second = document
            .assign_texture(1, SurfaceTarget::Placement, "othr")
            .unwrap();
        let second_tag = second.asset.as_ref().unwrap().tag;
        assert_ne!(second_tag, first_tag);
        let geometry_after = document.gameplay_geometry_bytes().unwrap();
        assert_eq!(
            material_payloads(&geometry_after).len(),
            materials_before.len() + 1
        );
        assert_eq!(
            &material_payloads(&geometry_after)[..materials_before.len()],
            &materials_before[..]
        );
        assert_eq!(texture_names(&document, 1), ["othr"]);
        assert_eq!(document.history_lengths(), (2, 0));
    }

    #[test]
    fn uv_edit_preserves_materials_pixels_and_gameplay_flags() {
        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let scene_before = document.scene_bytes().unwrap();
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let fsh_before = document.texture_bytes(false).unwrap();
        let materials_before = material_payloads(&geometry_before);
        let flags_before = material_flags(&geometry_before);
        let target_before = document.inspect_mesh(0).unwrap();
        let sibling_before = document.inspect_mesh(1).unwrap();
        let textures_before = texture_names(&document, 0);

        let edit = UvEdit {
            polygon_id: 1,
            corner: 1,
            uv: [1.5, 0.25],
        };
        let result = document.edit_uv(0, 0, &[edit]).unwrap();
        assert!(result.changed);
        assert_eq!(result.changed_corners, 1);
        let tag = result.asset.as_ref().unwrap().tag;
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.has_unsaved_changes());

        let geometry_after = document.gameplay_geometry_bytes().unwrap();
        let target_after = document.inspect_mesh(0).unwrap();
        assert_eq!(
            target_after.meshes[0].polygons[1].uvs.unwrap()[1],
            [1.5, 0.25]
        );
        assert_eq!(
            target_after.meshes[0].polygons[1].uvs.unwrap()[0],
            target_before.meshes[0].polygons[1].uvs.unwrap()[0]
        );
        assert_eq!(
            target_after.meshes[0].polygons[1].uvs.unwrap()[2],
            target_before.meshes[0].polygons[1].uvs.unwrap()[2]
        );
        assert_eq!(
            target_after.meshes[0].polygons[0].uvs,
            target_before.meshes[0].polygons[0].uvs
        );
        assert_same_surface(&document.inspect_mesh(1).unwrap(), &sibling_before);
        assert_eq!(material_payloads(&geometry_after), materials_before);
        assert_eq!(material_flags(&geometry_after), flags_before);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_eq!(texture_names(&document, 0), ["base"]);
        assert!(!document.gameplay.changed());
        assert!(!document.has_edge_changes());

        document.undo();
        assert_eq!(document.scene_bytes().unwrap(), scene_before);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_before);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_same_surface(&document.inspect_mesh(0).unwrap(), &target_before);
        assert_eq!(texture_names(&document, 0), textures_before);
        assert!(!document.has_unsaved_changes());

        document.redo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_after);
        assert_same_surface(&document.inspect_mesh(0).unwrap(), &target_after);
    }

    #[test]
    fn no_op_and_rejected_surface_edits_leave_state_and_history_untouched() {
        use crate::textures::test_support::encode_png;

        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let scene_before = document.scene_bytes().unwrap();
        let fsh_before = document.texture_bytes(false).unwrap();
        let current = document.inspect_mesh(0).unwrap().meshes[0].polygons[0]
            .uvs
            .unwrap()[0];

        let no_op = document
            .assign_texture(0, SurfaceTarget::Placement, "base")
            .unwrap();
        assert!(!no_op.changed);
        assert_eq!(no_op.changed_faces, 0);
        assert!(no_op.asset.is_none());
        let no_op_uv = document
            .edit_uv(
                0,
                0,
                &[UvEdit {
                    polygon_id: 0,
                    corner: 0,
                    uv: current,
                }],
            )
            .unwrap();
        assert!(!no_op_uv.changed);
        assert!(no_op_uv.asset.is_none());
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_before);
        assert_eq!(document.scene_bytes().unwrap(), scene_before);
        assert!(document.mesh_assets.is_empty());

        let unknown = surface_error(
            document
                .assign_texture(0, SurfaceTarget::Placement, "zzzz")
                .unwrap_err(),
        );
        assert_eq!(unknown.code, "unknown_texture");
        let stale = surface_error(
            document
                .assign_texture(
                    0,
                    SurfaceTarget::Polygon {
                        mesh_id: 7,
                        polygon_id: 0,
                    },
                    "othr",
                )
                .unwrap_err(),
        );
        assert_eq!(stale.code, "invalid_reference");
        assert_eq!(stale.mesh_id, Some(7));
        assert_eq!(document.revision(), 0);
        assert_eq!(document.history_lengths(), (0, 0));
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_before);

        // Pending pixel replacements raise the alpha capability of a texture;
        // an opaque material then rejects the assignment without side effects.
        document
            .replace_texture("othr", &encode_png(2, 2, [255, 0, 0, 64]))
            .unwrap();
        let revision = document.revision();
        let history = document.history_lengths();
        let scene = document.scene_bytes().unwrap();
        let geometry = document.gameplay_geometry_bytes().unwrap();
        let fsh = document.texture_bytes(false).unwrap();
        let alpha = surface_error(
            document
                .assign_texture(0, SurfaceTarget::Placement, "othr")
                .unwrap_err(),
        );
        assert_eq!(alpha.code, "incompatible_texture");
        assert_eq!(alpha.reason, Some("alpha"));
        assert_eq!(alpha.texture.as_deref(), Some("othr"));
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), history);
        assert_eq!(document.scene_bytes().unwrap(), scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh);
        assert!(document.mesh_assets.is_empty());
        document.undo();
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
    }

    #[test]
    fn surface_edit_reuses_a_mesh_private_tag_and_undo_restores_the_mesh_version() {
        use crate::mesh_edit::{MeshOperation, MeshVertexMove};

        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let mesh_edit = document
            .edit_mesh(
                0,
                0,
                &[MeshOperation::MoveVertex(MeshVertexMove {
                    vertex_id: 1,
                    position: [3.0, 0.0, 0.0],
                })],
            )
            .unwrap();
        let tag = mesh_edit.asset.as_ref().unwrap().tag;
        let mesh_scene = document.scene_bytes().unwrap();
        let mesh_geometry = document.gameplay_geometry_bytes().unwrap();

        let assignment = document
            .assign_texture(
                0,
                SurfaceTarget::Polygon {
                    mesh_id: 0,
                    polygon_id: 0,
                },
                "othr",
            )
            .unwrap();
        assert_eq!(assignment.asset.as_ref().unwrap().tag, tag);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.history_lengths(), (2, 0));
        let surface_geometry = document.gameplay_geometry_bytes().unwrap();
        assert_ne!(surface_geometry, mesh_geometry);
        assert_eq!(
            document.mesh_assets[&tag].material_records().len(),
            2,
            "the surface version keeps the reused source record and its copy"
        );

        document.undo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(document.scene_bytes().unwrap(), mesh_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), mesh_geometry);
        assert_eq!(
            document.inspect_mesh(0).unwrap().meshes[0].vertices[1].position,
            Vec3::new(3.0, 0.0, 0.0)
        );

        document.undo();
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), geometry_before);
        assert!(document.mesh_assets.is_empty());
    }

    #[test]
    fn surface_edits_compose_with_the_existing_stage_gates() {
        let source = tempfile::tempdir().unwrap();
        let mut document = surface_fixture(source.path());
        let files_before = tree_contents(source.path());

        let first = document
            .assign_texture(0, SurfaceTarget::Placement, "othr")
            .unwrap();
        let tag = first.asset.as_ref().unwrap().tag;
        let scaled = document.scale_object(0, [2.0, 2.0, 2.0]).unwrap();
        assert!(scaled.changed);
        assert!(document.has_pending_staged_object_edits());
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert!(
            report
                .failed
                .iter()
                .any(|message| message.contains("Stage track")),
            "{:?}",
            report.failed
        );

        // Undoing the object gate still leaves the surface change pending.
        document.undo();
        assert!(!document.has_pending_staged_object_edits());
        assert!(document.has_unsaved_changes());
        assert!(
            document
                .save_changes()
                .failed
                .iter()
                .any(|message| message.contains("Stage track"))
        );

        // Once the surface version is undone, the document is clean and Save
        // has nothing to publish.
        document.undo();
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert!(!document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.saved.is_empty() && report.failed.is_empty());
        document.redo();
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert!(document.has_unsaved_changes());
        assert_eq!(tree_contents(source.path()), files_before);
    }

    #[test]
    fn surface_edit_stages_and_reopens_only_the_retargeted_textured_placement() {
        use crate::import::{Installation, SurfaceMaterial, Track};

        fn load_document(track: Track) -> Document {
            let mut document =
                Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
            document.load_objects(track.objects, track.object_scene, track.track_geometry);
            document.load_assets(track.assets);
            document.load_textures(track.texture_catalog);
            document.edges = track.edges;
            document
        }

        /// The textured library article behind one world ground article, so the
        /// synthetic track survives `Installation::load`.
        fn surface_track_geometry() -> Vec<u8> {
            use crate::crp_export::{NewPart, copy_parts, write_circuit};
            use nfs_formats::crp::{Primitive, prim_type, tags};

            let surface_bytes = surface_geometry(b"base");
            let surface_crp = Crp::parse(&surface_bytes).unwrap();
            let surface_articles = surface_crp.articles(&surface_bytes).unwrap();
            let ground = Primitive {
                lod: 0,
                prim_type: prim_type::LIST,
                flags: 0,
                material: 0,
                key_hi: 0,
                sphere: [0.0; 4],
                positions: vec![
                    [-10.0, 0.0, -10.0],
                    [10.0, 0.0, -10.0],
                    [10.0, 0.0, 10.0],
                    [-10.0, 0.0, 10.0],
                ],
                normals: Vec::new(),
                uvs: Vec::new(),
                colors: Vec::new(),
                vertex_indices: vec![0, 1, 2, 0, 2, 3],
                uv_indices: vec![0, 1, 2, 0, 2, 3],
                vt_first: 0,
            };
            let mut base = vec![0; 112];
            base[68..72].copy_from_slice(b"WRLD");
            let mut world = vec![
                NewPart::level(tags::BASE, base),
                NewPart::level(tags::NAME, b"Ground\0".to_vec()),
            ];
            world.extend(primitive_parts(&[ground]).unwrap());
            let mut articles = vec![world];
            for article in &surface_articles {
                articles.push(copy_parts(&surface_crp, &surface_bytes, &article.parts).unwrap());
            }
            write_circuit(articles, copied_levels(&surface_crp, &surface_bytes)).unwrap()
        }

        const WORLD_TAG: u32 = u32::from_le_bytes(*b"WRLD");

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let restaging = tempfile::tempdir().unwrap();
        let isolated = tempfile::tempdir().unwrap();
        let scene_path = PathBuf::from("GameData/Track/Coastal_FStart.scn");
        let geometry_path = PathBuf::from("GameData/Track/Coastal.crp");
        let fsh_path = PathBuf::from("GameData/Track/Coastal.FSH");
        let untouched = [
            fsh_path.clone(),
            PathBuf::from("GameData/Track/Coastal.env"),
            PathBuf::from("GameData/Track/Coastal.map"),
            PathBuf::from("GameData/Track/Coastal_Cameras.scn"),
        ];
        let corner = [[0.0, 1.0], [1.5, 0.25], [1.0, 1.0]];

        let fixture = surface_fixture(source.path());
        let source_scene = fixture.object_scene.clone().unwrap();
        let source_geometry = surface_track_geometry();
        write_track_resources(
            &fixture,
            &source_geometry,
            std::str::from_utf8(&source_scene).unwrap(),
        );
        drop(fixture);
        let source_hashes = tree_fingerprint(source.path());
        let source_contents = tree_contents(source.path());
        assert_eq!(source_contents[&scene_path], source_scene);
        assert_eq!(source_contents[&geometry_path], source_geometry);

        macro_rules! source_unchanged {
            ($operation:expr) => {{
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "before {}",
                    stringify!($operation)
                );
                let result = $operation;
                assert_eq!(
                    tree_fingerprint(source.path()),
                    source_hashes,
                    "after {}",
                    stringify!($operation)
                );
                assert_eq!(
                    tree_contents(source.path()),
                    source_contents,
                    "after {}",
                    stringify!($operation)
                );
                result
            }};
        }

        // Open the written source installation rather than reusing the
        // fixture's in-memory state, so every later byte comparison starts
        // from the files that must stay untouched.
        let installation =
            source_unchanged!(Installation::discover(source.path()).expect("discover source"));
        let track = source_unchanged!(installation.load("coastal").expect("load source"));
        assert_eq!(track.materials.len(), 1, "one source material row");
        let mut document = load_document(track);
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.scene_objects().count(), 2);
        let target_before = document.inspect_mesh(0).unwrap();
        let sibling_before = document.inspect_mesh(1).unwrap();
        let fsh_before = document.texture_bytes(false).unwrap();
        assert_eq!(fsh_before, source_contents[&fsh_path]);
        let preview_before = document.texture_preview("othr").unwrap().rgba.to_vec();
        let scene_before = document.scene_bytes().unwrap();
        let geometry_before = document.gameplay_geometry_bytes().unwrap();
        let articles_before = library_payloads(&geometry_before);
        let materials_before = material_payloads(&geometry_before);
        let flags_before = material_flags(&geometry_before);
        assert_eq!(articles_before.len(), 3);
        assert_eq!(
            article_tags(&geometry_before),
            [WORLD_TAG, SURFACE_TAG, NATIVE_TAG]
        );
        assert_eq!(materials_before.len(), 1);
        let target_textures_before = texture_names(&document, 0);
        let sibling_textures_before = texture_names(&document, 1);
        assert_eq!(target_textures_before, sibling_textures_before);

        // A whole-placement assignment copies the source material record with
        // only the texture reference changed and retargets one SCN record.
        let assignment = source_unchanged!(
            document
                .assign_texture(0, SurfaceTarget::Placement, "othr")
                .unwrap()
        );
        assert!(assignment.changed);
        assert_eq!(assignment.changed_faces, 2);
        assert_eq!(assignment.material_copies.len(), 1);
        let tag = assignment.asset.as_ref().unwrap().tag;
        assert_ne!(tag, SURFACE_TAG);
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(texture_names(&document, 0), ["othr"]);
        assert_eq!(texture_names(&document, 1), sibling_textures_before);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_eq!(
            document.texture_preview("othr").unwrap().rgba,
            preview_before
        );
        assert!(document.replacements().is_empty());
        assert_same_surface(&document.inspect_mesh(1).unwrap(), &sibling_before);
        let assignment_geometry = document.gameplay_geometry_bytes().unwrap();
        let assignment_articles = library_payloads(&assignment_geometry);
        assert_eq!(assignment_articles.len(), articles_before.len() + 1);
        assert_eq!(
            &assignment_articles[..articles_before.len()],
            &articles_before[..]
        );
        let assignment_materials = material_payloads(&assignment_geometry);
        assert_eq!(assignment_materials.len(), materials_before.len() + 1);
        assert_eq!(
            &assignment_materials[..materials_before.len()],
            &materials_before[..]
        );
        assert_eq!(
            &assignment_materials[materials_before.len()][40..44],
            b"othr"
        );

        // One isolated corner change separates a shared UV index. The private
        // tag is reused as a new immutable version and no material row moves.
        let uv = source_unchanged!(
            document
                .edit_uv(
                    0,
                    0,
                    &[UvEdit {
                        polygon_id: 1,
                        corner: 1,
                        uv: [1.5, 0.25],
                    }],
                )
                .unwrap()
        );
        assert!(uv.changed);
        assert_eq!(uv.changed_corners, 1);
        assert_eq!(uv.asset.as_ref().unwrap().tag, tag);
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (2, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        let mesh = &document.inspect_mesh(0).unwrap().meshes[0];
        assert_eq!(mesh.polygons[1].uvs.unwrap(), corner);
        assert_eq!(
            mesh.polygons[0].uvs,
            target_before.meshes[0].polygons[0].uvs
        );
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_same_surface(&document.inspect_mesh(1).unwrap(), &sibling_before);

        let edited_scene = source_unchanged!(document.scene_bytes().unwrap());
        let edited_geometry = source_unchanged!(document.gameplay_geometry_bytes().unwrap());
        let edited_text = std::str::from_utf8(&edited_scene).unwrap();
        let parsed = Scene::parse(edited_text).unwrap();
        assert_eq!(Scene::param_u32(&parsed.elements[0], 0, 1), Some(tag));
        assert_eq!(
            Scene::param_u32(&parsed.elements[1], 0, 1),
            Some(SURFACE_TAG)
        );
        let source_text = std::str::from_utf8(&source_scene).unwrap();
        let sibling_record =
            &source_text[source_text.match_indices("GEOM_ELEMENT").nth(1).unwrap().0..];
        assert!(
            edited_text.contains(sibling_record),
            "the sibling SCN record must keep its exact source bytes"
        );
        assert_eq!(
            article_tags(&edited_geometry),
            [WORLD_TAG, SURFACE_TAG, NATIVE_TAG, tag]
        );
        let edited_articles = library_payloads(&edited_geometry);
        assert_eq!(edited_articles.len(), articles_before.len() + 1);
        assert_eq!(
            &edited_articles[..articles_before.len()],
            &articles_before[..]
        );
        assert_ne!(edited_articles[articles_before.len()], articles_before[1]);
        let edited_materials = material_payloads(&edited_geometry);
        assert_eq!(edited_materials.len(), materials_before.len() + 1);
        assert_eq!(
            &edited_materials[..materials_before.len()],
            &materials_before[..]
        );
        let copied = &edited_materials[materials_before.len()];
        assert_eq!(&copied[..40], &materials_before[0][..40]);
        assert_eq!(&copied[40..44], b"othr");
        assert_eq!(&copied[44..], &materials_before[0][44..]);
        let flags_after = material_flags(&edited_geometry);
        assert_eq!(flags_after.len(), 2);
        assert_eq!(flags_after[0], flags_before[0]);
        assert_eq!(
            flags_after[1], flags_before[0],
            "the copied material keeps every source render flag"
        );
        let edited_target = decoded_object(&document, &edited_geometry, 0);
        assert_eq!(edited_target.meshes[0].polygons[1].uvs.unwrap(), corner);
        assert!(
            edited_target.meshes[0]
                .materials
                .values()
                .all(|name| name.as_deref() == Some("othr"))
        );
        let edited_sibling = decoded_object(&document, &edited_geometry, 1);
        assert_same_surface(&edited_sibling, &sibling_before);

        // A pending camera change plus the pending surface edit makes the
        // composed save gate reject the whole save instead of writing that
        // camera around the pending scene and geometry.
        source_unchanged!(document.select(0));
        source_unchanged!(document.move_selected([25.0, 4.0, 5.0]).unwrap());
        assert_eq!(document.revision(), 3);
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty());
        assert_eq!(report.failed, ["Pending mesh edits require Stage track"]);
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (3, 0));
        assert!(document.has_unsaved_changes());
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);

        let staged = source_unchanged!(document.stage_track(staging.path()).unwrap());
        assert!(document.has_unsaved_changes(), "staging must stay pending");
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (3, 0));
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        let staged_contents = tree_contents(&staged);
        assert_eq!(staged_contents[&scene_path], edited_scene);
        assert_eq!(staged_contents[&geometry_path], edited_geometry);
        assert_eq!(staged_contents[&fsh_path], source_contents[&fsh_path]);
        let staged_scene =
            Scene::parse(std::str::from_utf8(&staged_contents[&scene_path]).unwrap()).unwrap();
        assert_eq!(Scene::param_u32(&staged_scene.elements[0], 0, 1), Some(tag));
        assert_eq!(
            Scene::param_u32(&staged_scene.elements[1], 0, 1),
            Some(SURFACE_TAG)
        );
        assert!(
            std::str::from_utf8(&staged_contents[&scene_path])
                .unwrap()
                .contains(sibling_record)
        );
        assert_eq!(
            article_tags(&staged_contents[&geometry_path]),
            [WORLD_TAG, SURFACE_TAG, NATIVE_TAG, tag]
        );
        let staged_materials = material_payloads(&staged_contents[&geometry_path]);
        assert_eq!(staged_materials.len(), materials_before.len() + 1);
        assert_eq!(
            &staged_materials[..materials_before.len()],
            &materials_before[..]
        );
        assert_eq!(&staged_materials[materials_before.len()][40..44], b"othr");
        let staged_target = decoded_object(&document, &staged_contents[&geometry_path], 0);
        assert_eq!(staged_target.meshes[0].polygons[1].uvs.unwrap(), corner);
        assert!(
            staged_target.meshes[0]
                .materials
                .values()
                .all(|name| name.as_deref() == Some("othr"))
        );
        let staged_sibling = decoded_object(&document, &staged_contents[&geometry_path], 1);
        assert_same_surface(&staged_sibling, &sibling_before);

        // The source UV stream had one index shared by polygon 1 corner 2 and
        // corner 3. The staged private article keeps every other index and
        // appends exactly one entry for the changed corner.
        let source_crp = Crp::parse(&geometry_before).unwrap();
        let source_articles = source_crp.articles(&geometry_before).unwrap();
        let source_geometry_decoded = source_crp
            .article_geometry(&geometry_before, &source_articles[1])
            .unwrap();
        assert_eq!(source_geometry_decoded.primitives[0].uvs.len(), 4);
        assert_eq!(
            source_geometry_decoded.primitives[0].uv_indices,
            [0, 1, 2, 2, 3, 3]
        );
        let staged_crp = Crp::parse(&staged_contents[&geometry_path]).unwrap();
        let staged_articles = staged_crp
            .articles(&staged_contents[&geometry_path])
            .unwrap();
        let private_geometry = staged_crp
            .article_geometry(
                &staged_contents[&geometry_path],
                staged_articles.last().unwrap(),
            )
            .unwrap();
        assert_eq!(private_geometry.primitives.len(), 1);
        let private_primitive = &private_geometry.primitives[0];
        assert_eq!(private_primitive.uvs.len(), 5);
        let changed_index = private_primitive.uv_indices[4];
        let shared_index = private_primitive.uv_indices[5];
        assert_eq!(
            private_primitive.uvs[usize::from(changed_index)],
            [1.5, 0.25]
        );
        assert_eq!(private_primitive.uvs[usize::from(shared_index)], [1.0, 1.0]);
        assert_ne!(
            changed_index, shared_index,
            "the edited corner must not reuse its shared index"
        );

        // Overlay the actual staged resources on a separate synthetic copy,
        // retaining the stock discovery files that Stage track does not emit.
        with_unchanged_sources(&[source.path()], || {
            for (path, bytes) in &source_contents {
                write_resource(isolated.path(), path, bytes);
            }
            for (path, bytes) in &staged_contents {
                write_resource(isolated.path(), path, bytes);
            }
        });
        let isolated_hashes = tree_fingerprint(isolated.path());
        let isolated_contents = tree_contents(isolated.path());
        for path in &untouched {
            assert_eq!(isolated_hashes[path], source_hashes[path], "{path:?}");
            assert_eq!(isolated_contents[path], source_contents[path], "{path:?}");
        }
        let reopened_track = source_unchanged!(
            Installation::discover(isolated.path())
                .expect("discover staged copy")
                .load("coastal")
                .expect("load staged copy")
        );
        let mut library_tags: Vec<u32> = reopened_track
            .geometry
            .library
            .iter()
            .map(|asset| asset.tag)
            .collect();
        library_tags.sort_unstable();
        let mut expected_tags = vec![SURFACE_TAG, NATIVE_TAG, tag];
        expected_tags.sort_unstable();
        assert_eq!(library_tags, expected_tags);
        assert_eq!(reopened_track.materials.len(), 2);
        let textured: Vec<_> = reopened_track
            .materials
            .iter()
            .map(|material| match material {
                SurfaceMaterial::Textured(texture) => *texture,
                _ => panic!("expected two textured materials"),
            })
            .collect();
        assert_eq!(
            textured
                .iter()
                .map(|texture| reopened_track.textures[texture.image].name.as_str())
                .collect::<Vec<_>>(),
            ["base", "othr"]
        );
        assert_eq!(textured[0].address, textured[1].address);
        assert_eq!(textured[0].alpha_mode, textured[1].alpha_mode);
        assert_ne!(textured[0].image, textured[1].image);

        let mut reopened = load_document(reopened_track);
        assert_eq!(reopened.revision(), 0);
        assert_eq!(reopened.history_lengths(), (0, 0));
        assert!(!reopened.has_unsaved_changes());
        let placements: Vec<_> = reopened
            .scene_objects()
            .map(|object| (object.name.clone(), object.source))
            .collect();
        assert_eq!(placements.len(), 2);
        assert!(placements[0].0.starts_with("Left"), "{}", placements[0].0);
        assert_eq!(placements[0].1, MeshKey::Scn(tag));
        assert!(placements[1].0.starts_with("Right"), "{}", placements[1].0);
        assert_eq!(placements[1].1, MeshKey::Scn(SURFACE_TAG));
        let reopened_target = reopened.inspect_mesh(0).unwrap();
        assert_eq!(reopened_target.asset_tag, tag);
        assert_eq!(reopened_target.meshes[0].tag, tag);
        assert_eq!(reopened_target.meshes[0].polygons[1].uvs.unwrap(), corner);
        assert!(
            reopened_target.meshes[0]
                .materials
                .values()
                .all(|name| name.as_deref() == Some("othr"))
        );
        assert_eq!(texture_names(&reopened, 0), ["othr"]);
        let reopened_sibling = reopened.inspect_mesh(1).unwrap();
        assert_eq!(reopened_sibling.asset_tag, SURFACE_TAG);
        assert_same_surface(&reopened_sibling, &sibling_before);
        assert_eq!(texture_names(&reopened, 1), sibling_textures_before);
        assert_eq!(
            reopened.scene_bytes().unwrap(),
            staged_contents[&scene_path]
        );
        assert_eq!(
            reopened.gameplay_geometry_bytes().unwrap(),
            staged_contents[&geometry_path]
        );
        assert_eq!(
            reopened.texture_bytes(false).unwrap(),
            staged_contents[&fsh_path]
        );

        // A reopened document edits the target through another private tag and
        // restores the exact staged bytes on undo, writing to neither tree.
        let loaded_scene = reopened.scene_bytes().unwrap();
        let loaded_geometry = reopened.gameplay_geometry_bytes().unwrap();
        let second = with_unchanged_sources(&[source.path(), isolated.path()], || {
            reopened
                .edit_uv(
                    0,
                    0,
                    &[UvEdit {
                        polygon_id: 0,
                        corner: 0,
                        uv: [0.25, 0.75],
                    }],
                )
                .unwrap()
        });
        let second_tag = second.asset.as_ref().unwrap().tag;
        assert_ne!(second_tag, tag);
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(second_tag));
        assert_eq!(reopened.revision(), 1);
        assert!(reopened.has_unsaved_changes());
        let second_scene = reopened.scene_bytes().unwrap();
        let second_geometry = reopened.gameplay_geometry_bytes().unwrap();
        assert_ne!(second_scene, loaded_scene);
        assert_ne!(second_geometry, loaded_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert_eq!(reopened.revision(), 2);
        assert_eq!(reopened.history_lengths(), (0, 1));
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.redo());
        assert_eq!(reopened.object(0).unwrap().source, MeshKey::Scn(second_tag));
        assert_eq!(reopened.scene_bytes().unwrap(), second_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), second_geometry);
        with_unchanged_sources(&[source.path(), isolated.path()], || reopened.undo());
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.scene_bytes().unwrap(), loaded_scene);
        assert_eq!(reopened.gameplay_geometry_bytes().unwrap(), loaded_geometry);
        assert_eq!(tree_contents(isolated.path()), isolated_contents);

        // Undo the camera, UV and assignment edits on the original document:
        // the exact source scene and geometry return, Save has nothing to
        // publish, and a fresh stage reproduces the source resources.
        source_unchanged!(document.undo());
        assert!(document.has_unsaved_changes());
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        source_unchanged!(document.undo());
        assert_eq!(document.object(0).unwrap().source, MeshKey::Scn(tag));
        assert_eq!(
            document.gameplay_geometry_bytes().unwrap(),
            assignment_geometry
        );
        source_unchanged!(document.undo());
        assert_eq!(document.revision(), 6);
        assert_eq!(document.history_lengths(), (0, 3));
        assert!(!document.has_unsaved_changes());
        assert!(document.mesh_assets.is_empty());
        assert_eq!(
            document.object(0).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(
            document.object(1).unwrap().source,
            MeshKey::Scn(SURFACE_TAG)
        );
        assert_eq!(document.scene_bytes().unwrap(), source_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), source_geometry);
        assert_eq!(document.texture_bytes(false).unwrap(), fsh_before);
        assert_eq!(document.camera_positions().next(), Some([1.0, 2.0, 3.0]));
        assert_eq!(
            document.texture_preview("othr").unwrap().rgba,
            preview_before
        );
        assert_eq!(scene_before, source_scene);
        assert_eq!(geometry_before, source_geometry);
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty() && report.failed.is_empty());
        let restored = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let restored_contents = tree_contents(&restored);
        assert_eq!(restored_contents[&scene_path], source_contents[&scene_path]);
        assert_eq!(
            restored_contents[&geometry_path],
            source_contents[&geometry_path]
        );
        assert_eq!(restored_contents[&fsh_path], source_contents[&fsh_path]);
        assert_eq!(tree_contents(&staged), staged_contents);

        // Redo all three edits: staging reproduces the first edited snapshot,
        // and the source tree still matches its initial hashes and bytes.
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        assert!(document.has_unsaved_changes());
        assert_eq!(document.revision(), 9);
        assert_eq!(document.history_lengths(), (3, 0));
        assert_eq!(document.scene_bytes().unwrap(), edited_scene);
        assert_eq!(document.gameplay_geometry_bytes().unwrap(), edited_geometry);
        assert_eq!(document.camera_positions().next(), Some([25.0, 4.0, 5.0]));
        let redone = source_unchanged!(document.stage_track(restaging.path()).unwrap());
        let redone_contents = tree_contents(&redone);
        assert_eq!(redone_contents[&scene_path], staged_contents[&scene_path]);
        assert_eq!(
            redone_contents[&geometry_path],
            staged_contents[&geometry_path]
        );
        assert_eq!(redone_contents[&fsh_path], staged_contents[&fsh_path]);
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
        assert_eq!(tree_contents(source.path()), source_contents);
    }

    #[test]
    fn scaled_clone_stages_and_reopens_on_raised_collision_without_saving_source() {
        use crate::import::{Installation, SurfaceMaterial, Track};
        use std::hash::{DefaultHasher, Hash, Hasher};

        fn files_at(root: &Path) -> BTreeMap<PathBuf, (u64, Vec<u8>)> {
            fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, (u64, Vec<u8>)>) {
                for entry in fs::read_dir(directory).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        visit(root, &path, files);
                    } else {
                        let bytes = fs::read(&path).unwrap();
                        let mut hasher = DefaultHasher::new();
                        bytes.hash(&mut hasher);
                        files.insert(
                            path.strip_prefix(root).unwrap().to_owned(),
                            (hasher.finish(), bytes),
                        );
                    }
                }
            }
            let mut files = BTreeMap::new();
            visit(root, root, &mut files);
            files
        }

        fn load_document(track: Track) -> Document {
            let mut document =
                Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
            document.load_objects(track.objects, track.object_scene, track.track_geometry);
            document.load_assets(track.assets);
            document.load_textures(track.texture_catalog);
            document.edges = track.edges;
            document
        }

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let isolated = tempfile::tempdir().unwrap();
        let rotated = "0 0 -1 0 1 0 1 0 0";
        let identity = "1 0 0 0 1 0 0 0 1";
        let prefix = format!("{SOURCE}\r\n\r\n");
        let originals = snap_scene(&[
            (rotated, [-6.0, 10.0, 0.0], "Left"),
            (identity, [-2.0, 10.0, 0.0], "Right"),
        ]);
        let source_scene = format!("{prefix}{originals}");
        write_track_resources(
            &document(source.path()),
            &transform_geometry(),
            &source_scene,
        );
        let source_files = files_at(source.path());
        macro_rules! source_unchanged {
            ($operation:expr) => {{
                assert_eq!(
                    files_at(source.path()),
                    source_files,
                    "before {}",
                    stringify!($operation)
                );
                let result = $operation;
                assert_eq!(
                    files_at(source.path()),
                    source_files,
                    "after {}",
                    stringify!($operation)
                );
                result
            }};
        }
        let installation = source_unchanged!(Installation::discover(source.path()).unwrap());
        let track = source_unchanged!(installation.load("coastal").unwrap());
        let [SurfaceMaterial::Textured(source_material)] = track.materials.as_slice() else {
            panic!("expected one resolved textured material");
        };
        let source_material = *source_material;
        let mut document = load_document(track);
        let original_ids: Vec<_> = document.scene_objects().map(|object| object.id).collect();
        let [left, right] = original_ids[..] else {
            panic!("expected two SCN placements")
        };
        // A live split import has document-local group membership. The native
        // SCN reopens independent records with the same effective transforms.
        document.objects[left].model_group = Some(left);
        document.objects[right].model_group = Some(left);
        document.set_objects_mode(true);
        document.selected_object_id = Some(right);
        assert!(!document.has_unsaved_changes());
        let baseline = snap_state(&document);

        source_unchanged!(document.snap_object_to_active_ground(left).unwrap());
        assert!(source_unchanged!(document.save_changes()).saved.is_empty());
        assert!(document.has_unsaved_changes());
        source_unchanged!(document.undo());
        assert!(!document.has_unsaved_changes());

        source_unchanged!(document.duplicate_object(left, [8.0, 0.0, 1.0]).unwrap());
        assert!(source_unchanged!(document.save_changes()).saved.is_empty());
        assert!(document.has_unsaved_changes());
        source_unchanged!(document.undo());
        assert!(!document.has_unsaved_changes());

        let scaled = source_unchanged!(document.scale_object(left, [2.0, 1.0, 0.5]).unwrap());
        assert_eq!(scaled.object_ids, original_ids);
        assert!(document.has_unsaved_changes());
        assert!(source_unchanged!(document.save_changes()).saved.is_empty());
        let cloned = source_unchanged!(document.duplicate_object(left, [8.0, 0.0, 1.0]).unwrap());
        let clone = cloned.object_ids[0];
        assert_eq!(cloned.model_group, Some(clone));
        let snapped = source_unchanged!(document.snap_object_to_active_ground(clone).unwrap());
        assert_eq!(snapped.object_ids, cloned.object_ids);
        assert_eq!(snapped.contact_height, 2.5);
        assert_eq!(
            (
                snapped.article_id,
                snapped.primitive_id,
                snapped.surface_type
            ),
            (Some(0), Some(0), 3)
        );
        assert_eq!(snapped.placements[0].position, [2.0, 22.5, 1.0]);
        assert_eq!(snapped.placements[1].position, [6.0, 22.5, 1.0]);
        assert_eq!(document.selected_object_id, Some(right));

        // Include an independently writable resource so a partial save cannot
        // silently write that resource while leaving the scene pending.
        source_unchanged!(document.select(0));
        source_unchanged!(document.move_selected([99.0, 2.0, 3.0]).unwrap());
        let before_save = snap_state(&document);
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert!(
            report.failed[0].contains("require Stage track"),
            "{:?}",
            report.failed
        );
        assert_eq!(snap_state(&document), before_save);
        assert_eq!(document.camera_positions().next(), Some([99.0, 2.0, 3.0]));
        source_unchanged!(document.undo());

        let before_stage = snap_state(&document);
        let staged = source_unchanged!(document.stage_track(staging.path()).unwrap());
        let staged_files = files_at(&staged);
        assert!(before_stage.unsaved);
        assert_eq!(snap_state(&document), before_stage);
        assert!(source_unchanged!(document.save_changes()).saved.is_empty());
        assert_eq!(snap_state(&document), before_stage);
        document.selected_object_id = None;
        document.set_objects_mode(false);
        let unselected_state = snap_state(&document);
        let unselected = source_unchanged!(document.stage_track(staging.path()).unwrap());
        assert_eq!(files_at(&unselected), staged_files);
        assert_eq!(snap_state(&document), unselected_state);

        let scene_placements = |document: &Document| {
            document
                .scene_objects()
                .filter(|object| !object.deleted)
                .map(|object| (object.source, object.placement(), object.model()))
                .collect::<Vec<_>>()
        };
        let before_reopen = scene_placements(&document);
        let scene_path = document.files.object_scene.as_deref().unwrap().to_owned();
        let clones = snap_scene(&[
            (rotated, [2.0, 22.5, 1.0], "Left"),
            (identity, [6.0, 22.5, 1.0], "Right"),
        ]);
        let expected_scene =
            format!("{prefix}{originals}{clones}").replace(" 100 100 100\r\n", " 200 100 50\r\n");
        assert_eq!(
            std::str::from_utf8(&staged_files[&scene_path].1).unwrap(),
            expected_scene
        );
        for path in [&document.files.geometry, &document.files.fsh] {
            assert_eq!(staged_files[path], source_files[path]);
        }

        // Overlay the actual staged resources on a separate synthetic copy,
        // retaining the stock discovery files not emitted by Stage track.
        for (path, (_, bytes)) in &source_files {
            source_unchanged!(write_resource(isolated.path(), path, bytes));
        }
        for (path, (_, bytes)) in &staged_files {
            source_unchanged!(write_resource(isolated.path(), path, bytes));
        }
        let isolated_files = files_at(isolated.path());
        let reopened = source_unchanged!(
            Installation::discover(isolated.path())
                .unwrap()
                .load("coastal")
                .unwrap()
        );
        let [asset] = reopened.geometry.library.as_slice() else {
            panic!("expected one shared asset")
        };
        assert_eq!(asset.tag, SNAP_TAG);
        let [SurfaceMaterial::Textured(reopened_material)] = reopened.materials.as_slice() else {
            panic!("expected one resolved textured material");
        };
        assert_eq!(*reopened_material, source_material);
        let mut reopened = load_document(reopened);
        assert_eq!(scene_placements(&reopened), before_reopen);
        assert_eq!(reopened.revision(), 0);
        assert_eq!(reopened.selected_object_id, None);
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(reopened.history_depths(), (0, 0));
        let reopened_clone = reopened.scene_objects().nth(2).unwrap().id;
        let settled = source_unchanged!(
            reopened
                .snap_object_to_active_ground(reopened_clone)
                .unwrap()
        );
        assert!(!settled.changed);
        assert_eq!(settled.contact_height, 2.5);
        source_unchanged!(reopened.undo());
        assert_eq!(reopened.revision(), 0);
        assert_eq!(files_at(isolated.path()), isolated_files);

        source_unchanged!(document.undo()); // Snap
        assert_eq!(
            document.object(clone).unwrap().transform.position,
            [2.0, 10.0, 1.0]
        );
        source_unchanged!(document.undo()); // Clone
        assert!(
            cloned
                .object_ids
                .iter()
                .all(|&id| document.object(id).is_none())
        );
        source_unchanged!(document.undo()); // Scale
        assert!(!document.has_unsaved_changes());
        let report = source_unchanged!(document.save_changes());
        assert!(report.saved.is_empty() && report.failed.is_empty());
        assert_eq!(
            &snap_state(&document).members[..baseline.members.len()],
            baseline.members
        );
        let restored = source_unchanged!(document.stage_track(staging.path()).unwrap());
        assert_eq!(files_at(&restored)[&scene_path], source_files[&scene_path]);
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        source_unchanged!(document.redo());
        assert!(document.has_unsaved_changes());
        assert_eq!(scene_placements(&document), before_reopen);
        for id in cloned.object_ids {
            assert_eq!(document.object(id).unwrap().model_group, Some(clone));
        }
        assert_eq!(files_at(&staged), staged_files);
    }

    fn snap_document(root: &Path, scene: &str, vertices: &[[f32; 3]], indices: &[u8]) -> Document {
        snap_document_with_crp(root, scene, library_crp(SNAP_TAG, vertices, indices))
    }

    fn snap_document_with_crp(root: &Path, scene: &str, crp: Vec<u8>) -> Document {
        let mut document = document(root);
        let mut objects = Vec::new();
        crate::objects::read_scn(scene.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(scene.as_bytes().to_vec()), crp);
        document
    }

    fn ground_grid(patches: &[(f32, usize, usize, u32)]) -> TriangleGrid {
        use nfs_physics::collision::{PatchKind, PatchSource, Triangle};

        let mut triangles = Vec::new();
        for &(y, article, primitive, surface) in patches {
            let (a, b, c, d) = (
                glam::Vec3::new(-10.0, y, -10.0),
                glam::Vec3::new(10.0, y, -10.0),
                glam::Vec3::new(10.0, y, 10.0),
                glam::Vec3::new(-10.0, y, 10.0),
            );
            for (a, b, c) in [(a, b, c), (a, c, d)] {
                triangles.push(Triangle {
                    source: Some(PatchSource {
                        article,
                        primitive,
                        kind: PatchKind::Triangle,
                    }),
                    ..Triangle::new(a, b, c, surface)
                });
            }
        }
        TriangleGrid::build(triangles, 5.0)
    }

    fn model_lowest_y(document: &Document, ids: &[usize], vertices: &[[f32; 3]]) -> f32 {
        let mut lowest = f32::INFINITY;
        for &id in ids {
            let model = document.object(id).unwrap().model();
            for vertex in vertices {
                lowest = lowest.min(model.transform_point3(glam::Vec3::from_array(*vertex)).y);
            }
        }
        lowest
    }

    #[derive(Debug, PartialEq)]
    struct SnapState {
        revision: u64,
        selected: Option<usize>,
        selected_object_id: Option<usize>,
        objects_mode: bool,
        can_undo: bool,
        can_redo: bool,
        unsaved: bool,
        undo: usize,
        redo: usize,
        members: Vec<(usize, bool, Option<usize>, ObjectTransform)>,
    }

    fn snap_state(document: &Document) -> SnapState {
        SnapState {
            revision: document.revision(),
            selected: document.selected,
            selected_object_id: document.selected_object_id,
            objects_mode: document.objects_mode,
            can_undo: document.can_undo(),
            can_redo: document.can_redo(),
            unsaved: document.has_unsaved_changes(),
            undo: document.undo.len(),
            redo: document.redo.len(),
            members: document
                .objects
                .iter()
                .map(|object| {
                    (
                        object.id,
                        object.deleted,
                        object.model_group,
                        object.placement(),
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn manual_and_mcp_moves_share_revision_and_history() {
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        document.select(0);
        assert!(document.move_selected([f32::NAN, 2.0, 3.0]).is_err());
        assert!(!document.move_selected([1.0, 2.0, 3.0]).unwrap().changed);
        assert_eq!(document.revision(), 0);
        let result = document.move_selected([2.0, 2.0, 3.0]).unwrap();
        assert_eq!(result.revision, 1);
        let result_id = document.id.to_string();
        let request = || MoveRequest {
            document_id: result_id.clone(),
            expected_revision: 1,
            camera_id: 0,
            position: [9.0, 8.0, 7.0],
        };
        document.select(1);
        assert!(
            document
                .move_from_mcp(request())
                .unwrap_err()
                .is::<EditConflict>()
        );
        assert_eq!(document.revision(), 1);
        document.select(0);
        assert_eq!(document.move_from_mcp(request()).unwrap().revision, 2);
        assert!(
            document
                .move_from_mcp(request())
                .unwrap_err()
                .is::<EditConflict>()
        );
        document.undo();
        assert_eq!(
            document.selected_camera().unwrap().position,
            [2.0, 2.0, 3.0]
        );
        assert_eq!(document.revision(), 3);
        document.redo();
        assert_eq!(
            document.selected_camera().unwrap().position,
            [9.0, 8.0, 7.0]
        );
        assert_eq!(document.revision(), 4);
        document.undo();
        document.move_selected([5.0, 2.0, 3.0]).unwrap();
        assert!(!document.can_redo());
    }

    #[test]
    fn context_reports_history_availability() {
        let empty = Document::context(None);
        assert!(empty.document_id.is_none());
        assert!(empty.revision.is_none());
        assert!(!empty.can_undo && !empty.can_redo);

        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        document.select(0);
        let context = Document::context(Some(&document));
        assert_eq!(context.revision, Some(0));
        assert!(!context.can_undo && !context.can_redo);

        document.move_selected([2.0, 2.0, 3.0]).unwrap();
        let context = Document::context(Some(&document));
        assert_eq!(context.revision, Some(1));
        assert!(context.can_undo && !context.can_redo);

        document.undo();
        let context = Document::context(Some(&document));
        assert_eq!(context.revision, Some(2));
        assert!(!context.can_undo && context.can_redo);
    }

    #[test]
    fn collision_edges_stage_without_forward_scene_and_share_history() {
        use crate::{collision_edges::EffectiveEdge, textures::test_support::catalog};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let relative = PathBuf::from("GameData/Track/Coastal.EdG");
        document.files.edg = Some(relative.clone());
        document.files.object_scene = None;
        document.load_objects(Vec::new(), None, minimal_crp());
        document.load_textures(catalog());

        let mut original = 29087_u32.to_le_bytes().to_vec();
        let start = [-0.0_f32, 2.0, 3.0];
        let end = [6.0_f32, 2.0, 3.0];
        for finish in [end, end, [0.0, 9.0, 3.0], [120.0, 2.0, 3.0]] {
            original.extend(0xccbb_aa00_u32.to_le_bytes());
            for axis in start.into_iter().chain(finish) {
                original.extend(axis.to_le_bytes());
            }
        }
        let source_edg = write_resource(&document.installation, &relative, &original);
        document.edges = CollisionEdges::load(&document.installation, Some(&relative)).unwrap();
        assert!(!document.can_import_objects());
        assert!(document.can_stage_track());
        let baseline = document.stage_track(staging.path()).unwrap();
        assert_eq!(fs::read(baseline.join(&relative)).unwrap(), original);
        assert!(baseline.join(&document.files.geometry).is_file());
        assert!(baseline.join(&document.files.fsh).is_file());

        let filtered = document.edges.as_ref().unwrap().get(2).unwrap();
        assert!(EffectiveEdge::new(filtered).filtered);
        let collapsed = EffectiveEdge::new(document.edges.as_ref().unwrap().get(3).unwrap());
        assert!(collapsed.collapsed && !collapsed.filtered);
        assert_eq!(collapsed.endpoints, [[120.0, 2.0, 3.0], [121.0, 2.0, 3.0]]);
        assert_eq!(
            collision_edges::material_name(filtered.tag as u8),
            "Rock (fallback)"
        );
        for finish in [
            start,
            [0.0001, 9.0, 3.0],
            [101.0, 2.0, 3.0],
            [f32::NAN, 2.0, 3.0],
        ] {
            assert!(document.edit_edge(1, [start, finish], Some(0x10)).is_err());
        }
        assert!(!document.edit_edge(1, [start, end], None).unwrap());
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());

        assert!(
            document
                .edit_edge(2, [filtered.p1, filtered.p2], Some(0x10))
                .unwrap()
        );
        let material = document.stage_track(staging.path()).unwrap();
        let mut expected = original.clone();
        expected[4 + 2 * 28] = 0x10;
        assert_eq!(fs::read(material.join(&relative)).unwrap(), expected);
        assert_eq!(document.revision(), 1);
        assert!(document.has_unsaved_changes());
        assert!(!document.has_in_place_changes());
        assert!(document.save_changes().saved.is_empty());

        assert!(
            document
                .edit_edge(1, [[0.0, 2.0, 3.0], [7.0, 2.0, 3.0]], None)
                .unwrap()
        );
        let moved = document.stage_track(staging.path()).unwrap();
        let offset = 4 + 28 + 4 + 3 * 4;
        expected[offset..offset + 4].copy_from_slice(&7.0_f32.to_le_bytes());
        assert_eq!(fs::read(moved.join(&relative)).unwrap(), expected);
        assert_eq!(document.revision(), 2);
        document.undo();
        assert_eq!(document.edges.as_ref().unwrap().get(1).unwrap().p2, end);
        document.undo();
        assert!(!document.has_unsaved_changes());
        let restored = document.stage_track(staging.path()).unwrap();
        assert_eq!(fs::read(restored.join(&relative)).unwrap(), original);
        document.redo();
        document.redo();
        assert!(document.has_unsaved_changes());
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            expected
        );
        assert_eq!(fs::read(source_edg).unwrap(), original);
        assert_eq!(fs::read(moved.join(&relative)).unwrap(), expected);

        // Make EDG publication fail after CRP and FSH preparation and writing.
        document.files.edg = Some(document.files.geometry.join("Coastal.EdG"));
        let count = fs::read_dir(staging.path()).unwrap().count();
        assert!(document.stage_track(staging.path()).is_err());
        assert_eq!(fs::read_dir(staging.path()).unwrap().count(), count);
        assert!(document.has_edge_changes());
    }

    #[test]
    fn imported_assets_and_textures_save_in_place_and_undo_removes_them() {
        use crate::{
            object_import::{Bindings, Prepared, fsh_names},
            objects::MeshKey,
            textures::test_support::{archive, catalog, encode_png},
        };

        const SCENE: &str =
            "GEOM_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\n0 1213419078 0 0 -1 1 1 100\nProp";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let crp = minimal_crp();
        let original_fsh = archive();
        let geometry = write_resource(&document.installation, &document.files.geometry, &crp);
        let fsh = write_resource(&document.installation, &document.files.fsh, &original_fsh);
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            SCENE.as_bytes(),
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(SCENE.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(SCENE.as_bytes().to_vec()), crp.clone());
        document.load_assets(vec![LibraryAsset {
            tag: 1213419078,
            name: "fixture".into(),
            fourcc: "FNSH".into(),
        }]);
        document.load_textures(catalog());

        let glb = crate::object_import::tests::fixture(|_, _| {});
        let prepared = Arc::new(Prepared::new(&glb).unwrap());
        let document_id = document.id.to_string();
        let (asset, placement) = document
            .import_object(
                &document_id,
                0,
                &prepared,
                &Bindings::new(),
                [4.0, 5.0, 6.0],
                [0.0; 3],
            )
            .unwrap();
        let tag = asset.tag;
        assert!(document.has_unsaved_changes());

        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [scene.clone(), geometry.clone(), fsh.clone()]);
        assert!(!document.has_unsaved_changes());
        let saved_crp = fs::read(&geometry).unwrap();
        let saved_fsh = fs::read(&fsh).unwrap();
        let saved_scene = fs::read(&scene).unwrap();
        let crp = nfs_formats::crp::Crp::parse(&saved_crp).unwrap();
        assert_eq!(crp.articles(&saved_crp).unwrap().len(), 2);
        let names = fsh_names(&saved_fsh).unwrap();
        assert!(names.contains(b"i000"));
        let mut placements = Vec::new();
        crate::objects::read_scn(&saved_scene, &mut placements).unwrap();
        assert!(
            placements
                .iter()
                .any(|object| object.id == placement && object.source == MeshKey::Scn(tag))
        );

        let texture = document
            .object_textures(placement)
            .unwrap()
            .first()
            .unwrap()
            .name
            .to_owned();
        document
            .replace_texture(&texture, &encode_png(1, 1, [10, 20, 30, 255]))
            .unwrap();
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, std::slice::from_ref(&fsh));
        let replaced_fsh = fs::read(&fsh).unwrap();
        assert_ne!(replaced_fsh, saved_fsh);
        document.undo();
        assert_eq!(document.save_changes().saved, std::slice::from_ref(&fsh));
        assert_eq!(fs::read(&fsh).unwrap(), saved_fsh);

        document.undo();
        assert!(document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [scene.clone(), geometry.clone(), fsh.clone()]);
        assert_eq!(fs::read(&geometry).unwrap(), minimal_crp());
        assert_eq!(fs::read(&fsh).unwrap(), original_fsh);
        assert_eq!(fs::read(&scene).unwrap(), SCENE.as_bytes());

        document.redo();
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [scene.clone(), geometry.clone(), fsh.clone()]);
        assert_eq!(fs::read(&geometry).unwrap(), saved_crp);
        assert_eq!(fs::read(&fsh).unwrap(), saved_fsh);
        assert_eq!(fs::read(&scene).unwrap(), saved_scene);

        document.redo();
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, std::slice::from_ref(&fsh));
        assert_eq!(fs::read(&fsh).unwrap(), replaced_fsh);
    }

    #[test]
    fn save_and_stage_share_the_fsh_path_and_rebuild_replacement_mips() {
        use crate::textures::test_support::{catalog_from, encode_png, sized_archive};
        use nfs_formats::fsh::Fsh;

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = sized_archive(64, 64);
        document.load_textures(catalog_from(original.clone()));
        let fsh = write_resource(&document.installation, &document.files.fsh, &original);
        document.load_objects(Vec::new(), Some(SOURCE.as_bytes().to_vec()), minimal_crp());

        let png = encode_png(256, 256, [40, 80, 120, 255]);
        document.replace_texture("base", &png).unwrap();
        let staged = document.stage_track(staging.path()).unwrap();
        let staged_fsh = fs::read(staged.join(&document.files.fsh)).unwrap();

        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, std::slice::from_ref(&fsh));
        let saved_fsh = fs::read(&fsh).unwrap();
        assert_eq!(staged_fsh, saved_fsh);

        let parsed = Fsh::parse(&saved_fsh).unwrap();
        let levels = parsed.decode_levels(&saved_fsh, 0, 9).unwrap();
        assert_eq!(levels.len(), 9);
        assert_eq!((levels[0].width, levels[0].height), (256, 256));
        assert_eq!(levels[0].rgba, [40, 80, 120, 255].repeat(256 * 256));
        assert_eq!((levels[8].width, levels[8].height), (1, 1));
    }

    #[test]
    fn save_and_stage_share_preflight_failures() {
        use crate::textures::test_support::{catalog_from, encode_png, sized_archive};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = sized_archive(2049, 1);
        document.load_textures(catalog_from(original.clone()));
        write_resource(&document.installation, &document.files.fsh, &original);
        document.load_objects(Vec::new(), Some(SOURCE.as_bytes().to_vec()), minimal_crp());
        document
            .replace_texture("base", &encode_png(2049, 1, [40, 80, 120, 255]))
            .unwrap();

        let staged = document
            .stage_track(staging.path())
            .unwrap_err()
            .to_string();
        assert!(staged.contains("maximum supported dimension"), "{staged}");
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert!(
            report
                .failed
                .iter()
                .any(|message| message.contains("maximum supported dimension")),
            "{:?}",
            report.failed
        );
    }

    #[test]
    fn save_preserves_untouched_bytes_and_undo_restores_the_original() {
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        document.files.object_scene = None;
        let path = write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            SOURCE.as_bytes(),
        );
        let geometry = write_resource(
            &document.installation,
            &document.files.geometry,
            b"untouched",
        );
        assert!(!document.has_unsaved_changes());
        assert!(document.save_changes().saved.is_empty());
        document.select(0);
        document.move_selected([12.25, 2.0, 3.0]).unwrap();
        assert!(document.has_unsaved_changes());
        let changed = SOURCE.replacen("1.000", "12.25", 1);
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [path.as_path()]);
        assert_eq!(fs::read(&path).unwrap(), changed.as_bytes());
        assert_eq!(fs::read(geometry).unwrap(), b"untouched");
        assert!(!document.has_unsaved_changes());
        assert!(document.can_undo());
        document.undo();
        assert!(document.has_unsaved_changes());
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(&path).unwrap(), SOURCE.as_bytes());
        document.redo();
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(&path).unwrap(), changed.as_bytes());
    }

    #[test]
    fn save_and_export_track_their_own_texture_snapshots() {
        use crate::textures::test_support::{archive, catalog, encode_png};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        document.load_textures(catalog());
        let original = archive();
        let path = write_resource(&document.installation, &document.files.fsh, &original);
        let png = encode_png(4, 4, [150, 60, 20, 129]);

        document.replace_texture("base", &png).unwrap();
        assert!(document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [path.as_path()]);
        let saved = fs::read(&path).unwrap();
        assert_ne!(saved, original);
        let fsh = nfs_formats::fsh::Fsh::parse(&saved).unwrap();
        let image = fsh.decode(&saved, 0).unwrap();
        assert_eq!((image.width, image.height), (4, 4));
        assert!(!document.has_unsaved_changes());
        assert!(document.has_pending_textures());
        assert!(document.save_changes().saved.is_empty());
        let staged = document.export_textures(staging.path()).unwrap();
        assert_eq!(fs::read(staged).unwrap(), saved);
        assert!(!document.has_pending_textures());

        document.undo();
        assert!(document.has_unsaved_changes());
        document.export_textures(staging.path()).unwrap();
        assert!(document.has_unsaved_changes());
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(&path).unwrap(), original);
        document.redo();
        assert_eq!(document.save_changes().saved, [path.as_path()]);
        assert_eq!(fs::read(path).unwrap(), saved);
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    fn fsh_conflict_preserves_external_bytes_and_retries_the_whole_transaction() {
        use crate::textures::test_support::{archive, catalog, encode_png};

        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        document.load_textures(catalog());
        let original = archive();
        let fsh = write_resource(&document.installation, &document.files.fsh, &original);
        let camera = write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            SOURCE.as_bytes(),
        );
        document.select(0);
        document.move_selected([12.25, 2.0, 3.0]).unwrap();
        document
            .replace_texture("base", &encode_png(2, 2, [150, 60, 20, 129]))
            .unwrap();
        fs::write(&fsh, b"external edit").unwrap();

        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert!(report.failed[0].contains("Coastal.FSH"));
        assert!(report.failed[0].contains("Resource changed on disk"));
        assert_eq!(fs::read(&fsh).unwrap(), b"external edit");
        assert_eq!(fs::read(&camera).unwrap(), SOURCE.as_bytes());
        assert!(document.has_unsaved_changes());

        fs::write(&fsh, &original).unwrap();
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [camera.as_path(), fsh.as_path()]);
        assert_eq!(
            fs::read(&camera).unwrap(),
            SOURCE.replacen("1.000", "12.25", 1).as_bytes()
        );
        let saved = fs::read(&fsh).unwrap();
        assert_ne!(saved, original);
        assert!(!document.has_unsaved_changes());

        document.undo();
        assert!(document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [fsh.as_path()]);
        assert_eq!(fs::read(&fsh).unwrap(), original);
        document.redo();
        assert_eq!(document.save_changes().saved, [fsh.as_path()]);
        assert_eq!(fs::read(&fsh).unwrap(), saved);
    }

    #[cfg(windows)]
    #[test]
    fn failed_publish_preserves_the_previous_scene() {
        use std::os::windows::fs::OpenOptionsExt;

        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let path = write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            SOURCE.as_bytes(),
        );
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        document.select(0);
        document.move_selected([12.25, 2.0, 3.0]).unwrap();
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert!(report.failed[0].contains("Cannot replace"));
        assert!(document.has_unsaved_changes());
        drop(locked);
        assert_eq!(fs::read(&path).unwrap(), SOURCE.as_bytes());
        assert_eq!(document.save_changes().saved, [path.as_path()]);
    }

    fn coastal_fixture(source: &Path, catalogue: &[u8]) -> Document {
        let mut document = document(source);
        let mut material = vec![0; 76];
        material[0..4].copy_from_slice(&1u32.to_le_bytes());
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        let template = crate::crp_export::write_circuit(
            vec![
                vec![crate::crp_export::NewPart::level(
                    nfs_formats::crp::tags::NAME,
                    b"Template\0".to_vec(),
                )],
                crate::stream_binding::fixtures::native_opaque_article("Native fixture"),
            ],
            vec![
                crate::stream_binding::fixtures::method(
                    "Opaque",
                    &crate::stream_binding::fixtures::OPAQUE_OPS,
                ),
                crate::crp_export::NewPart::part(nfs_formats::crp::tags::MT, 0, 1, material),
                crate::crp_export::NewPart::part(
                    nfs_formats::crp::tags::SN,
                    0,
                    1,
                    b"template.fsh\0".to_vec(),
                ),
            ],
        )
        .unwrap();
        let mut circuit = crate::circuit::tests::oval();
        circuit.id = "coastal".to_owned();
        let slices = circuit.slices().unwrap();
        let geometry =
            crate::circuit::road_crp(&template, &slices, "coastal", &vec![1; slices.len()], 0)
                .unwrap();
        document.load_objects(Vec::new(), Some(SOURCE.as_bytes().to_vec()), geometry);
        document.load_textures(crate::textures::test_support::catalog());
        write_resource(
            &document.installation,
            &crate::circuit::marker("coastal"),
            &serde_json::to_vec(&circuit).unwrap(),
        );
        for backwards in [false, true] {
            write_resource(
                &document.installation,
                &crate::circuit::line_path("coastal", backwards),
                b"",
            );
        }
        write_resource(
            &document.installation,
            Path::new("GameData/Track/coastal.map"),
            b"[header]\n",
        );
        write_resource(
            &document.installation,
            Path::new("GameData/Track/coastal.env"),
            b"",
        );
        write_resource(
            &document.installation,
            Path::new(crate::circuit_registration::CATALOGUE),
            catalogue,
        );
        document
    }

    pub(crate) fn enhanced_export_fixture(source: &Path, catalogue: &[u8]) -> Document {
        let mut document = coastal_fixture(source, catalogue);
        let edges = 4u32.to_le_bytes();
        let path = PathBuf::from("GameData/Track/coastal.edg");
        write_resource(&document.installation, &path, &edges);
        document.files.edg = Some(path);
        document.edges =
            Some(crate::collision_edges::CollisionEdges::parse(edges.to_vec()).unwrap());
        document
    }

    #[test]
    fn installed_loader_circuit_reopens_saves_declared_files_and_exports() {
        use crate::{circuit, enhanced_export, import::Installation, track_loader};
        let game = tempfile::tempdir().unwrap();
        let export = tempfile::tempdir().unwrap();
        let root = game.path();
        let catalogue = [0; nfs_formats::career::TRACK_RECORD_SIZE];
        let fixture = enhanced_export_fixture(root, &catalogue);
        let texture = crate::textures::test_support::sized_archive(4, 4);
        let texture = texture.as_slice();
        for (suffix, contents) in [
            (".crp", fixture.track_geometry.as_slice()),
            (".fsh", texture),
            (".env", texture),
            ("_cameras.scn", SOURCE.as_bytes()),
        ] {
            write_resource(
                root,
                &crate::import::package_track_path("coastal", suffix),
                contents,
            );
        }
        fs::write(root.join("Porsche.exe"), []).unwrap();
        let source = Installation::discover(root).unwrap();
        let route = circuit::tests::oval();
        let error = circuit::install(&route, &source, "coastal").err().unwrap();
        assert!(error.is::<track_loader::MissingEnhanced>());
        assert!(!root.join("CustomTracks").exists());
        assert!(!root.join(enhanced_export::LOADER).exists());

        fs::write(root.join("nfs5_enhanced.asi"), []).unwrap();
        let bundled = !track_loader::BUNDLED_LOADER.is_empty();
        if !bundled {
            fs::write(root.join(enhanced_export::LOADER), b"existing loader").unwrap();
        }
        let installed = circuit::install(&route, &source, "coastal")
            .unwrap_or_else(|error| panic!("Could not install fixture: {error:#}"));
        assert_eq!(installed.loader_installed, bundled);
        let loader = fs::read(root.join("nfs5_track_loader.asi")).unwrap();
        if bundled {
            assert!(loader == track_loader::BUNDLED_LOADER);
        }
        assert!(!track_loader::ensure_loader(&source.root).unwrap());
        assert_eq!(
            fs::read(root.join(enhanced_export::LOADER)).unwrap(),
            loader
        );
        assert!(circuit::install(&route, &source, "coastal").is_err());
        assert_eq!(
            fs::read(root.join(crate::circuit_registration::CATALOGUE)).unwrap(),
            catalogue
        );

        let manifest_path = installed.directory.join(enhanced_export::MANIFEST);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let track_type = installed.circuit_race_type.then_some("circuit");
        assert_eq!(manifest["track_type"].as_str(), track_type);
        assert_eq!(
            installed.circuit_race_type,
            track_loader::supports_track_type(&source.root)
        );
        let original_camera = manifest["resources"]["cameras"].as_str().unwrap();
        let camera_path = installed.directory.join("authored-camera.scn");
        fs::rename(installed.directory.join(original_camera), &camera_path).unwrap();
        manifest["resources"]["cameras"] = serde_json::json!("authored-camera.scn");
        let geometry = manifest["resources"]["geometry"].as_str().unwrap();
        fs::rename(
            installed.directory.join(geometry),
            installed.directory.join("authored-road.crp"),
        )
        .unwrap();
        manifest["resources"]["geometry"] = serde_json::json!("authored-road.crp");
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let reopened = Installation::discover(root).unwrap();
        assert_eq!(reopened.tracks.len(), 2);
        let track = reopened.load(&route.id).unwrap();
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_textures(track.texture_catalog);
        document.edges = track.edges;
        document.select(0);
        document.move_selected([100.0, 5.0, 5.0]).unwrap();
        assert_eq!(
            document.save_changes().saved,
            std::slice::from_ref(&camera_path)
        );
        let zip = document
            .export_enhanced_package(export.path(), &enhanced_export::Metadata::for_id(&route.id))
            .unwrap();
        assert!(zip.archive.is_file());

        fs::remove_file(
            installed
                .directory
                .join(format!("{}.circuit.json", route.id)),
        )
        .unwrap();
        let track = Installation::discover(root)
            .unwrap()
            .load(&route.id)
            .unwrap();
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_textures(track.texture_catalog);
        document.edges = track.edges;
        assert!(!document.is_generated_circuit());
        assert!(document.can_export_track_loader_package());
        let original_camera = fs::read(&camera_path).unwrap();
        let original_names = manifest["resources"].clone();
        document.select(0);
        document.move_selected([110.0, 6.0, 7.0]).unwrap();
        let repackaged = document
            .export_enhanced_package(export.path(), &document.package_metadata().unwrap())
            .unwrap();
        assert_eq!(repackaged.manifest["resources"], original_names);
        let entries = enhanced_export::tests::unzip(&fs::read(repackaged.archive).unwrap());
        for name in original_names.as_object().unwrap().values() {
            let name = name.as_str().unwrap();
            let entry = format!("CustomTracks/{}/{name}", route.id);
            let bytes = &entries.iter().find(|(path, _)| path == &entry).unwrap().1;
            if name == "authored-camera.scn" {
                assert_eq!(*bytes, document.camera_bytes().unwrap());
            } else {
                assert_eq!(*bytes, fs::read(installed.directory.join(name)).unwrap());
            }
        }
        assert_eq!(fs::read(&camera_path).unwrap(), original_camera);
        let missing_line = manifest["resources"]["racing_line_backward"]
            .as_str()
            .unwrap();
        let line = installed.directory.join(missing_line);
        let renamed = line.with_extension("bak");
        fs::rename(&line, &renamed).unwrap();
        let error = document
            .export_enhanced_package(export.path(), &document.package_metadata().unwrap())
            .unwrap_err();
        assert!(format!("{error:#}").contains(missing_line));
        assert_eq!(fs::read_dir(export.path()).unwrap().count(), 2);
        fs::rename(renamed, line).unwrap();

        manifest["resources"]
            .as_object_mut()
            .unwrap()
            .remove("cameras");
        fs::write(manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let no_camera = Installation::discover(root)
            .unwrap()
            .load(&route.id)
            .unwrap();
        assert!(no_camera.files.camera_scene.is_none());
        assert!(no_camera.camera_bytes.is_empty());
        let mut document = Document::new(
            no_camera.root,
            no_camera.files,
            no_camera.camera_bytes,
            &no_camera.scene,
        )
        .unwrap();
        document.load_objects(
            no_camera.objects,
            no_camera.object_scene,
            no_camera.track_geometry,
        );
        document.load_textures(no_camera.texture_catalog);
        document.edges = no_camera.edges;
        let no_camera_zip = document
            .export_enhanced_package(export.path(), &document.package_metadata().unwrap())
            .unwrap();
        assert!(no_camera_zip.manifest["resources"].get("cameras").is_none());
        let entries = enhanced_export::tests::unzip(&fs::read(no_camera_zip.archive).unwrap());
        assert!(
            entries
                .iter()
                .all(|(path, _)| !path.ends_with("/authored-camera.scn"))
        );
    }

    #[test]
    fn validation_gate_keeps_an_invalid_generated_package_unpublished() {
        let source = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let document = coastal_fixture(
            source.path(),
            &vec![0; nfs_formats::career::TRACK_RECORD_SIZE],
        );
        let error = document.stage_track(parent.path()).unwrap_err();
        let failed = error
            .downcast_ref::<crate::validation::ValidationFailed>()
            .unwrap_or_else(|| panic!("unexpected error: {error:#}"));
        assert!(!failed.report.publishable);
        assert!(failed.package.join("validation/report.json").is_file());
        // Without a registration manifest the staged package carries no
        // catalogue, so registration and locale checks do not run.
        assert!(
            failed
                .report
                .diagnostics
                .iter()
                .all(|entry| !entry.code.starts_with("registration_")),
            "{:#?}",
            failed.report.diagnostics
        );
        assert!(
            !failed
                .package
                .join(crate::circuit_registration::CATALOGUE)
                .exists()
        );
        assert!(fs::read_dir(parent.path()).unwrap().flatten().all(|entry| {
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("track-coastal-")
        }));
    }

    #[test]
    fn enhanced_export_stages_textures_above_the_native_budget() {
        use crate::textures::test_support::{catalog_from, large_archive};

        let source = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let mut document = enhanced_export_fixture(source.path(), &[]);
        let large = large_archive();
        document.load_textures(catalog_from(large.clone()));

        let error = document.stage_track(parent.path()).unwrap_err();
        assert!(format!("{error:#}").contains("64 MiB"), "{error:#}");

        let metadata = crate::enhanced_export::Metadata {
            name: "Test Oval".to_owned(),
            accelerate_rendering: Some(false),
            ..Default::default()
        };
        let exported = document
            .export_enhanced_package(parent.path(), &metadata)
            .unwrap();
        let entries = crate::enhanced_export::tests::unzip(&fs::read(&exported.archive).unwrap());
        let contents = |name| {
            &entries
                .iter()
                .find(|(path, _)| path == &format!("CustomTracks/coastal/{name}"))
                .unwrap()
                .1
        };
        assert_eq!(contents("coastal.fsh"), &large);
        let readme = std::str::from_utf8(contents("README.txt")).unwrap();
        assert!(readme.contains("larger than 64 MiB"), "{readme}");
        assert!(readme.contains("author's responsibility"), "{readme}");

        let mut invalid = crate::textures::test_support::sized_archive(64, 64);
        invalid[4..8].copy_from_slice(&0u32.to_le_bytes());
        document.load_textures(catalog_from(invalid));
        let zips = || {
            fs::read_dir(parent.path())
                .unwrap()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "zip"))
                .count()
        };
        let before = zips();
        let error = document
            .export_enhanced_package(parent.path(), &metadata)
            .unwrap_err();
        assert!(format!("{error:#}").contains("declares"), "{error:#}");
        assert_eq!(zips(), before);
    }

    #[test]
    fn enhanced_export_warns_about_a_catalogue_identity() {
        let source = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let mut stock = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
        stock[0..4].copy_from_slice(&1u32.to_le_bytes());
        stock[4..8].copy_from_slice(&5u32.to_le_bytes());
        stock[8..15].copy_from_slice(b"coastal");
        stock[0x30..0x37].copy_from_slice(b"Coastal");
        let mut catalogue = stock.clone();
        catalogue.extend_from_slice(&stock);
        let document = enhanced_export_fixture(source.path(), &catalogue);
        let metadata = crate::enhanced_export::Metadata {
            name: "Test Oval".to_owned(),
            ..Default::default()
        };
        let exported = document
            .export_enhanced_package(parent.path(), &metadata)
            .unwrap();
        assert!(exported.archive.is_file());
        assert!(exported.validation.publishable);
        assert!(
            exported.validation.diagnostics.iter().any(|entry| {
                entry.code == "registration_duplicate_track_file"
                    && entry.severity == crate::validation::Severity::Warning
            }),
            "{:?}",
            exported.validation.diagnostics
        );
        assert!(fs::read_dir(parent.path()).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".zip")
        }));
    }

    #[test]
    fn placed_objects_share_history_and_save_without_touching_other_records() {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1.000 2 3\r\n1 0 0\t0 1 0\t0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const SECOND: &str =
            "GEOM_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nSecond";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
        let camera = write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            SOURCE.as_bytes(),
        );
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            &original,
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original.clone()), Vec::new());
        document.select(0);
        document.move_selected([2.0, 2.0, 3.0]).unwrap();
        assert!(
            !document
                .edit_object(0, ObjectEdit::Rotate([360.0, 0.0, 0.0]))
                .unwrap()
                .changed
        );
        assert!(
            document
                .edit_object(0, ObjectEdit::Move([f32::INFINITY, 0.0, 0.0]))
                .is_err()
        );
        assert_eq!(document.revision(), 1);
        document
            .edit_object(0, ObjectEdit::Move([4.0, 2.0, 3.0]))
            .unwrap();
        let change = document
            .edit_object(1, ObjectEdit::Rotate([0.0, 90.0, 0.0]))
            .unwrap();
        let object = change.object.unwrap();
        assert!((object.model().x_axis.truncate() + glam::Vec3::Z).length() < 1e-5);
        document.edit_object(1, ObjectEdit::Delete).unwrap();
        let expected = format!("{SOURCE}\r\n\r\n{}", FIRST.replace("1.000", "4"));
        fs::write(&scene, b"external change").unwrap();
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert!(report.failed[0].contains("changed on disk"));
        assert_eq!(fs::read(&scene).unwrap(), b"external change");
        assert_eq!(fs::read(&camera).unwrap(), SOURCE.as_bytes());
        assert!(document.has_unsaved_changes());
        fs::write(&scene, &original).unwrap();
        let report = document.save_changes();
        assert_eq!(report.saved, [camera.as_path(), scene.as_path()]);
        assert!(report.failed.is_empty());
        assert_eq!(fs::read_to_string(&scene).unwrap(), expected);
        assert!(!document.has_unsaved_changes());
        document.undo();
        assert_eq!(
            document.object(1).unwrap().transform.rotation_degrees,
            [0.0, 90.0, 0.0]
        );
        document.redo();
        assert!(document.object(1).is_none());
        for _ in 0..4 {
            document.undo();
        }
        assert_eq!(document.cameras[0].position, [1.0, 2.0, 3.0]);
        assert_eq!(
            document.save_changes().saved,
            [camera.as_path(), scene.as_path()]
        );
        assert_eq!(fs::read(scene).unwrap(), original);
    }

    #[test]
    fn object_scale_edits_are_reversible_and_serialize_only_scale_tokens() {
        const V5: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const V5_GROUP: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nSecond\r\n";
        const V4: &str =
            "GEOM_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nLegacy";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{V5}{V5_GROUP}{V4}").into_bytes();
        write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            SOURCE.as_bytes(),
        );
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            &original,
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original.clone()), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        assert!(!document.has_unsaved_changes());

        let changed = document.scale_object(0, [2.0, 0.5, 1.25]).unwrap();
        assert!(changed.changed);
        assert_eq!(changed.revision, 1);
        for id in 0..2 {
            assert_eq!(
                document.objects[id].placement().scale.multiplier(),
                glam::Vec3::new(2.0, 0.5, 1.25)
            );
        }
        let changed = document.scale_object(2, [2.0, 2.0, 2.0]).unwrap();
        assert!(changed.changed);
        assert_eq!(changed.revision, 2);
        assert_eq!(
            document.objects[2].placement().scale.multiplier(),
            glam::Vec3::splat(2.0)
        );

        let revision = document.revision();
        let unchanged = document.scale_object(0, [2.0, 0.5, 1.25]).unwrap();
        assert!(!unchanged.changed);
        assert_eq!(document.revision(), revision);
        assert!(document.has_unsaved_changes());

        let expected = format!(
            "{SOURCE}\r\n\r\n{}{}{}",
            V5.replace("61.5 61.5 61.5", "200 50 125"),
            V5_GROUP.replace("61.5 61.5 61.5", "200 50 125"),
            V4.replace("0 1213419078 0 0 -1 1 1 100", "0 1213419078 0 0 -1 1 1 200")
        );
        assert_eq!(document.scene_bytes().unwrap(), expected.as_bytes());
        assert!(document.has_unsaved_changes());

        for _ in 0..2 {
            document.undo();
        }
        assert_eq!(
            document.objects[0].placement().scale.multiplier(),
            glam::Vec3::splat(0.615)
        );
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::splat(0.615)
        );
        assert_eq!(
            document.objects[2].placement().scale.multiplier(),
            glam::Vec3::ONE
        );
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.scene_bytes().unwrap(), original);

        document.redo();
        assert_eq!(
            document.objects[0].placement().scale.multiplier(),
            glam::Vec3::new(2.0, 0.5, 1.25)
        );
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::new(2.0, 0.5, 1.25)
        );
        document.redo();
        assert_eq!(
            document.objects[2].placement().scale.multiplier(),
            glam::Vec3::splat(2.0)
        );
        assert_eq!(document.scene_bytes().unwrap(), expected.as_bytes());
        assert_eq!(fs::read(&scene).unwrap(), original);
    }

    #[test]
    fn invalid_scale_edits_leave_the_document_and_history_unchanged() {
        use crate::objects::ScaleError;

        const V5: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const V4: &str =
            "GEOM_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nLegacy";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{V5}{V4}").into_bytes();
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original.clone()), Vec::new());
        let before = document.scene_bytes().unwrap();

        for (scale, expected) in [
            ([0.0, 1.0, 1.0], ScaleError::NonPositive),
            ([-1.0, 1.0, 1.0], ScaleError::NonPositive),
            ([f32::NAN, 1.0, 1.0], ScaleError::NonFinite),
            ([1.0, f32::INFINITY, 1.0], ScaleError::NonFinite),
        ] {
            let error = document.scale_object(0, scale).unwrap_err();
            assert_eq!(error.downcast_ref::<ScaleError>(), Some(&expected));
            assert_eq!(document.revision(), 0);
            assert!(!document.can_undo());
            assert!(!document.can_redo());
            assert_eq!(
                document.objects[0].placement().scale.multiplier(),
                glam::Vec3::splat(0.615)
            );
            assert_eq!(document.scene_bytes().unwrap(), before);
            assert!(!document.has_unsaved_changes());
        }

        let error = document.scale_object(1, [2.0, 1.0, 0.5]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::AnisotropicUniform)
        );
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert_eq!(document.scene_bytes().unwrap(), before);

        let changed = document.scale_object(1, [2.0, 2.0, 2.0]).unwrap();
        assert!(changed.changed);
        assert_eq!(changed.revision, 1);
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::splat(2.0)
        );
    }

    #[test]
    fn scaling_a_crp_world_article_rejects_without_side_effects() {
        use crate::objects::ScaleError;

        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "World")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].source = MeshKey::Crp(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        let before = snap_state(&document);

        // An unchanged multiplier must not bypass the unsupported-target
        // check for a CRP world article.
        for scale in [[1.0, 1.0, 1.0], [2.0, 2.0, 2.0]] {
            let error = document.scale_object(0, scale).unwrap_err();
            assert_eq!(
                error.downcast_ref::<ScaleError>(),
                Some(&ScaleError::Unsupported)
            );
            assert_eq!(snap_state(&document), before);
        }
    }

    #[test]
    fn cloned_group_shares_assets_keeps_transforms_and_replays_identically() {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const SECOND: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 50 25\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            &original,
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original.clone()), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.selected_object_id = Some(0);
        let originals: Vec<_> = (0..2)
            .map(|id| {
                let object = document.object(id).unwrap();
                (
                    object.id,
                    object.source,
                    object.placement(),
                    object.model_group,
                )
            })
            .collect();
        let asset_count = document.assets().len();
        let import_count = document.imports().len();
        assert!(!document.has_unsaved_changes());

        let clone = document.duplicate_object(0, [5.0, 0.0, -2.0]).unwrap();
        assert!(clone.changed);
        assert_eq!(clone.revision, 1);
        assert_eq!(clone.object_ids, [2, 3]);
        assert_eq!(document.assets().len(), asset_count);
        assert_eq!(document.imports().len(), import_count);
        assert_eq!(document.selected_object_id, Some(0));
        for (index, (_, source, placement, _)) in originals.iter().enumerate() {
            let object = document.object(clone.object_ids[index]).unwrap();
            assert_eq!(object.source, *source);
            assert_eq!(object.model_group, Some(2));
            assert_eq!(
                object.transform.position,
                [
                    placement.transform.position[0] + 5.0,
                    placement.transform.position[1],
                    placement.transform.position[2] - 2.0,
                ]
            );
            assert_eq!(
                object.transform.rotation_degrees,
                placement.transform.rotation_degrees
            );
            assert_eq!(object.placement().scale, placement.scale);
        }
        for (id, source, placement, group) in &originals {
            let object = document.object(*id).unwrap();
            assert_eq!(object.source, *source);
            assert_eq!(object.placement(), *placement);
            assert_eq!(object.model_group, *group);
        }
        assert!(document.has_unsaved_changes());

        let cloned_bytes = document.scene_bytes().unwrap();
        let parsed = Scene::parse(std::str::from_utf8(&cloned_bytes).unwrap()).unwrap();
        let geoms: Vec<_> = parsed
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Geom)
            .collect();
        assert_eq!(geoms.len(), 4);
        for index in 0..2 {
            assert_eq!(
                geoms[index + 2].position,
                [
                    geoms[index].position[0] + 5.0,
                    geoms[index].position[1],
                    geoms[index].position[2] - 2.0,
                ]
            );
            assert_eq!(geoms[index + 2].orientation, geoms[index].orientation);
            assert_eq!(geoms[index + 2].params[0][7..], geoms[index].params[0][7..]);
        }

        document
            .edit_object(2, ObjectEdit::Rotate([0.0, 90.0, 0.0]))
            .unwrap();
        assert_eq!(
            document.object(2).unwrap().transform.rotation_degrees,
            [0.0, 90.0, 0.0]
        );
        assert_eq!(
            document.object(3).unwrap().transform.rotation_degrees,
            [0.0, 90.0, 0.0]
        );
        assert_eq!(
            document.object(0).unwrap().transform.rotation_degrees,
            [0.0; 3]
        );
        assert_eq!(
            document.object(3).unwrap().placement().scale,
            originals[1].2.scale
        );
        document.undo();

        let cloned_placements: Vec<_> = clone
            .object_ids
            .iter()
            .map(|&id| document.object(id).unwrap().placement())
            .collect();
        document.undo();
        assert!(document.object(2).is_none());
        for (id, _, placement, _) in &originals {
            assert_eq!(document.object(*id).unwrap().placement(), *placement);
        }
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.scene_bytes().unwrap(), original);

        document.redo();
        for (index, &id) in clone.object_ids.iter().enumerate() {
            let object = document.object(id).unwrap();
            assert_eq!(object.id, id);
            assert_eq!(object.placement(), cloned_placements[index]);
            assert_eq!(object.model_group, Some(2));
        }
        for (id, _, placement, _) in &originals {
            assert_eq!(document.object(*id).unwrap().placement(), *placement);
        }
        assert!(document.has_unsaved_changes());
        assert_eq!(document.scene_bytes().unwrap(), cloned_bytes);
        assert_eq!(fs::read(&scene).unwrap(), original);
    }

    #[test]
    fn clone_tombstones_cannot_collide_with_a_fresh_object_in_the_undone_window() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Left"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 10.0, 0.0], "Right"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(1);
        document.assets.push(LibraryAsset {
            tag: SNAP_TAG,
            name: "Snap asset".into(),
            fourcc: "SNAP".into(),
        });

        let clone = document.duplicate_object(0, [5.0, 0.0, -2.0]).unwrap();
        assert_eq!(clone.object_ids, [2, 3]);
        assert_eq!(clone.model_group, Some(2));
        assert_eq!(document.revision(), 1);
        let clone_placements: Vec<_> = clone
            .object_ids
            .iter()
            .map(|&id| document.object(id).unwrap().placement())
            .collect();

        // Undo keeps the clone records as tombstones for redo.
        document.undo();
        assert_eq!(document.revision(), 2);
        assert!(document.can_redo());
        for &id in &clone.object_ids {
            assert!(document.object(id).is_none());
            assert!(document.objects[id].deleted);
        }

        // A fresh object created in the undone window must allocate IDs past
        // every tombstone, so undo/redo can never address the wrong record.
        let fresh_id = {
            let fresh = document
                .create_object(SNAP_TAG, [0.0, 2.0, 0.0], [0.0; 3])
                .unwrap();
            fresh.object.unwrap().id
        };
        assert_eq!(fresh_id, 4);
        assert!(fresh_id > *clone.object_ids.iter().max().unwrap());
        assert_eq!(document.revision(), 3);
        assert!(!document.can_redo());
        assert_eq!(document.selected_object_id, Some(1));
        for &id in &clone.object_ids {
            assert!(document.object(id).is_none());
            assert!(document.objects[id].deleted);
        }
        assert!(document.object(fresh_id).is_some());

        // Creating a new history branch discards the pending clone redo.
        document.redo();
        assert_eq!(document.revision(), 3);
        assert!(document.object(fresh_id).is_some());
        for &id in &clone.object_ids {
            assert!(document.object(id).is_none());
        }

        document.undo();
        assert_eq!(document.revision(), 4);
        assert!(document.object(fresh_id).is_none());
        for &id in &clone.object_ids {
            assert!(document.object(id).is_none());
        }
        document.redo();
        assert_eq!(document.revision(), 5);
        assert!(document.object(fresh_id).is_some());
        for &id in &clone.object_ids {
            assert!(document.object(id).is_none());
        }

        let ids: Vec<_> = document.objects.iter().map(|object| object.id).collect();
        assert_eq!(ids, [0, 1, 2, 3, 4]);
        assert_eq!(document.selected_object_id, Some(1));
        for (index, id) in clone.object_ids.iter().enumerate() {
            assert!(document.objects[*id].deleted);
            assert_eq!(document.objects[*id].id, *id);
            assert_eq!(document.objects[*id].placement(), clone_placements[index]);
        }
    }

    #[test]
    fn group_history_restores_each_members_scale_and_transform() {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const SECOND: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 50 25\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let originals: Vec<_> = (0..2)
            .map(|id| document.object(id).unwrap().placement())
            .collect();
        assert_eq!(originals[0].scale.multiplier(), glam::Vec3::splat(0.615));
        assert_eq!(
            originals[1].scale.multiplier(),
            glam::Vec3::new(1.0, 0.5, 0.25)
        );

        document
            .edit_object(0, ObjectEdit::Move([4.0, 2.0, 3.0]))
            .unwrap();
        for (id, original) in originals.iter().enumerate() {
            assert_eq!(
                document.object(id).unwrap().transform.position,
                [4.0, 2.0, 3.0]
            );
            assert_eq!(
                document.object(id).unwrap().placement().scale,
                original.scale
            );
        }
        document.undo();
        for (id, original) in originals.iter().enumerate() {
            assert_eq!(document.object(id).unwrap().placement(), *original);
        }
        document.redo();
        for (id, original) in originals.iter().enumerate() {
            assert_eq!(
                document.object(id).unwrap().transform.position,
                [4.0, 2.0, 3.0]
            );
            assert_eq!(
                document.object(id).unwrap().placement().scale,
                original.scale
            );
        }

        document.scale_object(0, [2.0, 2.0, 2.0]).unwrap();
        for id in 0..originals.len() {
            assert_eq!(
                document.object(id).unwrap().placement().scale.multiplier(),
                glam::Vec3::splat(2.0)
            );
        }
        document.undo();
        for (id, original) in originals.iter().enumerate() {
            assert_eq!(
                document.object(id).unwrap().placement().scale,
                original.scale
            );
        }
        document.redo();
        for id in 0..originals.len() {
            assert_eq!(
                document.object(id).unwrap().placement().scale.multiplier(),
                glam::Vec3::splat(2.0)
            );
        }
    }

    #[test]
    fn failed_group_clone_leaves_document_history_selection_and_dirty_state_untouched() {
        use crate::objects::ScaleError;

        const FIRST: &str = "GEOM_ELEMENT 4\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nFirst\r\n";
        const SECOND: &str = "GEOM_ELEMENT 4\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.selected_object_id = Some(1);
        let scene_before = document.scene_bytes().unwrap();
        assert!(!document.has_unsaved_changes());

        for offset in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, f32::NEG_INFINITY],
        ] {
            assert!(document.duplicate_object(0, offset).is_err());
            assert_eq!(document.revision(), 0);
            assert!(!document.can_undo());
            assert!(!document.can_redo());
            assert_eq!(document.selected_object_id, Some(1));
            assert!(!document.has_unsaved_changes());
            assert_eq!(document.objects.len(), 2);
            assert_eq!(document.scene_bytes().unwrap(), scene_before);
        }

        let placement = document.objects[1].placement();
        document.objects[1].set_placement(ObjectTransform {
            scale: ObjectScale::from_multiplier(glam::Vec3::new(2.0, 1.0, 0.5)).unwrap(),
            ..placement
        });
        let dirty = document.has_unsaved_changes();
        let placements: Vec<_> = document
            .objects
            .iter()
            .map(|object| (object.id, object.deleted, object.placement()))
            .collect();
        let error = document.duplicate_object(0, [0.0; 3]).unwrap_err();
        assert_eq!(
            error.downcast_ref::<ScaleError>(),
            Some(&ScaleError::LegacyCreatedAnisotropic)
        );
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert!(!document.can_redo());
        assert_eq!(document.selected_object_id, Some(1));
        assert_eq!(document.has_unsaved_changes(), dirty);
        assert_eq!(document.objects.len(), 2);
        assert_eq!(
            document
                .objects
                .iter()
                .map(|object| (object.id, object.deleted, object.placement()))
                .collect::<Vec<_>>(),
            placements
        );
    }

    #[test]
    fn snapping_uses_the_highest_stacked_drivable_patch_and_replays_as_one_edit() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Raised")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = document.object(0).unwrap().placement();
        let grid = ground_grid(&[(0.0, 0, 1, 3), (2.5, 1, 4, 3), (5.0, 2, 0, 0x20)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(result.object_ids, [0]);
        assert_eq!(result.contact_height, 2.5);
        assert_eq!(result.surface_type, 3);
        assert_eq!((result.article_id, result.primitive_id), (Some(1), Some(4)));
        assert_eq!(result.placements.len(), 1);
        assert_eq!(result.placements[0].object_id, 0);
        assert!((result.placements[0].position[1] - 2.5).abs() < 1e-4);
        let object = document.object(0).unwrap();
        assert_eq!(object.transform.position[0], before.transform.position[0]);
        assert!((object.transform.position[1] - 2.5).abs() < 1e-4);
        assert_eq!(object.transform.position[2], before.transform.position[2]);
        assert_eq!(
            object.transform.rotation_degrees,
            before.transform.rotation_degrees
        );
        assert_eq!(object.placement().scale, before.scale);

        document.undo();
        assert_eq!(document.object(0).unwrap().placement(), before);
        assert_eq!(document.revision(), 2);
        document.redo();
        assert!((document.object(0).unwrap().transform.position[1] - 2.5).abs() < 1e-4);
        assert_eq!(document.revision(), 3);

        let unchanged = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!unchanged.changed);
        assert_eq!(unchanged.revision, 3);
    }

    #[test]
    fn a_batch_move_supersedes_a_snap_only_when_it_changes_y() {
        let source = tempfile::tempdir().unwrap();
        let mut document = active_snap_fixture(source.path(), 4.0);
        document.snap_object_to_active_ground(0).unwrap();
        assert!(document.has_pending_staged_object_edits());

        let [x, y, z] = document.object(0).unwrap().transform.position;
        let mut working = document.working_state();
        working
            .edit_object(0, ObjectEdit::Move([x + 1.0, y, z]))
            .unwrap();
        working.finish().commit(&mut document);
        assert!(document.has_pending_staged_object_edits());

        let mut working = document.working_state();
        working
            .edit_object(0, ObjectEdit::Move([x + 1.0, y + 1.0, z]))
            .unwrap();
        working.finish().commit(&mut document);
        assert!(!document.has_pending_staged_object_edits());
        document.undo();
        assert!(document.has_pending_staged_object_edits());
        document.redo();
        assert!(!document.has_pending_staged_object_edits());
    }

    #[test]
    fn active_repeated_snap_stays_on_external_ground_instead_of_its_own_deck() {
        let source = tempfile::tempdir().unwrap();
        let mut document = active_snap_fixture(source.path(), 4.0);
        let external_before = document.object(2).unwrap().placement();
        let before = snap_state(&document);

        // The external placement's deck is at 2 m, the world ground at 1 m and
        // the target's own deck at 0 m. The external surface wins the first
        // snap; the target's own deck is excluded because the next revision
        // moves it.
        let first = document.snap_object_to_active_ground(0).unwrap();
        assert!(first.changed);
        assert_eq!(first.revision, 1);
        assert_eq!(first.object_ids, [0, 1]);
        assert_eq!(first.contact_height, 2.0);
        assert_eq!((first.article_id, first.primitive_id), (Some(1), Some(1)));
        for (id, x) in [(0, 0.0), (1, 4.0)] {
            let placement = document.object(id).unwrap().transform.position;
            assert_eq!([placement[0], placement[2]], [x, 0.0]);
            assert!((placement[1] - 12.0).abs() < 1e-4, "{placement:?}");
        }
        assert_eq!(document.object(2).unwrap().placement(), external_before);

        // Without excluding the group's own deck, this request would select
        // the deck at 10 m and move the group again.
        let after_first = snap_state(&document);
        let second = document.snap_object_to_active_ground(0).unwrap();
        assert!(!second.changed, "{second:?}");
        assert_eq!(second.revision, 1);
        assert_eq!(snap_state(&document), after_first);

        document.undo();
        assert_eq!(document.object(0).unwrap().placement(), before.members[0].3);
        assert_eq!(document.object(1).unwrap().placement(), before.members[1].3);
    }

    #[test]
    fn active_repeated_snap_does_not_climb_the_groups_own_raised_deck() {
        let source = tempfile::tempdir().unwrap();
        // The external deck is below the 1 m world ground, so the first snap
        // contacts the world and leaves the group's own deck at 9 m. A second
        // request must stay on the world ground instead of selecting that own
        // deck at the new height.
        let mut document = active_snap_fixture(source.path(), 2.0);
        let before = snap_state(&document);
        let first = document.snap_object_to_active_ground(0).unwrap();
        assert!(first.changed, "{first:?}");
        assert_eq!(first.revision, 1);
        assert_eq!(first.contact_height, 1.0);
        assert_eq!(first.article_id, Some(0));
        for (id, x) in [(0, 0.0), (1, 4.0)] {
            let placement = document.object(id).unwrap().transform.position;
            assert_eq!([placement[0], placement[2]], [x, 0.0]);
            assert!((placement[1] - 11.0).abs() < 1e-4, "{placement:?}");
        }

        let after_first = snap_state(&document);
        let second = document.snap_object_to_active_ground(0).unwrap();
        assert!(!second.changed, "{second:?}");
        assert_eq!(second.revision, 1);
        assert_eq!(snap_state(&document), after_first);

        document.undo();
        assert_eq!(document.object(0).unwrap().placement(), before.members[0].3);
        assert_eq!(document.object(1).unwrap().placement(), before.members[1].3);
    }

    #[test]
    fn scale_preserves_each_members_own_pivot_and_rotation() {
        const TARGET: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n0 1 0 -1 0 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const PEER: &str = "GEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 50 25\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{TARGET}{PEER}").into_bytes();
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original), Vec::new());
        document
            .edit_object(0, ObjectEdit::Rotate([0.0, 90.0, 0.0]))
            .unwrap();
        document
            .edit_object(1, ObjectEdit::Rotate([0.0, -45.0, 0.0]))
            .unwrap();
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let target = document.objects[0].placement();
        let peer = document.objects[1].placement();
        assert_eq!(peer.transform.position[0], 4.0);
        assert_ne!(
            peer.transform.rotation_degrees,
            target.transform.rotation_degrees
        );

        let result = document.scale_object(0, [2.0, 1.0, 0.5]).unwrap();
        assert!(result.changed);
        assert_eq!(result.object_ids, [0, 1]);
        assert_eq!(document.objects[0].placement().transform, target.transform);
        assert_eq!(document.objects[1].placement().transform, peer.transform);
        assert_eq!(
            document.objects[0].placement().scale.multiplier(),
            glam::Vec3::new(2.0, 1.0, 0.5)
        );
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::new(2.0, 1.0, 0.5)
        );
    }

    #[test]
    fn scale_noop_requires_every_group_member_at_the_requested_scale() {
        const TARGET: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 100 100\r\nFirst\r\n";
        const PEER: &str = "GEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 100 100\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{TARGET}{PEER}").into_bytes();
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let target = document.objects[0].placement();
        document.objects[0].set_placement(ObjectTransform {
            scale: ObjectScale::from_multiplier(glam::Vec3::splat(2.0)).unwrap(),
            ..target
        });
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::ONE
        );

        // The addressed member already stores the requested scale, but its
        // peer does not, so the call must edit the group.
        let result = document.scale_object(0, [2.0, 2.0, 2.0]).unwrap();
        assert!(result.changed);
        assert_eq!(
            document.objects[1].placement().scale.multiplier(),
            glam::Vec3::splat(2.0)
        );
        let revision = document.revision();

        let unchanged = document.scale_object(0, [2.0, 2.0, 2.0]).unwrap();
        assert!(!unchanged.changed);
        assert_eq!(unchanged.revision, revision);
    }

    #[test]
    fn undoing_a_clone_after_an_in_place_save_stays_clean() {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 100 100\r\nFirst\r\n";
        const SECOND: &str = "GEOM_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100 100 100\r\nSecond\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            &original,
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(&original, &mut objects).unwrap();
        document.load_objects(objects, Some(original), Vec::new());
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);

        document
            .edit_object(0, ObjectEdit::Move([7.0, 8.0, 9.0]))
            .unwrap();
        assert_eq!(document.save_changes().saved, [scene.as_path()]);
        assert!(!document.has_unsaved_changes());

        let clone = document.duplicate_object(0, [5.0, 0.0, -2.0]).unwrap();
        document.undo();
        for &id in &clone.object_ids {
            assert!(document.objects[id].deleted);
        }
        // The live scene is byte-identical to the saved one; trailing clone
        // tombstones must not report a dirty document.
        assert!(!document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.saved.is_empty());
        assert!(report.failed.is_empty());

        document.assets.push(LibraryAsset {
            tag: SNAP_TAG,
            name: "Snap asset".into(),
            fourcc: "SNAP".into(),
        });
        let fresh = document
            .create_object(SNAP_TAG, [0.0, 2.0, 0.0], [0.0; 3])
            .unwrap();
        let fresh_id = fresh.object.unwrap().id;
        assert_eq!(fresh_id, 4);
        assert!(fresh_id > *clone.object_ids.iter().max().unwrap());
        assert!(document.has_unsaved_changes());
        for &id in &clone.object_ids {
            assert!(document.objects[id].deleted);
        }
    }

    #[test]
    fn snapping_rejects_a_missing_surface_or_drawable_bounds_without_history() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Raised")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = document.object(0).unwrap().placement();
        let empty = TriangleGrid::build(Vec::new(), 5.0);
        let error = document.snap_object_to_ground(0, &empty).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::NoSurface)
        );
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert_eq!(document.object(0).unwrap().placement(), before);

        let mut bounds = snap_document_with_crp(source.path(), &scene, Vec::new());
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);
        let error = bounds.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::NoBounds)
        );
        assert_eq!(bounds.revision(), 0);
        assert!(!bounds.can_undo());
    }

    #[test]
    fn an_out_of_range_pivot_rejects_before_a_missing_surface() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, -257.0, 0.0], "Below")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = snap_state(&document);
        // The only patch is above the pivot, so the collision query alone would
        // report NoSurface. The pivot range is validated first, so the
        // unsupported configuration takes precedence and nothing changes.
        let grid = ground_grid(&[(0.0, 1, 4, 3)]);

        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn an_out_of_range_current_peer_bound_rejects_before_a_missing_surface() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 249.0, 0.0], "Selected"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 249.0, 0.0], "High"),
        ]);
        // Both drawable lower bounds are above their pivots. The selected
        // member's bound is exactly 256; the peer's scaled bound is 257.
        let vertices = [[0.0, 7.0, 0.0], [1.0, 7.0, 0.0], [0.0, 7.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let peer = document.objects[1].placement();
        document.objects[1].set_placement(ObjectTransform {
            scale: ObjectScale::from_multiplier(glam::Vec3::new(1.0, 8.0 / 7.0, 1.0)).unwrap(),
            ..peer
        });
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        // Keep a real undo entry so failure must preserve existing history.
        document
            .edit_object(0, ObjectEdit::Move([0.0, 249.0, 1.0]))
            .unwrap();
        assert_eq!(document.objects[0].placement().transform.position[1], 249.0);
        assert_eq!(document.objects[1].placement().transform.position[1], 249.0);
        assert_eq!(model_lowest_y(&document, &[0], &vertices), 256.0);
        assert_eq!(model_lowest_y(&document, &[1], &vertices), 257.0);
        let before = snap_state(&document);
        // The empty grid has no patch at or below the pivot, so a collision
        // query would report NoSurface. The current peer bound is checked
        // first and rejects the whole group as unsupported.
        let empty = TriangleGrid::build(Vec::new(), 5.0);

        let error = document.snap_object_to_ground(0, &empty).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn snapping_grounds_the_lowest_rotated_group_vertex() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 0 1 0 -1 0", [10.0, 10.0, 10.0], "Rotated"),
            ("1 0 0 0 1 0 0 0 1", [10.0, 10.0, 10.0], "Upright"),
        ]);
        let vertices = [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let before = [
            document.objects[0].placement(),
            document.objects[1].placement(),
        ];
        let before_lowest = model_lowest_y(&document, &[0, 1], &vertices);
        assert!((before_lowest - 9.0).abs() < 1e-4, "{before_lowest}");
        let grid = ground_grid(&[(2.0, 3, 7, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        let offset = 2.0 - before_lowest;
        assert!(result.changed);
        assert_eq!(result.object_ids, [0, 1]);
        assert_eq!(result.revision, 1);
        assert_eq!(result.contact_height, 2.0);
        assert_eq!((result.article_id, result.primitive_id), (Some(3), Some(7)));
        assert_eq!(result.placements.len(), 2);
        for (index, id) in [0, 1].into_iter().enumerate() {
            let placement = document.object(id).unwrap().placement();
            assert_eq!(
                placement.transform.position[0],
                before[index].transform.position[0]
            );
            assert_eq!(
                placement.transform.position[2],
                before[index].transform.position[2]
            );
            assert!(
                (placement.transform.position[1] - (before[index].transform.position[1] + offset))
                    .abs()
                    < 1e-4
            );
            assert_eq!(
                placement.transform.rotation_degrees,
                before[index].transform.rotation_degrees
            );
            assert_eq!(placement.scale, before[index].scale);
        }
        // The rotated member's bottom, not the record pivot, defines the contact.
        assert!((document.object(0).unwrap().transform.position[1] - 3.0).abs() < 1e-4);
        assert!((model_lowest_y(&document, &[0, 1], &vertices) - 2.0).abs() < 1e-4);

        document.undo();
        for (id, placement) in before.iter().enumerate() {
            assert_eq!(document.object(id).unwrap().placement(), *placement);
        }
        document.redo();
        assert!((model_lowest_y(&document, &[0, 1], &vertices) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn snapping_an_object_already_on_the_ground_reports_unchanged_without_history() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 2.5, 0.0], "Rested")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = document.object(0).unwrap().placement();
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, 0);
        assert_eq!(result.contact_height, 2.5);
        assert_eq!(document.object(0).unwrap().placement(), before);
        assert!(!document.can_undo());
        assert!(!document.can_redo());
    }

    #[test]
    fn snapping_twice_with_non_exact_decimals_keeps_the_contact() {
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        // 2.49 is not binary exact; the first snap must still leave the pivot
        // exactly on the stored patch height so the repeated snap keeps the
        // contact without creating another edit. 2.5 is the exact control.
        for height in [2.5, 2.49] {
            let source = tempfile::tempdir().unwrap();
            let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 17.63, 0.0], "Decimal")]);
            let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
            let grid = ground_grid(&[(height, 1, 4, 3)]);

            let first = document.snap_object_to_ground(0, &grid).unwrap();
            assert!(first.changed);
            assert_eq!(first.revision, 1);
            assert_eq!(first.contact_height, height);
            let snapped = document.object(0).unwrap().transform.position[1];
            assert!((snapped - height).abs() < 1e-4, "{snapped}");
            let history = document.undo.len();

            let second = document.snap_object_to_ground(0, &grid).unwrap();
            assert!(!second.changed);
            assert_eq!(second.revision, 1);
            assert_eq!(second.contact_height, height);
            assert_eq!(document.undo.len(), history);
            assert_eq!(document.object(0).unwrap().transform.position[1], snapped);

            document.undo();
            assert_eq!(document.object(0).unwrap().transform.position[1], 17.63);
            assert!(!document.can_undo());
        }
    }

    #[test]
    fn repeated_snapping_does_not_fall_through_stacked_surfaces() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 17.63, 0.0], "Decimal")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        // The non-exact upper height must stay selected exactly, so the
        // repeated snap does not fall through to the lower patch.
        let grid = ground_grid(&[(0.0, 0, 1, 3), (2.49, 1, 4, 3)]);

        let first = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(first.changed);
        assert_eq!(first.contact_height, 2.49);
        let snapped = document.object(0).unwrap().transform.position[1];
        let revision = document.revision();
        let history = document.undo.len();

        let second = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!second.changed);
        assert_eq!(second.revision, revision);
        assert_eq!(second.contact_height, 2.49);
        assert_eq!((second.article_id, second.primitive_id), (Some(1), Some(4)));
        assert_eq!(document.undo.len(), history);
        assert_eq!(document.object(0).unwrap().transform.position[1], snapped);
        assert!((snapped - 2.49).abs() < 1e-4, "{snapped}");
    }

    #[test]
    fn snapping_skips_ground_above_the_pivot_and_reports_the_lower_surface() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 2.5, 0.0], "Rested")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        // The upper patch is 5e-5 m above the pivot. Above is above however
        // close it is, so no fixed above-pivot tolerance may select it.
        let grid = ground_grid(&[(2.49, 1, 4, 3), (2.50005, 2, 0, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(result.contact_height, 2.49);
        assert_eq!((result.article_id, result.primitive_id), (Some(1), Some(4)));
        let position = document.object(0).unwrap().transform.position;
        assert_eq!(position[1], 2.49);
        assert!(position[1] < 2.5);
    }

    #[test]
    fn resnapping_an_exact_contact_keeps_the_patch_without_an_edit() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 2.51, 0.0], "Near")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        // 2.49 is not binary exact, so the first snap must land the pivot on
        // the exact patch height for the strict at-or-below filter to include
        // it on the repeated snap.
        let grid = ground_grid(&[(2.49, 1, 4, 3)]);

        let first = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(first.changed);
        assert_eq!(first.revision, 1);
        assert_eq!(first.contact_height, 2.49);
        let snapped = document.object(0).unwrap().transform.position[1];
        assert_eq!(snapped, 2.49);
        let history = document.undo.len();

        let second = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!second.changed);
        assert_eq!(second.revision, 1);
        assert_eq!(second.contact_height, 2.49);
        assert_eq!(document.undo.len(), history);
        assert_eq!(document.object(0).unwrap().transform.position[1], snapped);
    }

    #[test]
    fn a_far_group_rejects_out_of_range_coordinates_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 8192.0, 0.0], "Left"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 8192.0, 0.0], "Right"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        // Keep a real undo entry so failure must preserve existing history.
        document
            .edit_object(0, ObjectEdit::Move([0.0, 8192.0, 1.0]))
            .unwrap();
        let before = snap_state(&document);
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        // Both member pivots and the drawable lower bound are 8192 metres,
        // beyond the inclusive 256-metre support range. Reject before any
        // offset, contact or history analysis instead of approximating.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert!(error.to_string().contains("f32"));
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_far_group_rejects_an_out_of_range_member_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 2e38, 0.0], "Pivot"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 10.0, 0.0], "Bottom"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        // Keep a real undo entry before grouping: group edits copy the target
        // transform to every member and would align the far-apart fixture.
        document
            .edit_object(0, ObjectEdit::Move([0.0, 2e38, 1.0]))
            .unwrap();
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        let before = snap_state(&document);
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        // The target member at 2e38 is out of range even though its peer and
        // the requested offset would otherwise be representable.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_far_group_rejects_an_out_of_range_peer_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Selected"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 2e38, 0.0], "High"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        // Keep a real undo entry before grouping: group edits copy the target
        // transform to every member and would align the far-apart fixture.
        document
            .edit_object(0, ObjectEdit::Move([0.0, 10.0, 1.0]))
            .unwrap();
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        document.set_objects_mode(true);
        document.selected_object_id = Some(0);
        let before = snap_state(&document);
        let bottom = model_lowest_y(&document, &[0, 1], &vertices);
        assert_eq!(bottom, 10.0);
        assert!((bottom - 2.5).abs() > SNAP_EPSILON);
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        // Every current member pivot is range-checked, so the high peer at
        // 2e38 rejects the whole group before the common offset is considered.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        // snap_state covers placements, selection, revision and both histories.
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn an_out_of_range_proposed_member_bound_rejects_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 249.0, 0.0], "Low"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 249.0, 0.0], "High"),
        ]);
        // Both members use the same flat drawable patch seven metres below
        // their pivots. The first member scales it to eight metres below; the
        // second rotates it to seven metres above. Their current drawable
        // bottoms are therefore 241 and 256, both inside the inclusive range.
        let vertices = [[0.0, -7.0, 0.0], [1.0, -7.0, 0.0], [0.0, -7.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let low = document.objects[0].placement();
        document.objects[0].set_placement(ObjectTransform {
            scale: ObjectScale::from_multiplier(glam::Vec3::new(1.0, 8.0 / 7.0, 1.0)).unwrap(),
            ..low
        });
        let mut high = document.objects[1].placement();
        high.transform.rotation_degrees = [180.0, 0.0, 0.0];
        document.objects[1].set_placement(high);
        assert_eq!(model_lowest_y(&document, &[0], &vertices), 241.0);
        assert_eq!(model_lowest_y(&document, &[1], &vertices), 256.0);
        let before = snap_state(&document);
        let grid = ground_grid(&[(242.0, 1, 4, 3)]);

        // The common +1 translation would put the second member's drawable
        // bottom at 257, outside the range, even though the group minimum 242
        // is valid. Reject before commit and keep an immediate resnap a
        // failure rather than an unchanged result.
        for _ in 0..2 {
            let error = document.snap_object_to_ground(0, &grid).unwrap_err();
            assert_eq!(
                error.downcast_ref::<SnapError>(),
                Some(&SnapError::UnsupportedNumericalConfiguration)
            );
            assert_eq!(snap_state(&document), before);
        }
    }

    #[test]
    fn a_group_at_1040_metres_rejects_before_rigidity_checks() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 1040.0, 0.0], "Reported"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 1040.0, 0.0], "Peer"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let before = snap_state(&document);
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        // The previously reported 1040-metre member-drift fixture is now out
        // of range: reject before offset rounding or either rigidity check can
        // run, and leave all placements and history intact.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_buried_group_rejects_an_unrepresentable_proposed_contact_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 16.0, 0.0], "Buried")]);
        // This local vertex is a quarter ULP below the 16-metre pivot, so the
        // current drawable bottom rounds back to 16 metres. Every current and
        // proposed coordinate stays inside the support range.
        let vertices = [
            [0.0, -2f32.powi(-21), 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        assert_eq!(model_lowest_y(&document, &[0], &vertices), 16.0);
        let before = snap_state(&document);
        let contact = 2.5 - 2f32.powi(-17);
        let grid = ground_grid(&[(contact, 1, 4, 3)]);

        // The rounded offset lands the pivot on the contact, but the proposed
        // placement resolves the local vertex two ULPs below it. That tiny
        // burial passes an absolute epsilon yet is below the patch, so the dry
        // run must reject before commit instead of pinning the object under it.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_far_lost_pivot_relative_offset_rejects_out_of_range_coordinates_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 8192.0, 0.0], "Nonflat")]);
        // The shape is 0.0002 tall below its pivot, but at 8192 that offset
        // quantizes away in the drawable world bounds.
        let vertices = [[0.0, -0.0002, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        assert_eq!(model_lowest_y(&document, &[0], &vertices), 8192.0);
        let before = snap_state(&document);
        let grid = ground_grid(&[(-0.0002, 1, 4, 3)]);

        // The pivot and bounds exceed the supported range, so the lost
        // pivot-relative offset case is rejected by the range guard.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_finite_overflow_group_rejects_out_of_range_coordinates_atomically() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 2e38, 0.0], "High"),
            ("1 0 0 0 1 0 0 0 1", [4.0, -2e38, 0.0], "Low"),
        ]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let before = snap_state(&document);
        let grid = ground_grid(&[(-2e38, 1, 4, 3)]);

        // Even an already-resting extreme is outside the supported range, so
        // it rejects instead of reporting unchanged.
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn resnapping_from_a_far_pivot_rejects_out_of_range_coordinates() {
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        for patches in [&[(2.5, 1, 4, 3)][..], &[(0.0, 0, 1, 3), (2.5, 1, 4, 3)][..]] {
            let source = tempfile::tempdir().unwrap();
            let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 8192.0, 0.0], "Far")]);
            let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
            let before = document.object(0).unwrap().placement();
            let grid = ground_grid(patches);

            // 8192 metres is outside the inclusive support range, so neither a
            // first snap nor a resnap may approximate a contact.
            let error = document.snap_object_to_ground(0, &grid).unwrap_err();
            assert_eq!(
                error.downcast_ref::<SnapError>(),
                Some(&SnapError::UnsupportedNumericalConfiguration)
            );
            assert_eq!(document.revision(), 0);
            assert!(!document.can_undo());
            assert!(!document.can_redo());
            assert_eq!(document.object(0).unwrap().placement(), before);
        }
    }

    #[test]
    fn a_far_single_member_rejects_out_of_range_coordinates_atomically() {
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        // 8192 metres exceeds the support range, so the contact is rejected
        // before the offset's coarse ULP can make it unrepeatable.
        for patches in [
            &[(2.4904, 1, 4, 3)][..],
            &[(0.0, 0, 1, 3), (2.4904, 1, 4, 3)][..],
        ] {
            let source = tempfile::tempdir().unwrap();
            let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 8192.0, 0.0], "Far")]);
            let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
            let before = document.object(0).unwrap().placement();
            let grid = ground_grid(patches);

            let error = document.snap_object_to_ground(0, &grid).unwrap_err();
            assert_eq!(
                error.downcast_ref::<SnapError>(),
                Some(&SnapError::UnsupportedNumericalConfiguration)
            );
            assert_eq!(document.revision(), 0);
            assert!(!document.can_undo());
            assert!(!document.can_redo());
            assert_eq!(document.object(0).unwrap().placement(), before);
        }
    }

    #[test]
    fn snapping_rejects_crp_world_placements_without_side_effects() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "World")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].source = MeshKey::Crp(0);
        let before = document.object(0).unwrap().placement();
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::Unsupported)
        );
        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert!(!document.can_redo());
        assert_eq!(document.object(0).unwrap().placement(), before);
    }

    #[test]
    fn snapping_rejects_stale_or_deleted_ids_without_side_effects() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Gone")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = document.objects[0].placement();
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        let stale = document.snap_object_to_ground(7, &grid).unwrap_err();
        assert!(stale.to_string().contains("Object does not exist"));

        document.objects[0].deleted = true;
        let deleted = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert!(deleted.to_string().contains("Object does not exist"));

        assert_eq!(document.revision(), 0);
        assert!(!document.can_undo());
        assert!(!document.can_redo());
        assert_eq!(document.objects[0].placement(), before);
    }

    #[test]
    fn snapping_keeps_heterogeneous_group_member_scales() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[
            ("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Wide"),
            ("1 0 0 0 1 0 0 0 1", [4.0, 10.0, 0.0], "Tall"),
        ]);
        let vertices = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        document.objects[0].model_group = Some(0);
        document.objects[1].model_group = Some(0);
        let placement = document.objects[1].placement();
        document.objects[1].set_placement(ObjectTransform {
            scale: ObjectScale::from_multiplier(glam::Vec3::new(1.5, 2.0, 0.75)).unwrap(),
            ..placement
        });
        let before = [
            document.objects[0].placement(),
            document.objects[1].placement(),
        ];
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(result.object_ids, [0, 1]);
        assert_eq!(
            result
                .placements
                .iter()
                .map(|placement| placement.scale)
                .collect::<Vec<_>>(),
            [[1.0, 1.0, 1.0], [1.5, 2.0, 0.75]]
        );
        let after = [
            document.objects[0].placement(),
            document.objects[1].placement(),
        ];
        for (index, placement) in after.iter().enumerate() {
            assert_eq!(
                placement.transform.position,
                [
                    before[index].transform.position[0],
                    4.5,
                    before[index].transform.position[2],
                ]
            );
            assert_eq!(
                placement.transform.rotation_degrees,
                before[index].transform.rotation_degrees
            );
            assert_eq!(placement.scale, before[index].scale);
        }
        for placement in &result.placements {
            let object = document.object(placement.object_id).unwrap();
            assert_eq!(object.transform.position, placement.position);
            assert_eq!(
                object.transform.rotation_degrees,
                placement.rotation_degrees
            );
            assert_eq!(
                object.placement().scale.multiplier().to_array(),
                placement.scale
            );
        }
        assert!((model_lowest_y(&document, &[0, 1], &vertices) - 2.5).abs() < 1e-4);

        document.undo();
        assert_eq!(document.objects[0].placement(), before[0]);
        assert_eq!(document.objects[1].placement(), before[1]);

        // Redo replays one rigid group edit: every member keeps its complete
        // snapped placement and its own exact scale.
        document.redo();
        assert_eq!(document.objects[0].placement(), after[0]);
        assert_eq!(document.objects[1].placement(), after[1]);
        assert_eq!(
            document.objects[0].placement().scale,
            ObjectScale::identity()
        );
        assert_eq!(
            document.objects[1].placement().scale,
            ObjectScale::from_multiplier(glam::Vec3::new(1.5, 2.0, 0.75)).unwrap()
        );
        assert_eq!(document.revision(), 3);
    }

    #[test]
    fn snapping_at_the_rest_epsilon_boundary_is_unchanged() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, SNAP_EPSILON, 0.0], "Boundary")]);
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let grid = ground_grid(&[(0.0, 1, 4, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, 0);
        assert_eq!(result.contact_height, 0.0);
        assert_eq!(
            document.object(0).unwrap().transform.position[1],
            SNAP_EPSILON
        );
        assert!(!document.can_undo());

        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[(
            "1 0 0 0 1 0 0 0 1",
            [0.0, 2.0 * SNAP_EPSILON, 0.0],
            "Just above",
        )]);
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(result.changed);
        assert_eq!(result.revision, 1);
        assert_eq!(document.object(0).unwrap().transform.position[1], 0.0);
    }

    #[test]
    fn snapping_accepts_the_inclusive_coordinate_boundary() {
        let vertices = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        // Lower boundary: a changed snap lands the contact and drawable bottom
        // exactly on -256, and the repeated snap is unchanged without history.
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 0.0, 0.0], "Lower")]);
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let grid = ground_grid(&[(-SNAP_COORDINATE_LIMIT, 1, 4, 3)]);

        let first = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(first.changed);
        assert_eq!(first.revision, 1);
        assert_eq!(first.contact_height, -SNAP_COORDINATE_LIMIT);
        assert_eq!(
            document.object(0).unwrap().transform.position[1],
            -SNAP_COORDINATE_LIMIT + 1.0
        );
        assert_eq!(
            model_lowest_y(&document, &[0], &vertices),
            -SNAP_COORDINATE_LIMIT
        );
        let history = document.undo.len();

        let second = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!second.changed);
        assert_eq!(second.revision, 1);
        assert_eq!(second.contact_height, -SNAP_COORDINATE_LIMIT);
        assert_eq!(document.undo.len(), history);

        // Upper boundary: an exactly resting placement is accepted unchanged
        // rather than rejected as out of range.
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[(
            "1 0 0 0 1 0 0 0 1",
            [0.0, SNAP_COORDINATE_LIMIT, 0.0],
            "Upper",
        )]);
        let resting = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let mut document = snap_document(source.path(), &scene, &resting, &[0, 1, 2]);
        let grid = ground_grid(&[(SNAP_COORDINATE_LIMIT, 1, 4, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!result.changed);
        assert_eq!(result.revision, 0);
        assert_eq!(result.contact_height, SNAP_COORDINATE_LIMIT);
        assert_eq!(
            document.object(0).unwrap().transform.position[1],
            SNAP_COORDINATE_LIMIT
        );
        assert!(!document.can_undo());
    }

    #[test]
    fn snapping_rejects_coordinates_just_outside_the_boundary_atomically() {
        // A current pivot just above the limit is rejected even though the
        // contact itself is inside the range.
        let vertices = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[(
            "1 0 0 0 1 0 0 0 1",
            [0.0, SNAP_COORDINATE_LIMIT + 0.0001, 0.0],
            "Pivot",
        )]);
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = snap_state(&document);
        let grid = ground_grid(&[(0.0, 1, 4, 3)]);
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);

        // A contact just below the limit rejects the whole call.
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 0.0, 0.0], "Contact")]);
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = snap_state(&document);
        let grid = ground_grid(&[(-SNAP_COORDINATE_LIMIT - 0.0001, 1, 4, 3)]);
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);

        // A current drawable bottom just below the limit rejects even though
        // the pivot and contact are inside the range.
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 0.0, 0.0], "Bounds")]);
        let deep = [
            [0.0, -SNAP_COORDINATE_LIMIT - 0.0001, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let mut document = snap_document(source.path(), &scene, &deep, &[0, 1, 2]);
        let before = snap_state(&document);
        let grid = ground_grid(&[(-200.0, 1, 4, 3)]);
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);

        // A proposed pivot just above the limit rejects before commit: the
        // current pivot is exactly 256, the bottom 255 and the contact 255.5,
        // so the common half-metre offset would propose 256.5.
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[(
            "1 0 0 0 1 0 0 0 1",
            [0.0, SNAP_COORDINATE_LIMIT, 0.0],
            "Proposed",
        )]);
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        let before = snap_state(&document);
        let grid = ground_grid(&[(255.5, 1, 4, 3)]);
        let error = document.snap_object_to_ground(0, &grid).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        assert_eq!(snap_state(&document), before);
    }

    #[test]
    fn a_bottom_below_the_contact_is_corrected_inside_the_rest_epsilon() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 1.0, 0.0], "Slightly buried")]);
        let penetration = 2f32.powi(-15);
        let vertices = [
            [0.0, -1.0 - penetration, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let mut document = snap_document(source.path(), &scene, &vertices, &[0, 1, 2]);
        assert_eq!(model_lowest_y(&document, &[0], &vertices), -penetration);
        assert!(f64::from(penetration) < f64::from(SNAP_EPSILON));
        let grid = ground_grid(&[(0.0, 1, 4, 3)]);

        // The bottom is only 2^-15 below the contact, which an absolute
        // epsilon would call resting. One-sided rest must still correct it.
        let first = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(first.changed);
        assert_eq!(first.revision, 1);
        assert_eq!(
            document.object(0).unwrap().transform.position[1],
            1.0 + penetration
        );
        assert_eq!(model_lowest_y(&document, &[0], &vertices), 0.0);
        let history = document.undo.len();

        let second = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(!second.changed);
        assert_eq!(second.revision, 1);
        assert_eq!(document.undo.len(), history);
        assert_eq!(
            document.object(0).unwrap().transform.position[1],
            1.0 + penetration
        );
    }

    #[test]
    fn realized_member_offset_guard_rejects_a_common_wrong_translation() {
        // Every member moves by the same wrong delta, so all pairwise
        // separations stay exact and only the realized-offset guard objects.
        let before = [0.0, 1.0];
        let after = [0.5, 1.5];
        assert!(ensure_member_separation(&before, &after).is_ok());
        assert!(ensure_realized_member_offset(&before, &after, 0.5).is_ok());
        let error = ensure_realized_member_offset(&before, &after, 0.25).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
    }

    #[test]
    fn member_separation_guard_rejects_independent_drift() {
        // Both realized displacements stay inside SNAP_EPSILON, so only the
        // pairwise separation guard can reject this group.
        let delta = 6.0f32 / 65536.0;
        let before = [0.0, 1.0];
        let after = [delta, 1.0 - delta];
        assert!(ensure_realized_member_offset(&before, &after, 0.0).is_ok());
        let error = ensure_member_separation(&before, &after).unwrap_err();
        assert_eq!(
            error.downcast_ref::<SnapError>(),
            Some(&SnapError::UnsupportedNumericalConfiguration)
        );
        // A true common translation keeps the same separation.
        assert!(ensure_member_separation(&before, &[delta, 1.0 + delta]).is_ok());
    }

    #[test]
    fn snapping_ignores_stray_vertex_positions_outside_drawable_polygons() {
        let source = tempfile::tempdir().unwrap();
        let scene = snap_scene(&[("1 0 0 0 1 0 0 0 1", [0.0, 10.0, 0.0], "Stray")]);
        // The first position belongs to the primitive's vertex window but no
        // complete triangle references it, so it must not define the bounds.
        let vertices = [
            [0.0, -100.0, 0.0],
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        let mut document = snap_document(source.path(), &scene, &vertices, &[1, 2, 3]);
        let before = document.object(0).unwrap().placement();
        let grid = ground_grid(&[(2.5, 1, 4, 3)]);

        let result = document.snap_object_to_ground(0, &grid).unwrap();
        assert!(result.changed);
        assert_eq!(result.contact_height, 2.5);
        let position = document.object(0).unwrap().transform.position;
        assert!((position[1] - 2.5).abs() < 1e-4, "{position:?}");
        assert_eq!(
            (position[0], position[2]),
            (before.transform.position[0], before.transform.position[2])
        );

        document.undo();
        assert_eq!(document.object(0).unwrap().placement(), before);
    }

    #[test]
    fn created_scene_objects_share_history_and_save_without_rewriting_records() {
        const SCENE: &str = "GEOM_ELEMENT 5\r\n1 2 3\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nBanner\r\n";
        let source = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let scene = write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            SCENE.as_bytes(),
        );
        assert!(!document.can_create_objects());
        assert!(
            document
                .creation_unavailable_reason()
                .unwrap()
                .contains("forward scene")
        );
        let mut objects = Vec::new();
        crate::objects::read_scn(SCENE.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(SCENE.as_bytes().to_vec()), Vec::new());
        assert!(!document.can_create_objects());
        document.load_assets(vec![LibraryAsset {
            tag: 1213419078,
            name: "Banner".into(),
            fourcc: "FNSH".into(),
        }]);
        assert!(document.can_create_objects());
        assert!(!document.has_unsaved_changes());

        assert!(
            document
                .create_object(1, [4.0, 5.0, 6.0], [0.0; 3])
                .is_err()
        );
        assert_eq!(document.revision(), 0);
        let created = document
            .create_object(1213419078, [4.0, 5.0, 6.0], [0.0, 90.0, 0.0])
            .unwrap();
        assert_eq!(created.revision, 1);
        let object = created.object.unwrap();
        assert_eq!(object.id, 1);
        assert!(object.created);
        assert_eq!(object.transform.position, [4.0, 5.0, 6.0]);
        assert_eq!(object.transform.rotation_degrees, [0.0, 90.0, 0.0]);
        assert!(document.has_unsaved_changes());

        document.undo();
        assert_eq!(document.revision(), 2);
        assert!(document.object(1).is_none());
        assert!(!document.has_unsaved_changes());
        document.redo();
        assert_eq!(document.revision(), 3);
        assert_eq!(
            document.object(1).unwrap().transform.position,
            [4.0, 5.0, 6.0]
        );

        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved, [scene.as_path()]);
        let saved = std::fs::read_to_string(&scene).unwrap();
        assert!(saved.starts_with(SCENE));
        let parsed = Scene::parse(&saved).unwrap();
        assert_eq!(parsed.elements.len(), 2);
        assert_eq!(parsed.elements[1].position, [4.0, 5.0, 6.0]);
        assert_eq!(parsed.elements[1].version, 5);
        assert_eq!(parsed.elements[1].params[0].len(), 10);
        assert_eq!(
            Scene::param_u32(&parsed.elements[1], 0, 1),
            Some(1213419078)
        );
        assert!(!document.has_unsaved_changes());

        document.undo();
        assert!(document.has_unsaved_changes());
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(std::fs::read(&scene).unwrap(), SCENE.as_bytes());
        document.redo();
        assert_eq!(document.save_changes().saved, [scene.as_path()]);
    }

    #[derive(Debug, PartialEq)]
    struct StateSnapshot {
        cameras: Vec<Position>,
        objects: Vec<(Transform, bool, Option<usize>)>,
        edges: Option<Vec<u8>>,
        gameplay: Vec<u8>,
        route: Option<serde_json::Value>,
        dirty: bool,
        selected: Option<usize>,
        selected_edge: Option<usize>,
    }

    fn state_snapshot(document: &Document) -> StateSnapshot {
        StateSnapshot {
            cameras: document
                .cameras
                .iter()
                .map(|camera| camera.position)
                .collect(),
            objects: document
                .objects
                .iter()
                .map(|object| (object.transform, object.deleted, object.model_group))
                .collect(),
            edges: document
                .edges
                .as_ref()
                .map(|edges| edges.serialize().unwrap()),
            gameplay: document.gameplay_geometry_bytes().unwrap(),
            route: document
                .gameplay
                .route
                .as_deref()
                .map(|route| serde_json::to_value(route).unwrap()),
            dirty: document.has_unsaved_changes(),
            selected: document.selected,
            selected_edge: document.selected_edge,
        }
    }

    fn batch_fixture(root: &Path) -> Document {
        const OBJECTS: &str = "GEOM_ELEMENT 5\r\n10 0 10\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nLinked A\r\n\r\nGEOM_ELEMENT 5\r\n10 0 10\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nLinked B\r\n\r\nGEOM_ELEMENT 5\r\n50 0 50\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nSingleton";
        let mut document = coastal_fixture(root, &[0; nfs_formats::career::TRACK_RECORD_SIZE]);
        let geometry = document.track_geometry.clone();
        let mut objects = Vec::new();
        crate::objects::read_scn(OBJECTS.as_bytes(), &mut objects).unwrap();
        document.load_objects(objects, Some(OBJECTS.as_bytes().to_vec()), geometry);
        document.objects[0].model_group = Some(7);
        document.objects[1].model_group = Some(7);
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for x in [0.0f32, 1.0, 2.0] {
            edg.extend(0x40000010u32.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.files.edg = Some(PathBuf::from("GameData/Track/coastal.edg"));
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document.select(0);
        document
    }

    fn assign_surfaces_once(
        document: &mut Document,
        sections: &[SurfaceAssignment],
        primitives: &[PrimitiveSurfaceAssignment],
    ) -> (bool, Vec<SurfaceEntry>) {
        let mut working = document.working_state();
        let result = working.assign_surfaces(sections, primitives).unwrap();
        working.finish().commit(document);
        result
    }

    #[test]
    fn compound_replay_matches_standalone_operations() {
        let batch_source = tempfile::tempdir().unwrap();
        let standalone_source = tempfile::tempdir().unwrap();
        let mut batch = batch_fixture(batch_source.path());
        let mut standalone = batch_fixture(standalone_source.path());
        let initial = state_snapshot(&standalone);
        assert_eq!(state_snapshot(&batch), initial);

        let mut working = batch.working_state();
        assert!(working.move_camera(0, [9.0, 8.0, 7.0]).unwrap().changed);
        assert!(
            working
                .edit_object(0, ObjectEdit::Move([30.0, 0.0, 30.0]))
                .unwrap()
                .changed
        );
        assert!(
            working
                .edit_object(1, ObjectEdit::Rotate([0.0, 45.0, 0.0]))
                .unwrap()
                .changed
        );
        assert!(working.edit_object(2, ObjectEdit::Delete).unwrap().changed);
        assert_eq!(
            working
                .replace_edges(&[
                    collision_edges::EdgeReplacement {
                        id: 0,
                        endpoints: None,
                        material: Some(0x20),
                    },
                    collision_edges::EdgeReplacement {
                        id: 1,
                        endpoints: Some([[0.0, 0.0, 0.0], [2.0, 0.0, 5.0]]),
                        material: None,
                    },
                ])
                .unwrap(),
            [0, 1]
        );
        assert_eq!(
            working
                .replace_edges(&[collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x30),
                }])
                .unwrap(),
            [0]
        );
        let (changed, surfaces) = working
            .assign_surfaces(
                &[SurfaceAssignment {
                    first_section: 0,
                    end_section: 2,
                    surface_type: 5,
                }],
                &[],
            )
            .unwrap();
        assert!(changed);
        assert_eq!(surfaces[0].surface_type, 5);
        let (changed, surfaces) = working
            .assign_surfaces(
                &[SurfaceAssignment {
                    first_section: 1,
                    end_section: 3,
                    surface_type: 3,
                }],
                &[],
            )
            .unwrap();
        assert!(changed);
        assert_eq!(surfaces[1].surface_type, 3);
        working.finish().commit(&mut batch);

        standalone
            .move_from_mcp(MoveRequest {
                document_id: standalone.id.to_string(),
                expected_revision: standalone.revision(),
                camera_id: 0,
                position: [9.0, 8.0, 7.0],
            })
            .unwrap();
        standalone
            .edit_object(0, ObjectEdit::Move([30.0, 0.0, 30.0]))
            .unwrap();
        standalone
            .edit_object(1, ObjectEdit::Rotate([0.0, 45.0, 0.0]))
            .unwrap();
        standalone.edit_object(2, ObjectEdit::Delete).unwrap();
        standalone
            .replace_edges(&[
                collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x20),
                },
                collision_edges::EdgeReplacement {
                    id: 1,
                    endpoints: Some([[0.0, 0.0, 0.0], [2.0, 0.0, 5.0]]),
                    material: None,
                },
            ])
            .unwrap();
        standalone
            .replace_edges(&[collision_edges::EdgeReplacement {
                id: 0,
                endpoints: None,
                material: Some(0x30),
            }])
            .unwrap();
        assert!(
            assign_surfaces_once(
                &mut standalone,
                &[SurfaceAssignment {
                    first_section: 0,
                    end_section: 2,
                    surface_type: 5,
                }],
                &[],
            )
            .0
        );
        assert!(
            assign_surfaces_once(
                &mut standalone,
                &[SurfaceAssignment {
                    first_section: 1,
                    end_section: 3,
                    surface_type: 3,
                }],
                &[],
            )
            .0
        );

        assert_eq!(batch.revision(), 1);
        assert_eq!(standalone.revision(), 8);
        assert_eq!(batch.undo.len(), 1);
        let Edit::Compound(edits) = &batch.undo[0] else {
            panic!("The batch was not recorded as one compound edit");
        };
        assert_eq!(edits.len(), 8);
        assert!(edits.iter().any(|edit| matches!(edit, Edit::Camera(_))));
        assert!(
            edits
                .iter()
                .any(|edit| matches!(edit, Edit::GroupTransform { .. }))
        );
        assert!(edits.iter().any(|edit| matches!(edit, Edit::Object { .. })));
        assert!(edits.iter().any(|edit| matches!(edit, Edit::Edges(_))));
        assert!(
            edits
                .iter()
                .any(|edit| matches!(edit, Edit::Gameplay { .. }))
        );
        assert_eq!(state_snapshot(&batch), state_snapshot(&standalone));

        batch.undo();
        assert_eq!(state_snapshot(&batch), initial);
        assert_eq!(batch.revision(), 2);
        assert!(!batch.can_undo() && batch.can_redo());
        while standalone.can_undo() {
            standalone.undo();
        }
        assert_eq!(state_snapshot(&standalone), initial);
        assert!(!standalone.can_undo() && standalone.can_redo());

        batch.redo();
        while standalone.can_redo() {
            standalone.redo();
        }
        assert_eq!(state_snapshot(&batch), state_snapshot(&standalone));
        assert_eq!(batch.revision(), 3);
        assert!(batch.can_undo() && !batch.can_redo());
    }

    #[test]
    fn collision_topology_remaps_selection_and_replays_history() {
        use crate::collision_edges::EdgeAddition;
        use nfs_formats::edg::EdgeSegment;

        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        document.selected_edge = Some(1);
        let initial: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        let revision = document.revision();

        let added = document
            .add_edges(&[
                EdgeAddition {
                    endpoints: [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                    material: 0x20,
                },
                EdgeAddition {
                    endpoints: [[12.0, 0.0, 0.0], [13.0, 0.0, 0.0]],
                    material: 0x30,
                },
            ])
            .unwrap();
        assert_eq!(added, [3, 4]);
        assert_eq!(document.revision(), revision + 1);
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.edges.as_ref().unwrap().get(3).unwrap().tag, 0x20);

        let affected = document
            .replace_edges(&[collision_edges::EdgeReplacement {
                id: 4,
                endpoints: None,
                material: Some(0x40),
            }])
            .unwrap();
        assert_eq!(affected, [4]);
        assert_eq!(document.revision(), revision + 2);

        let deleted = document.delete_edges(&[0, 3]).unwrap();
        assert_eq!(deleted, [0, 3]);
        assert_eq!(document.revision(), revision + 3);
        assert_eq!(document.selected_edge, Some(0));
        let compacted: Vec<(usize, EdgeSegment)> =
            document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(
            compacted.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [0, 1, 2]
        );
        assert_eq!(compacted[0].1.p1[0], 1.0);
        assert_eq!(compacted[2].1.tag, 0x40);
        assert_eq!(compacted[2].1.p1, [12.0, 0.0, 0.0]);

        document.undo();
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(document.edges.as_ref().unwrap().len(), 5);
        assert_eq!(document.edges.as_ref().unwrap().get(4).unwrap().tag, 0x40);
        assert_eq!(document.edges.as_ref().unwrap().get(3).unwrap().tag, 0x20);
        document.undo();
        assert_eq!(document.edges.as_ref().unwrap().get(4).unwrap().tag, 0x30);
        document.undo();
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            initial
        );
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(document.revision(), revision + 6);
        assert!(!document.has_edge_changes());
        assert_eq!(document.history_lengths(), (0, 3));

        document.redo();
        document.redo();
        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.revision(), revision + 9);
        assert_eq!(document.edges.as_ref().unwrap().len(), 3);
        assert_eq!(document.edges.as_ref().unwrap().get(2).unwrap().tag, 0x40);

        let before_clear = document.edges.as_ref().unwrap().iter().collect::<Vec<_>>();
        assert_eq!(document.delete_edges(&[0]).unwrap(), [0]);
        assert_eq!(document.selected_edge, None);
        document.undo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            before_clear
        );
    }

    #[test]
    fn topology_history_restores_exact_selection_for_additions_and_deletions() {
        use crate::collision_edges::EdgeAddition;

        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        document.selected_edge = Some(0);

        document
            .add_edges(&[EdgeAddition {
                endpoints: [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                material: 0x20,
            }])
            .unwrap();
        assert_eq!(document.selected_edge, Some(0));
        document.selected_edge = Some(3);
        document.undo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().len(), 3);
        document.selected_edge = Some(1);
        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().len(), 4);

        // Deleting B does not change A's numeric ID, but undo must still
        // restore the selection captured by that topology edit.
        document.selected_edge = Some(0);
        let b = document.edges.as_ref().unwrap().get(1).unwrap();
        document.delete_edges(&[1]).unwrap();
        assert_eq!(document.selected_edge, Some(0));
        document.selected_edge = Some(1);
        document.undo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().get(1).unwrap(), b);
        document.selected_edge = Some(1);
        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().get(1).unwrap().p1[0], 2.0);
    }

    #[test]
    fn invalid_collision_topology_preserves_state_selection_and_history() {
        use crate::collision_edges::EdgeAddition;

        fn addition() -> EdgeAddition {
            EdgeAddition {
                endpoints: [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                material: 0x20,
            }
        }

        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        document.selected_edge = Some(1);
        let initial = state_snapshot(&document);
        let revision = document.revision();

        let error = document
            .add_edges(&[
                addition(),
                EdgeAddition {
                    endpoints: [[20.0, 0.0, 0.0], [20.0, 0.0, 0.0]],
                    material: 0x10,
                },
            ])
            .unwrap_err();
        assert!(error.to_string().contains("too close"), "{error:#}");
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 0));

        let error = document.delete_edges(&[0, 99]).unwrap_err();
        assert!(error.to_string().contains("does not exist"), "{error:#}");
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 0));

        let error = document.delete_edges(&[0, 1, 2]).unwrap_err();
        assert!(error.to_string().contains("last usable"), "{error:#}");
        assert!(document.delete_edges(&[]).is_err());
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 0));

        // A working batch keeps earlier prepared edits isolated when a later
        // step is invalid, and the document still sees none of them.
        let mut working = document.working_state();
        assert_eq!(working.add_edges(&[addition()]).unwrap(), [3]);
        assert_eq!(
            working
                .replace_edges(&[collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x50),
                }])
                .unwrap(),
            [0]
        );
        assert!(working.delete_edges(&[0, 99]).is_err());
        drop(working);
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (0, 0));

        document.edges = None;
        let error = document.add_edges(&[addition()]).unwrap_err();
        assert!(error.to_string().contains("no EDG"), "{error:#}");
        let error = document.delete_edges(&[0]).unwrap_err();
        assert!(error.to_string().contains("no EDG"), "{error:#}");
    }

    #[test]
    fn working_state_commits_collision_topology_as_one_compound_history_entry() {
        use crate::collision_edges::EdgeAddition;
        use nfs_formats::edg::EdgeSegment;

        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        document.selected_edge = Some(1);
        let initial = state_snapshot(&document);

        let mut working = document.working_state();
        assert_eq!(
            working
                .add_edges(&[EdgeAddition {
                    endpoints: [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]],
                    material: 0x30,
                }])
                .unwrap(),
            [3]
        );
        assert_eq!(
            working
                .replace_edges(&[collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x50),
                }])
                .unwrap(),
            [0]
        );
        assert_eq!(working.delete_edges(&[0]).unwrap(), [0]);
        working.finish().commit(&mut document);

        assert_eq!(document.revision(), 1);
        assert_eq!(document.history_lengths(), (1, 0));
        assert_eq!(document.last_undo_compound_len(), Some(3));
        assert_eq!(document.selected_edge, Some(0));
        let records: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].1.p1[0], 1.0);
        assert_eq!(records[2].1.tag, 0x30);
        assert!(document.has_edge_changes());

        document.undo();
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.revision(), 2);
        assert_eq!(document.history_lengths(), (0, 1));

        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        let redone: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(redone, records);
        assert_eq!(document.revision(), 3);
        assert_eq!(document.history_lengths(), (1, 0));
    }

    #[test]
    fn collision_topology_redoes_a_second_compaction_and_clears_redo() {
        use crate::collision_edges::{EdgeAddition, EdgeReplacement};
        use nfs_formats::edg::EdgeSegment;

        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        let initial: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        document.selected_edge = Some(1);

        let mut working = document.working_state();
        assert_eq!(working.delete_edges(&[0]).unwrap(), [0]);
        working.finish().commit(&mut document);
        assert_eq!(document.selected_edge, Some(0));
        let once: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(once.len(), 2);
        assert_eq!(once[0].1.p1[0], 1.0);

        // Select the survivor before the second deletion so the compound edit
        // records a remap from ID 1 to its twice-compacted ID 0.
        document.selected_edge = Some(1);
        let mut working = document.working_state();
        assert_eq!(working.delete_edges(&[0]).unwrap(), [0]);
        working.finish().commit(&mut document);
        assert_eq!(document.selected_edge, Some(0));
        let twice: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(twice.len(), 1);
        assert_eq!(twice[0].0, 0);
        assert_eq!(twice[0].1.p1[0], 2.0);

        // The survivor is reachable and replaceable through the twice-compacted ID.
        assert_eq!(document.edges.as_ref().unwrap().get(0).unwrap(), twice[0].1);
        assert_eq!(
            document
                .replace_edges(&[EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x40),
                }])
                .unwrap(),
            [0]
        );
        let replaced: Vec<(usize, EdgeSegment)> = document.edges.as_ref().unwrap().iter().collect();
        assert_eq!(replaced.len(), 1);
        assert_eq!(replaced[0].0, 0);
        assert_eq!(replaced[0].1.tag, 0x4000_0040);
        assert_eq!(replaced[0].1.p1, [2.0, -0.0, 0.0]);
        assert_eq!(replaced[0].1.p2, [2.0, 0.0, 5.0]);

        document.undo();
        document.undo();
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(document.edges.as_ref().unwrap().get(1).unwrap().p1[0], 2.0);
        document.undo();
        assert_eq!(document.selected_edge, Some(1));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            initial
        );
        assert_eq!(document.history_lengths(), (0, 3));

        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            once
        );
        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            twice
        );
        assert!(document.can_redo());

        // Redo the replacement against the twice-compacted survivor ID and
        // check its whole effective sequence and the retained selection.
        document.redo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            replaced
        );
        assert!(!document.can_redo());

        // Undo it again so the new edit has a real pending redo to clear.
        document.undo();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(
            document.edges.as_ref().unwrap().iter().collect::<Vec<_>>(),
            twice
        );
        assert!(document.can_redo());

        // A new edit after the redos clears the pending replacement redo.
        assert_eq!(
            document
                .add_edges(&[EdgeAddition {
                    endpoints: [[20.0, 0.0, 0.0], [21.0, 0.0, 0.0]],
                    material: 0x20,
                }])
                .unwrap(),
            [1]
        );
        assert!(!document.can_redo());
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().len(), 2);
    }

    /// Build a synthetic generated circuit whose road, textures, start scenes
    /// and racing lines pass the staging preflight. The source EDG keeps a
    /// custom opaque header and legacy tag bytes so byte preservation is
    /// observable. Sections in `gap_sections` are declared as intentional right
    /// barrier gaps after the source EDG is generated, leaving manual records
    /// that staging must keep.
    fn collision_topology_staging_fixture(root: &Path, gap_sections: &[usize]) -> Document {
        use crate::{
            circuit::{self, Circuit},
            collision_edges::CollisionEdges,
            textures::test_support::archive,
        };

        const CAMERAS: &str = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nTopology camera\n";

        let id = "coastal";
        let mut document = coastal_fixture(root, &[0; nfs_formats::career::TRACK_RECORD_SIZE]);
        let marker = root.join(circuit::marker(id));
        let mut route: serde_json::Value =
            serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        let slices = serde_json::from_value::<Circuit>(route.clone())
            .unwrap()
            .slices()
            .unwrap();
        route["start_position"] = serde_json::json!(slices[0].center.to_array());
        // Prepare the source EDG before declaring gaps: the file therefore
        // holds manual walls on sections that the route later declares open.
        let mut route_source = route.clone();
        route_source["right_barrier_gaps"] = serde_json::json!([]);
        let source: Circuit = serde_json::from_value(route_source).unwrap();
        let prepared = source.prepare_gameplay().unwrap();
        route["right_barrier_gaps"] = serde_json::json!(
            gap_sections
                .iter()
                .map(|&section| serde_json::json!({
                    "first_section": section,
                    "end_section": section + 1,
                }))
                .collect::<Vec<_>>()
        );
        let circuit: Circuit = serde_json::from_value(route).unwrap();

        let mut edg = prepared.edges;
        let header = 0xfeed_face_u32;
        edg[..4].copy_from_slice(&header.to_le_bytes());
        for index in 0..(edg.len() - 4) / 28 {
            let start = 4 + index * 28;
            let material = u32::from(edg[start]);
            let high = 0x10 + (index as u32 % 0x60);
            let tag = (high << 8) | material;
            edg[start..start + 4].copy_from_slice(&tag.to_le_bytes());
        }

        write_resource(
            &document.installation,
            &document.files.geometry,
            &document.track_geometry,
        );
        write_resource(&document.installation, &document.files.fsh, &archive());
        write_resource(
            &document.installation,
            &document.files.geometry.with_extension("env"),
            &archive(),
        );
        write_resource(
            &document.installation,
            document.files.camera_scene.as_deref().unwrap(),
            CAMERAS.as_bytes(),
        );
        write_resource(
            &document.installation,
            document.files.object_scene.as_deref().unwrap(),
            &prepared.scenes[0],
        );
        write_resource(
            &document.installation,
            &PathBuf::from(format!("GameData/Track/{id}_bstart.scn")),
            &prepared.scenes[1],
        );
        for (backs, line) in [false, true].into_iter().zip(&prepared.lines) {
            write_resource(&document.installation, &circuit::line_path(id, backs), line);
        }
        let edg_relative = PathBuf::from(format!("GameData/Track/{id}.edg"));
        write_resource(&document.installation, &edg_relative, &edg);
        write_resource(
            &document.installation,
            &circuit::marker(id),
            &serde_json::to_vec(&circuit).unwrap(),
        );

        document.files.edg = Some(edg_relative);
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        document
    }

    fn tree_fingerprint(root: &Path) -> BTreeMap<PathBuf, u64> {
        use std::hash::{Hash, Hasher};

        fn visit(root: &Path, directory: &Path, hashes: &mut BTreeMap<PathBuf, u64>) {
            let mut entries: Vec<_> = fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    visit(root, &path, hashes);
                    continue;
                }
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                fs::read(&path).unwrap().hash(&mut hasher);
                hashes.insert(path.strip_prefix(root).unwrap().to_owned(), hasher.finish());
            }
        }

        let mut hashes = BTreeMap::new();
        visit(root, root, &mut hashes);
        hashes
    }

    fn tree_contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let mut entries: Vec<_> = fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    visit(root, &path, files);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().to_owned(),
                        fs::read(&path).unwrap(),
                    );
                }
            }
        }

        let mut files = BTreeMap::new();
        visit(root, root, &mut files);
        files
    }

    fn edg_record(bytes: &[u8], index: usize) -> &[u8] {
        &bytes[4 + index * 28..4 + (index + 1) * 28]
    }

    pub(crate) fn with_unchanged_sources<T>(roots: &[&Path], operation: impl FnOnce() -> T) -> T {
        let before: Vec<_> = roots
            .iter()
            .map(|root| (tree_fingerprint(root), tree_contents(root)))
            .collect();
        let result = operation();
        for (root, (hashes, bytes)) in roots.iter().zip(before) {
            assert_eq!(tree_fingerprint(root), hashes, "{}", root.display());
            assert_eq!(tree_contents(root), bytes, "{}", root.display());
        }
        result
    }

    pub(crate) fn circuit_template(root: &Path) {
        use crate::{circuit, circuit_registration as registration, import::package_track_path};

        let mut catalogue = vec![0; nfs_formats::career::TRACK_RECORD_SIZE];
        catalogue[0] = 1;
        catalogue[4] = 5;
        catalogue[8..15].copy_from_slice(b"coastal");
        catalogue[0x6e] = 1;
        let fixture = coastal_fixture(root, &catalogue);
        let textures = crate::textures::test_support::archive();
        for (suffix, bytes) in [
            (".crp", fixture.track_geometry.as_slice()),
            (".fsh", textures.as_slice()),
            (".env", textures.as_slice()),
            ("_cameras.scn", SOURCE.as_bytes()),
        ] {
            write_resource(root, &package_track_path("coastal", suffix), bytes);
        }
        write_resource(
            root,
            Path::new(registration::LOCALE),
            &registration::tests::locale(5, [b"Coastal", b"Cote"]),
        );
        write_resource(
            root,
            Path::new(registration::ENHANCED_LOCALE),
            &registration::tests::locale(60, [b"Enhanced", b"Ameliore"]),
        );
        write_resource(root, Path::new(registration::RECORDS), &catalogue);
        for (extension, bytes) in [
            ("txt", b"fixture sky\n".as_slice()),
            ("bin", b"fixture sky binary".as_slice()),
            ("fsh", textures.as_slice()),
        ] {
            write_resource(root, &circuit::sky_path("coastal", extension), bytes);
        }
    }

    pub(crate) fn reopen_circuit(root: &Path, id: &str) -> Document {
        let track = crate::import::Installation::discover(root)
            .unwrap()
            .load(id)
            .unwrap();
        assert_eq!(track.files.id, id);
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        document.edges = track.edges;
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.history_lengths(), (0, 0));
        document
    }

    #[test]
    fn environment_stock_staging_and_source_drift() {
        use crate::circuit::{marker, sky_path};
        let root = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        circuit_template(root.path());
        fs::remove_file(root.path().join(marker("coastal"))).unwrap();
        let sky = |ext| sky_path("coastal", ext);
        write_resource(root.path(), &sky("bin"), &environment::fixture());
        let mut doc = reopen_circuit(root.path(), "coastal");
        assert!(!doc.is_generated_circuit());
        let patch = || serde_json::from_value(serde_json::json!({"sun_offset":[20,30]})).unwrap();
        doc.set_environment(patch()).unwrap();
        let staged = doc.stage_track(output.path()).unwrap();
        let edited = fs::read(staged.join(sky("bin"))).unwrap();
        assert_eq!(
            nfs_formats::sky::SkyBin::parse(&edited).unwrap().sun_offset,
            [20., 30.]
        );
        for ext in ["fsh", "txt"] {
            assert_eq!(
                fs::read(staged.join(sky(ext))).unwrap(),
                fs::read(root.path().join(sky(ext))).unwrap()
            );
        }
        assert!(doc.has_unsaved_changes());
        doc.undo();
        let undone = doc.stage_track(output.path()).unwrap();
        assert_eq!(
            fs::read(undone.join(sky("bin"))).unwrap(),
            environment::fixture()
        );
        doc.redo();
        let redone = doc.stage_track(output.path()).unwrap();
        assert_eq!(fs::read(redone.join(sky("bin"))).unwrap(), edited);
        assert_eq!(
            fs::read(root.path().join(sky("bin"))).unwrap(),
            environment::fixture()
        );
        for ext in ["bin", "fsh", "txt"] {
            let path = root.path().join(sky(ext));
            let original = fs::read(&path).unwrap();
            fs::write(&path, vec![0; original.len()]).unwrap();
            let error = doc.stage_track(output.path()).unwrap_err();
            assert!(
                error.to_string().contains(&format!("coastal.{ext}")),
                "{error:#}"
            );
            assert_eq!(doc.revision(), 3);
            assert!(doc.has_unsaved_changes());
            fs::write(&path, original).unwrap();
        }
        fs::remove_file(root.path().join(sky("txt"))).unwrap();
        assert!(doc.stage_track(output.path()).is_err());
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 3);
        let mut incomplete = reopen_circuit(root.path(), "coastal");
        assert_eq!(incomplete.environment_context()["supported"], false);
        assert!(
            incomplete
                .set_environment(patch())
                .unwrap_err()
                .to_string()
                .contains("coastal.txt")
        );
        assert_eq!(incomplete.history_lengths(), (0, 0));
    }

    #[test]
    fn environment_reopens_generated_and_aliased_loader_exports() {
        use crate::{
            circuit,
            enhanced_export::{Metadata, tests::unzip},
            import::package_track_path,
        };
        use serde_json::json;
        let template = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        circuit_template(template.path());
        write_resource(
            template.path(),
            &circuit::sky_path("coastal", "bin"),
            &environment::fixture(),
        );
        let route = circuit::tests::oval();
        let id = &route.id;
        let metadata = Metadata::for_id(id);
        let source =
            circuit::generate(&route, template.path(), "coastal", output.path(), &[]).unwrap();
        let mut doc = reopen_circuit(&source, id);
        let patch =
            |rain| serde_json::from_value(json!({"weather":[{"key":"all","rain":rain}]})).unwrap();
        doc.set_environment(patch(0.5)).unwrap();
        let staged = doc.stage_track(output.path()).unwrap();
        let sky = |ext| circuit::sky_path(id, ext);
        let bytes = fs::read(staged.join(sky("bin"))).unwrap();
        let env = fs::read(source.join(package_track_path(id, ".env"))).unwrap();
        assert_eq!(
            fs::read(staged.join(package_track_path(id, ".env"))).unwrap(),
            env
        );
        assert_eq!(
            reopen_circuit(&staged, id).environment_context()["weather"][0]["rain"],
            0.5
        );
        let unpack = |archive: &Path| {
            let root = tempfile::tempdir().unwrap();
            for (name, data) in unzip(&fs::read(archive).unwrap()) {
                write_resource(root.path(), Path::new(&name), &data);
            }
            root
        };
        let export = doc
            .export_enhanced_package(output.path(), &metadata)
            .unwrap();
        assert!(doc.has_unsaved_changes());
        let installed = unpack(&export.archive);
        let dir = installed.path().join("CustomTracks").join(id);
        let mut manifest = export.manifest;
        for (resource, ext) in [
            ("sky_geometry", "bin"),
            ("sky_config", "txt"),
            ("sky_textures", "fsh"),
            ("environment", "env"),
        ] {
            let name = &mut manifest["resources"][resource];
            let renamed = format!("custom.{ext}");
            fs::rename(dir.join(name.as_str().unwrap()), dir.join(&renamed)).unwrap();
            *name = json!(renamed);
        }
        fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert_eq!(fs::read(dir.join("custom.bin")).unwrap(), bytes);
        let mut loaded = reopen_circuit(installed.path(), id);
        assert!(!loaded.is_generated_circuit());
        assert_eq!(loaded.environment_context()["weather"][1]["rain"], 0.5);
        loaded.set_environment(patch(1.)).unwrap();
        let exported = loaded
            .export_enhanced_package(output.path(), &metadata)
            .unwrap();
        assert_eq!(exported.manifest["resources"], manifest["resources"]);
        let round_trip = unpack(&exported.archive);
        let other = round_trip.path().join("CustomTracks").join(id);
        assert_eq!(
            reopen_circuit(round_trip.path(), id).environment_context()["weather"][1]["rain"],
            1.
        );
        for ext in ["txt", "fsh"] {
            assert_eq!(
                fs::read(other.join(format!("custom.{ext}"))).unwrap(),
                fs::read(source.join(sky(ext))).unwrap()
            );
        }
        assert_eq!(fs::read(other.join("custom.env")).unwrap(), env);
        assert_eq!(fs::read(dir.join("custom.bin")).unwrap(), bytes);
        assert_eq!(
            fs::read(source.join(sky("bin"))).unwrap(),
            environment::fixture()
        );
        fs::write(dir.join("custom.txt"), b"drift").unwrap();
        assert!(
            loaded
                .export_enhanced_package(output.path(), &metadata)
                .is_err()
        );
        assert!(loaded.has_unsaved_changes());
        fs::write(source.join(sky("fsh")), b"drift").unwrap();
        assert!(
            doc.export_enhanced_package(output.path(), &metadata)
                .is_err()
        );
        assert!(doc.has_unsaved_changes());
    }

    #[test]
    #[ignore = "Requires an isolated Coastal installation and separate staging folder"]
    fn environment_coastal_replay_snapshots() {
        use serde_json::json;
        let root = PathBuf::from(std::env::var_os("TRACK_EDITOR_ENVIRONMENT_FIXTURE").unwrap());
        let output = PathBuf::from(std::env::var_os("TRACK_EDITOR_ENVIRONMENT_STAGE").unwrap());
        let mut doc = reopen_circuit(&root, "coastal");
        for (name, patch) in [
            ("sun", json!({"sun_offset":[250,100]})),
            (
                "colour",
                json!({"colours":(0..3).map(|record| json!({"record":record,"view":"main","top":[5,220,15],"bottom":[5,220,15]})).collect::<Vec<_>>()}),
            ),
            (
                "fog",
                json!({"weather":[{"key":"all","scene_fog":{"strength":0.25,"rgb":[45,145,240]}}]}),
            ),
            (
                "sky_fog",
                json!({"weather":[{"key":"all","sky_fog":{"strength":0.25,"rgb":[80,210,120]}}]}),
            ),
            ("rain", json!({"weather":[{"key":"all","rain":1}]})),
            ("snow", json!({"weather":[{"key":"all","snow":1}]})),
        ] {
            assert!(
                doc.set_environment(serde_json::from_value(patch).unwrap())
                    .unwrap()
            );
            let staged = doc.stage_track(&output).unwrap();
            eprintln!("{name} {}", staged.display());
            doc.undo();
            assert!(!doc.has_unsaved_changes());
        }
    }

    fn replace_circuit_route(document: &mut Document, route: &crate::circuit::Circuit) {
        use circuit_update::{CircuitUpdateGameplay, IndexedReplacements};

        let prepared = document
            .prepare_circuit_replacement(route.clone(), |_| CircuitUpdateGameplay {
                effective: route.gameplay.clone(),
                indexed: IndexedReplacements::default(),
            })
            .unwrap();
        let revision = document.revision();
        assert!(
            document
                .commit_circuit_replacement(prepared)
                .unwrap()
                .changed
        );
        assert_eq!(document.revision(), revision + 1);
        assert!(document.has_unsaved_changes());
    }

    const AUTHORED_SCENERY: &str = "Authored scenery";

    fn prepend_circuit_scenery(bytes: &[u8], scenery: Vec<crate::crp_export::NewPart>) -> Vec<u8> {
        use crate::crp_export::{copy_parts, write_circuit};
        use nfs_formats::crp::{Crp, tags};

        let crp = Crp::parse(bytes).unwrap();
        let mut articles = vec![scenery];
        for article in crp.articles(bytes).unwrap() {
            articles.push(copy_parts(&crp, bytes, &article.parts).unwrap());
        }
        let levels = crp
            .level
            .iter()
            .filter(|entry| !entry.is_level(tags::ARTI))
            .chain(&crp.material_entries);
        write_circuit(articles, copy_parts(&crp, bytes, levels).unwrap()).unwrap()
    }

    fn seed_circuit_scenery(root: &Path, id: &str) -> Vec<crate::crp_export::NewPart> {
        use crate::crp_export::{NewPart, copy_parts, sort_parts};
        use nfs_formats::crp::{Crp, tags};

        let path = crate::import::package_track_path(id, ".crp");
        let bytes = fs::read(root.join(&path)).unwrap();
        let crp = Crp::parse(&bytes).unwrap();
        let (article, mut geometry) = crp
            .articles(&bytes)
            .unwrap()
            .into_iter()
            .find_map(|article| {
                let geometry = crp.article_geometry(&bytes, &article).unwrap();
                geometry
                    .name
                    .starts_with("Circuit surface ")
                    .then_some((article, geometry))
            })
            .unwrap();
        let mut scenery = copy_parts(&crp, &bytes, [article.level(tags::BASE).unwrap()]).unwrap();
        scenery.push(NewPart::level(
            tags::NAME,
            format!("{AUTHORED_SCENERY}\0").into_bytes(),
        ));
        for primitive in &mut geometry.primitives {
            for position in &mut primitive.positions {
                position[0] += 300.0;
            }
        }
        scenery.extend(primitive_parts(&geometry.primitives).unwrap());
        sort_parts(&mut scenery[2..]);
        // Put it before the generated runs so its ID can survive a shrink.
        write_resource(
            root,
            &path,
            &prepend_circuit_scenery(&bytes, scenery.clone()),
        );
        scenery
    }

    fn circuit_scenery(document: &Document) -> &Object {
        let object = document
            .objects()
            .find(|object| object.name == AUTHORED_SCENERY)
            .unwrap();
        assert_eq!(object.source, MeshKey::Crp(0));
        object
    }

    fn add_circuit_placement(document: &mut Document) -> usize {
        let tag = u32::from_le_bytes(*b"PROP");
        document.load_assets(vec![crate::objects::LibraryAsset {
            tag,
            name: "Authored placement".to_owned(),
            fourcc: "PROP".to_owned(),
        }]);
        document
            .create_object(tag, [20.0, 0.0, 30.0], [0.0; 3])
            .unwrap()
            .object
            .unwrap()
            .id
    }

    #[test]
    fn pending_route_and_object_edits_both_require_staging() {
        use crate::{
            circuit::{self, tests::oval},
            document::circuit_update::tests::resized,
        };

        let template_root = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        circuit_template(template_root.path());
        let original = oval();
        let source = circuit::generate(
            &original,
            template_root.path(),
            "coastal",
            packages.path(),
            &[],
        )
        .unwrap();
        let replacement = resized(&original);
        with_unchanged_sources(&[template_root.path(), &source], || {
            let mut document = reopen_circuit(&source, &original.id);
            let id = add_circuit_placement(&mut document);
            document.scale_object(id, [2.0; 3]).unwrap();
            let clone = document
                .duplicate_object(id, [5.0, 0.0, 0.0])
                .unwrap()
                .object_ids[0];
            let clone_placement = document.object(clone).unwrap().placement();
            replace_circuit_route(&mut document, &replacement);
            assert!(!document.has_in_place_changes());
            assert!(document.has_pending_staged_object_edits());
            let report = document.save_changes();
            assert!(report.saved.is_empty());
            assert_eq!(
                report.failed,
                ["Stage the regenerated circuit to save its changes"]
            );

            document.undo();
            assert!(document.has_in_place_changes());
            let report = document.save_changes();
            assert!(report.saved.is_empty());
            assert_eq!(
                report.failed,
                [
                    "Cannot prepare save: Pending object scale, clone or ground snap edits require Stage track"
                ]
            );
            document.redo();

            let staged = document.stage_track(staging.path()).unwrap();
            assert!(document.has_unsaved_changes());
            assert_eq!(document.object(clone).unwrap().placement(), clone_placement);
            let reopened = reopen_circuit(&staged, &original.id);
            assert!(
                reopened
                    .objects()
                    .any(|object| object.placement() == clone_placement)
            );
            assert_eq!(
                reopened.generated_circuit().unwrap().unwrap().centerline,
                replacement.centerline
            );
        });
    }

    #[test]
    fn updated_circuit_stages_and_reopens_under_its_original_identity() {
        use crate::{
            circuit::{self, tests::oval},
            circuit_gameplay::{Direction, EffectiveRacingLine, merge_start_scene},
            circuit_registration as registration,
            collision_edges::CollisionEdges,
            document::circuit_update::tests::resized,
            import::package_track_path,
            validation::ValidationFailed,
        };

        let template_root = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        circuit_template(template_root.path());
        let mut original = oval();
        original.gameplay.direction = Some(Direction::Forward);
        let id = original.id.as_str();
        let native = |suffix| package_track_path(id, suffix);
        let source = with_unchanged_sources(&[template_root.path()], || {
            circuit::generate(
                &original,
                template_root.path(),
                "coastal",
                packages.path(),
                &[],
            )
            .unwrap_or_else(|error| panic!("cannot generate fixture: {error:#}"))
        });
        // A legacy map in the source distinguishes regeneration from copying.
        write_resource(&source, &native(".map"), b"[header]\ncount=0\n");
        let scenery = seed_circuit_scenery(&source, id);
        let roots = [template_root.path(), source.as_path()];
        let mut document = with_unchanged_sources(&roots, || reopen_circuit(&source, id));
        let scenery_id = circuit_scenery(&document).id;
        let placement_id = with_unchanged_sources(&roots, || add_circuit_placement(&mut document));
        let placement = document.object(placement_id).unwrap().clone();
        let mut replacement = resized(&original);
        replacement.width = Some(18.0);
        assert!(replacement.slices().unwrap().len() > original.slices().unwrap().len());
        with_unchanged_sources(&roots, || {
            replace_circuit_route(&mut document, &replacement)
        });
        assert_eq!(circuit_scenery(&document).id, scenery_id);
        let retained = document.object(placement_id).unwrap();
        assert_eq!(retained.source, placement.source);
        assert_eq!(retained.transform, placement.transform);
        assert!(!document.geometry_objects_changed());
        let reject_save = |document: &mut Document| {
            assert!(document.has_unsaved_changes());
            assert!(!document.has_in_place_changes());
            assert!(document.can_stage_track());
            let report = with_unchanged_sources(&roots, || document.save_changes());
            assert!(report.saved.is_empty());
            assert_eq!(
                report.failed,
                ["Stage the regenerated circuit to save its changes"]
            );
        };
        reject_save(&mut document);
        document.select(0);
        let camera = [125.0, 7.0, 10.0];
        with_unchanged_sources(&roots, || document.move_selected(camera).unwrap());
        assert!(document.cameras_changed());
        reject_save(&mut document);

        let backward_line = replacement
            .slices()
            .unwrap()
            .iter()
            .map(|slice| (slice.center - slice.right).to_array())
            .collect::<Vec<_>>();
        with_unchanged_sources(&roots, || {
            document
                .set_racing_line(Direction::Backward, Some(backward_line.clone()))
                .unwrap();
        });
        replacement.gameplay.backward_line = Some(backward_line);

        reject_save(&mut document);
        let authored_scene = document.scene_bytes().unwrap();
        let authored_camera = document.camera_bytes().unwrap();

        let revision = document.revision();
        let staged = with_unchanged_sources(&roots, || {
            document
                .stage_track(staging.path())
                .unwrap_or_else(|error| panic!("cannot stage regenerated fixture: {error:#}"))
        });
        assert!(document.has_unsaved_changes());
        assert_eq!(document.revision(), revision);
        assert_eq!(document.history_lengths(), (4, 0));
        reject_save(&mut document);

        let expected = replacement.prepare_road().unwrap();
        assert_ne!(expected.gameplay.lines[0], expected.gameplay.lines[1]);
        let source_geometry = fs::read(source.join(native(".crp"))).unwrap();
        let raw_geometry = expected.geometry(&source_geometry).unwrap();
        let (geometry, _) =
            crate::crp_export::static_circuit(&raw_geometry, &source_geometry, id, &[], false)
                .unwrap();
        let geometry = prepend_circuit_scenery(&geometry, scenery);
        let mut regenerated = BTreeMap::from([
            (native(".crp"), geometry),
            (native(".map"), expected.map.to_vec()),
            (native(".edg"), expected.gameplay.edges.clone()),
            (native("_cameras.scn"), authored_camera),
            (
                circuit::marker(id),
                serde_json::to_vec(&replacement).unwrap(),
            ),
        ]);
        for (index, suffix) in ["_fstart.scn", "_bstart.scn"].into_iter().enumerate() {
            assert_ne!(
                expected.gameplay.scenes[index],
                original.prepare_gameplay().unwrap().scenes[index]
            );
            regenerated.insert(
                native(suffix),
                merge_start_scene(&authored_scene, &expected.gameplay.scenes[index]).unwrap(),
            );
            regenerated.insert(
                circuit::line_path(id, index == 1),
                expected.gameplay.lines[index].clone(),
            );
        }
        let mut source_hashes = tree_fingerprint(&source);
        let mut staged_hashes = tree_fingerprint(&staged);
        let report = Path::new("validation/report.json");
        assert!(source_hashes.remove(report).is_some());
        assert!(staged_hashes.remove(report).is_some());
        assert_eq!(
            source_hashes.keys().collect::<Vec<_>>(),
            staged_hashes.keys().collect::<Vec<_>>()
        );
        for (path, bytes) in &regenerated {
            let actual = fs::read(staged.join(path)).unwrap();
            assert!(
                actual == *bytes,
                "{} differs from generator output",
                path.display()
            );
            assert_ne!(
                source_hashes[path],
                staged_hashes[path],
                "{}",
                path.display()
            );
            source_hashes.remove(path).unwrap();
            staged_hashes.remove(path).unwrap();
        }
        assert_eq!(source_hashes, staged_hashes);
        for path in source_hashes.keys() {
            assert_eq!(
                fs::read(source.join(path)).unwrap(),
                fs::read(staged.join(path)).unwrap()
            );
        }
        let registrations = registration::registrations(&staged).unwrap();
        assert_eq!(registrations.len(), 1);
        let registered_files = registration::saved_files(&staged, &registrations).unwrap();
        assert_eq!(registered_files.len(), 4);
        let catalogue = fs::read(staged.join(registration::CATALOGUE)).unwrap();
        let entries = nfs_formats::career::parse_track_table(&catalogue).unwrap();
        assert_eq!(entries[1].file, id);
        assert!(entries[1].circuit);

        let staged_roots = [roots[0], roots[1], staged.as_path()];
        let reopened = with_unchanged_sources(&staged_roots, || reopen_circuit(&staged, id));
        assert_eq!(reopened.camera_positions().next(), Some(camera));
        assert_eq!(
            circuit_scenery(&reopened).transform,
            circuit_scenery(&document).transform
        );
        assert_eq!(reopened.track_geometry, regenerated[&native(".crp")]);
        assert_eq!(
            reopened
                .generated_circuit()
                .unwrap()
                .unwrap()
                .slices()
                .unwrap()
                .len(),
            expected.slices.len()
        );
        for (index, direction) in [Direction::Forward, Direction::Backward]
            .into_iter()
            .enumerate()
        {
            let EffectiveRacingLine::Generated(line) = reopened.racing_line(direction).unwrap()
            else {
                panic!("{direction:?} lost generated route authorship");
            };
            let positions = line
                .points
                .iter()
                .map(|&[x, _, z]| [x, z])
                .collect::<Vec<_>>();
            let expected_line =
                nfs_formats::ais::RacingLine::parse(&expected.gameplay.lines[index]).unwrap();
            assert_eq!(positions, expected_line.points);
        }
        let edges = reopened.edges.as_ref().unwrap();
        let expected_edges = CollisionEdges::parse(expected.gameplay.edges.clone()).unwrap();
        assert_eq!(edges.serialize().unwrap(), expected.gameplay.edges);
        assert_eq!(edges.len(), expected.slices.len() * 2);
        for ((id, edge), (expected_id, expected_edge)) in edges.iter().zip(expected_edges.iter()) {
            assert_eq!(id, expected_id);
            assert_eq!(edge.tag, expected_edge.tag);
            assert_eq!(
                edge.p1.map(f32::to_bits),
                expected_edge.p1.map(f32::to_bits)
            );
            assert_eq!(
                edge.p2.map(f32::to_bits),
                expected_edge.p2.map(f32::to_bits)
            );
        }
        assert!(
            reopened
                .objects()
                .any(|object| object.source == placement.source
                    && object.transform == placement.transform)
        );

        with_unchanged_sources(&staged_roots, || {
            assert_eq!(document.delete_edges(&[20]).unwrap(), [20]);
        });
        let error = with_unchanged_sources(&staged_roots, || document.stage_track(staging.path()))
            .unwrap_err();
        let failed = error
            .downcast_ref::<ValidationFailed>()
            .unwrap_or_else(|| panic!("{error:#}"));
        assert!(!failed.report.publishable);
        assert!(
            failed
                .report
                .diagnostics
                .iter()
                .any(|entry| entry.code == "barrier_missing" && entry.sample_index == Some(10))
        );
        let mut outputs = fs::read_dir(staging.path())
            .unwrap()
            .map(|entry| entry.unwrap().path().canonicalize().unwrap())
            .collect::<Vec<_>>();
        outputs.sort();
        let mut expected_outputs = [staged.clone(), failed.package.clone()];
        expected_outputs.sort();
        assert_eq!(outputs, expected_outputs);

        for _ in 0..5 {
            with_unchanged_sources(&staged_roots, || document.undo());
        }
        assert!(!document.has_unsaved_changes());
        assert_eq!(document.history_lengths(), (0, 5));
        assert_eq!(
            serde_json::to_vec(&*document.generated_circuit().unwrap().unwrap()).unwrap(),
            fs::read(source.join(circuit::marker(id))).unwrap()
        );
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            fs::read(source.join(native(".edg"))).unwrap()
        );
        for _ in 0..4 {
            with_unchanged_sources(&staged_roots, || document.redo());
        }
        assert!(document.has_unsaved_changes());
        let restaged =
            with_unchanged_sources(&staged_roots, || document.stage_track(staging.path())).unwrap();
        assert_eq!(tree_contents(&restaged), tree_contents(&staged));
    }

    #[test]
    fn shrinking_a_generated_circuit_remaps_surviving_objects_and_retires_excess_runs() {
        use crate::{
            circuit::{self, tests::oval},
            crp_export::{copy_parts, write_circuit},
            document::circuit_update::tests::resized,
        };
        use nfs_formats::crp::Crp;

        let template = tempfile::tempdir().unwrap();
        let packages = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        circuit_template(template.path());
        let smaller = oval();
        let larger = resized(&smaller);
        let id = larger.id.as_str();
        let source = with_unchanged_sources(&[template.path()], || {
            circuit::generate(&larger, template.path(), "coastal", packages.path(), &[]).unwrap()
        });
        let scenery = seed_circuit_scenery(&source, id);
        let roots = [template.path(), source.as_path()];
        let mut document = with_unchanged_sources(&roots, || reopen_circuit(&source, id));
        let scenery_id = circuit_scenery(&document).id;
        let placement_id = with_unchanged_sources(&roots, || add_circuit_placement(&mut document));
        let placement = document.object(placement_id).unwrap().clone();
        let assert_preserved = |document: &Document| {
            assert_eq!(circuit_scenery(document).id, scenery_id);
            let current = document.object(placement_id).unwrap();
            assert_eq!(current.source, placement.source);
            assert_eq!(current.transform, placement.transform);
        };
        let generated_objects = |document: &Document| {
            document
                .objects()
                .filter(|object| object.name.starts_with("Circuit surface "))
                .map(|object| (object.id, (object.name.clone(), object.source)))
                .collect::<BTreeMap<_, _>>()
        };
        let before = generated_objects(&document);
        let excess = *before.last_key_value().unwrap().0;
        document.selected_object_id = Some(excess);
        with_unchanged_sources(&roots, || replace_circuit_route(&mut document, &smaller));
        assert_preserved(&document);
        let after = generated_objects(&document);
        assert!(after.len() < before.len());
        assert!(
            after
                .iter()
                .any(|(id, (_, source))| before[id].1 != *source)
        );
        assert_eq!(document.selected_object_id, None);
        for (&id, (name, _)) in &before {
            if let Some((new_name, _)) = after.get(&id) {
                assert_eq!(new_name, name);
            } else {
                assert!(document.object(id).is_none());
                assert_eq!(document.objects[id].source, MeshKey::Retired);
            }
        }
        let staged =
            with_unchanged_sources(&roots, || document.stage_track(staging.path())).unwrap();
        let staged_roots = [roots[0], roots[1], staged.as_path()];
        let reopened = with_unchanged_sources(&staged_roots, || reopen_circuit(&staged, id));
        assert_eq!(
            circuit_scenery(&reopened).transform,
            circuit_scenery(&document).transform
        );
        assert!(
            reopened
                .objects()
                .any(|object| object.source == placement.source
                    && object.transform == placement.transform)
        );
        let bytes = &reopened.track_geometry;
        let crp = Crp::parse(bytes).unwrap();
        let articles = crp.articles(bytes).unwrap();
        // Compare the authored article independently of its offsets in the staged CRP.
        let staged_scenery = copy_parts(&crp, bytes, &articles[0].parts).unwrap();
        assert_eq!(
            write_circuit(vec![staged_scenery], vec![]).unwrap(),
            write_circuit(vec![scenery], vec![]).unwrap()
        );
        let mut reopened_objects = generated_objects(&reopened)
            .into_values()
            .collect::<Vec<_>>();
        for (name, source) in after.values() {
            let MeshKey::Crp(article) = source else {
                panic!("{name} has no CRP article");
            };
            assert_eq!(
                crp.article_geometry(bytes, &articles[*article])
                    .unwrap()
                    .name,
                *name
            );
            let index = reopened_objects
                .iter()
                .position(|pair| pair == &(name.clone(), *source))
                .unwrap();
            reopened_objects.swap_remove(index);
        }
        assert!(reopened_objects.is_empty());
        with_unchanged_sources(&staged_roots, || document.undo());
        assert_preserved(&document);
        assert_eq!(generated_objects(&document), before);
        assert_eq!(document.selected_object_id, Some(excess));
        assert_eq!(document.history_lengths(), (1, 1));
        with_unchanged_sources(&staged_roots, || document.redo());
        assert_preserved(&document);
        assert_eq!(generated_objects(&document), after);
        assert_eq!(document.selected_object_id, None);
        assert!(document.has_unsaved_changes());
    }

    #[test]
    fn collision_topology_stage_and_reopen_preserve_exact_bytes_and_history() {
        use crate::{
            collision_edges::{EdgeAddition, EdgeReplacement},
            import::Installation,
        };

        let source = tempfile::tempdir().unwrap();
        let staged = tempfile::tempdir().unwrap();
        let restaged = tempfile::tempdir().unwrap();
        let reopened_stage = tempfile::tempdir().unwrap();
        let mut document = collision_topology_staging_fixture(source.path(), &[10, 40]);
        // The initial fingerprint is the source state before every operation
        // below; each operation checks it again immediately after it returns.
        let source_hashes = tree_fingerprint(source.path());
        let source_bytes = document.edges.as_ref().unwrap().serialize().unwrap();
        let source_header = u32::from_le_bytes(source_bytes[..4].try_into().unwrap());
        let source_records: Vec<_> = document
            .edges
            .as_ref()
            .unwrap()
            .iter()
            .map(|(_, edge)| edge)
            .collect();
        let source_count = source_records.len();
        assert!(source_count > 80);
        assert!(!document.has_unsaved_changes());

        document.selected_edge = Some(81);
        let additions = [
            EdgeAddition {
                endpoints: [[10.0, 0.0, 0.0], [10.0, 0.0, 5.0]],
                material: 0x20,
            },
            EdgeAddition {
                endpoints: [[-10.0, 0.0, 0.0], [-10.0, 0.0, 5.0]],
                material: 0x30,
            },
        ];
        assert_eq!(
            document.add_edges(&additions).unwrap(),
            [source_count, source_count + 1]
        );
        assert!(document.has_unsaved_changes());
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        // Two nonadjacent source records are removed in one edit. Both source
        // sections are intentional gaps, so the edit itself and the package
        // barrier remain valid.
        assert_eq!(document.delete_edges(&[20, 80]).unwrap(), [20, 80]);
        assert_eq!(document.selected_edge, Some(79));
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        let edited = document.edges.as_ref().unwrap().serialize().unwrap();
        let mut expected = source_header.to_le_bytes().to_vec();
        for id in 0..source_count {
            if id == 20 || id == 80 {
                continue;
            }
            expected.extend_from_slice(edg_record(&source_bytes, id));
        }
        for addition in &additions {
            expected.extend(u32::from(addition.material).to_le_bytes());
            expected.extend(crate::crp_export::floats(
                addition.endpoints.into_iter().flatten(),
            ));
        }
        assert_eq!(edited, expected);

        let first = document.stage_track(staged.path()).unwrap();
        assert_eq!(
            fs::read(first.join("GameData/Track/coastal.edg")).unwrap(),
            edited
        );
        assert!(document.has_unsaved_changes());
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        // The transient edge selection is not part of the staged EDG or any
        // other resource.
        document.selected_edge = None;
        let second = document.stage_track(restaged.path()).unwrap();
        assert_eq!(
            fs::read(second.join("GameData/Track/coastal.edg")).unwrap(),
            edited
        );
        assert_eq!(tree_contents(&first), tree_contents(&second));
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        let track = Installation::discover(&first)
            .unwrap()
            .load("coastal")
            .unwrap();
        let reopened_edges = track.edges.clone().unwrap();
        assert_eq!(reopened_edges.serialize().unwrap(), edited);
        assert_eq!(reopened_edges.len(), source_count);
        let reopened_header = u32::from_le_bytes(
            fs::read(first.join("GameData/Track/coastal.edg")).unwrap()[..4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(reopened_header, source_header);
        for (new_id, (id, record)) in reopened_edges.iter().enumerate() {
            assert_eq!(id, new_id);
            if new_id < source_count - 2 {
                let old_id = match new_id {
                    0..=19 => new_id,
                    20..=78 => new_id + 1,
                    _ => new_id + 2,
                };
                assert_eq!(record.tag, source_records[old_id].tag);
                assert_eq!(
                    record.p1.map(f32::to_bits),
                    source_records[old_id].p1.map(f32::to_bits)
                );
                assert_eq!(
                    record.p2.map(f32::to_bits),
                    source_records[old_id].p2.map(f32::to_bits)
                );
                assert_eq!(
                    edg_record(&edited, new_id),
                    edg_record(&source_bytes, old_id),
                    "survivor {old_id} must keep its exact source bytes"
                );
            }
        }
        assert_eq!(reopened_edges.len(), source_count);
        for (index, addition) in additions.iter().enumerate() {
            let record = reopened_edges.get(source_count - 2 + index).unwrap();
            assert_eq!(record.tag, u32::from(addition.material));
            assert_eq!(record.p1, addition.endpoints[0]);
            assert_eq!(record.p2, addition.endpoints[1]);
        }
        let materials: Vec<u8> = reopened_edges
            .iter()
            .map(|(_, edge)| edge.tag as u8)
            .collect();
        assert!(materials.contains(&0x20) && materials.contains(&0x30));
        assert!(materials.iter().all(|material| {
            collision_edges::MATERIALS
                .iter()
                .any(|&(value, _)| value == *material)
        }));

        let mut reopened =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene).unwrap();
        reopened.load_objects(track.objects, track.object_scene, track.track_geometry);
        reopened.load_textures(track.texture_catalog);
        reopened.edges = track.edges;
        assert_eq!(reopened.selected_edge, None);
        assert!(!reopened.has_unsaved_changes());
        assert_eq!(
            reopened.edges.as_ref().unwrap().serialize().unwrap(),
            edited
        );
        let from_reopened = reopened.stage_track(reopened_stage.path()).unwrap();
        assert_eq!(
            fs::read(from_reopened.join("GameData/Track/coastal.edg")).unwrap(),
            edited
        );

        // Undo both topology edits: the staged EDG returns to the exact source
        // bytes and the document is clean. Redo restores the same edited bytes
        // and staging still passes the barrier checks.
        document.undo();
        document.undo();
        assert_eq!(document.selected_edge, Some(81));
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            source_bytes
        );
        assert!(!document.has_unsaved_changes());
        let reverted = document.stage_track(staged.path()).unwrap();
        assert_eq!(
            fs::read(reverted.join("GameData/Track/coastal.edg")).unwrap(),
            source_bytes
        );
        let reverted_track = Installation::discover(&reverted)
            .unwrap()
            .load("coastal")
            .unwrap();
        assert_eq!(
            reverted_track.edges.unwrap().serialize().unwrap(),
            source_bytes
        );
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        document.redo();
        document.redo();
        assert_eq!(document.selected_edge, Some(79));
        assert!(document.has_unsaved_changes());
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            edited
        );
        let redone = document.stage_track(staged.path()).unwrap();
        assert_eq!(
            fs::read(redone.join("GameData/Track/coastal.edg")).unwrap(),
            edited
        );
        let redone_track = Installation::discover(&redone)
            .unwrap()
            .load("coastal")
            .unwrap();
        assert_eq!(
            redone_track.edges.as_ref().unwrap().serialize().unwrap(),
            edited
        );
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        // A replacement remains valid after reopening and survives another
        // staging cycle with the same survivor bytes.
        let mut reopened = Document::new(
            redone_track.root,
            redone_track.files,
            redone_track.camera_bytes,
            &redone_track.scene,
        )
        .unwrap();
        reopened.load_objects(
            redone_track.objects,
            redone_track.object_scene,
            redone_track.track_geometry,
        );
        reopened.load_textures(redone_track.texture_catalog);
        reopened.edges = redone_track.edges;
        assert_eq!(
            reopened
                .replace_edges(&[EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x40),
                }])
                .unwrap(),
            [0]
        );
        let replaced = reopened.edges.as_ref().unwrap().serialize().unwrap();
        let replacement_stage = reopened.stage_track(staged.path()).unwrap();
        assert_eq!(
            fs::read(replacement_stage.join("GameData/Track/coastal.edg")).unwrap(),
            replaced
        );
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
    }

    #[test]
    fn collision_topology_barrier_diagnostics_keep_manual_edits_unpublished() {
        use crate::{import::Installation, validation::Severity};

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = collision_topology_staging_fixture(source.path(), &[]);
        // Recorded before the edit and verified after every operation below.
        let source_hashes = tree_fingerprint(source.path());
        let source_bytes = document.edges.as_ref().unwrap().serialize().unwrap();
        let source_count = document.edges.as_ref().unwrap().len();
        let removed = document.edges.as_ref().unwrap().get(20).unwrap();
        assert!(!document.has_unsaved_changes());

        assert_eq!(document.delete_edges(&[20]).unwrap(), [20]);
        let edited = document.edges.as_ref().unwrap().serialize().unwrap();
        assert_ne!(edited, source_bytes);
        assert!(document.has_unsaved_changes());
        assert_eq!(tree_fingerprint(source.path()), source_hashes);

        let error = document.stage_track(staging.path()).unwrap_err();
        let failed = error
            .downcast_ref::<crate::validation::ValidationFailed>()
            .unwrap_or_else(|| panic!("unexpected error: {error:#}"));
        assert!(!failed.report.publishable);
        let errors: Vec<_> = failed
            .report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .collect();
        assert!(!errors.is_empty(), "{:#?}", failed.report.diagnostics);
        assert!(
            errors
                .iter()
                .all(|diagnostic| diagnostic.code.starts_with("barrier_")),
            "geometry must remain valid: {:#?}",
            failed.report.diagnostics
        );
        assert!(
            errors.iter().any(|diagnostic| {
                diagnostic.code == "barrier_missing"
                    && diagnostic.sample_index == Some(10)
                    && diagnostic.object.as_deref() == Some("right")
            }),
            "{:#?}",
            failed.report.diagnostics
        );
        // The kept package carries the manually authored sequence. Staging
        // must not regenerate the deleted barrier away.
        assert_eq!(
            fs::read(failed.package.join("GameData/Track/coastal.edg")).unwrap(),
            edited
        );
        assert_eq!(document.edges.as_ref().unwrap().len(), source_count - 1);
        assert!(
            document
                .edges
                .as_ref()
                .unwrap()
                .iter()
                .all(|(_, edge)| edge != removed),
            "the manual deletion is still authoritative"
        );
        assert!(document.has_unsaved_changes());
        assert!(document.has_edge_changes());
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
        // Nothing was published beside the retained diagnostic package.
        assert!(
            fs::read_dir(staging.path())
                .unwrap()
                .flatten()
                .all(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    !name.starts_with("track-") && !name.ends_with(".zip")
                })
        );

        // Undo restores the package barrier; the same staging path publishes
        // and the reopened file is byte-identical to the source.
        document.undo();
        assert_eq!(
            document.edges.as_ref().unwrap().serialize().unwrap(),
            source_bytes
        );
        assert!(!document.has_unsaved_changes());
        let published = document.stage_track(staging.path()).unwrap();
        assert_eq!(
            fs::read(published.join("GameData/Track/coastal.edg")).unwrap(),
            source_bytes
        );
        let reopened = Installation::discover(&published)
            .unwrap()
            .load("coastal")
            .unwrap();
        assert_eq!(reopened.edges.unwrap().serialize().unwrap(), source_bytes);
        assert_eq!(tree_fingerprint(source.path()), source_hashes);
    }

    #[test]
    fn failed_working_preparation_preserves_document_state() {
        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        document.select(0);
        let initial = state_snapshot(&document);
        let revision = document.revision();
        let undo = document.undo.len();
        let redo = document.redo.len();

        let mut working = document.working_state();
        working.move_camera(0, [5.0, 5.0, 5.0]).unwrap();
        working.edit_object(2, ObjectEdit::Delete).unwrap();
        let error = working
            .edit_object(2, ObjectEdit::Move([0.0; 3]))
            .unwrap_err();
        assert_eq!(error.to_string(), "Object does not exist");
        assert!(
            working
                .move_camera(1, [0.0; 3])
                .unwrap_err()
                .is::<EditConflict>()
        );
        drop(working);

        assert_eq!(document.revision(), revision);
        assert_eq!(document.undo.len(), undo);
        assert_eq!(document.redo.len(), redo);
        assert_eq!(state_snapshot(&document), initial);
        assert_eq!(document.selected, Some(0));
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    fn working_state_validates_sequential_targets_and_groups() {
        let source = tempfile::tempdir().unwrap();
        let mut document = batch_fixture(source.path());
        let initial = state_snapshot(&document);

        let mut working = document.working_state();
        assert!(
            working
                .edit_object(0, ObjectEdit::Move([30.0, 0.0, 30.0]))
                .unwrap()
                .changed
        );
        let rotated = working
            .edit_object(1, ObjectEdit::Rotate([0.0, 90.0, 0.0]))
            .unwrap();
        let rotated = rotated.object.unwrap();
        assert_eq!(rotated.transform.position, [30.0, 0.0, 30.0]);
        assert_eq!(rotated.transform.rotation_degrees, [0.0, 90.0, 0.0]);
        assert_eq!(
            working
                .replace_edges(&[collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x20),
                }])
                .unwrap(),
            [0]
        );
        assert_eq!(
            working
                .replace_edges(&[collision_edges::EdgeReplacement {
                    id: 0,
                    endpoints: None,
                    material: Some(0x30),
                }])
                .unwrap(),
            [0]
        );
        assert!(
            working
                .assign_surfaces(
                    &[SurfaceAssignment {
                        first_section: 0,
                        end_section: 2,
                        surface_type: 5,
                    }],
                    &[],
                )
                .unwrap()
                .0
        );
        let (changed, surfaces) = working
            .assign_surfaces(
                &[SurfaceAssignment {
                    first_section: 1,
                    end_section: 3,
                    surface_type: 3,
                }],
                &[],
            )
            .unwrap();
        assert!(changed);
        assert_eq!(surfaces[1].surface_type, 3);
        assert!(working.edit_object(2, ObjectEdit::Delete).unwrap().changed);
        assert!(
            working
                .edit_object(2, ObjectEdit::Rotate([0.0; 3]))
                .is_err()
        );
        working.finish().commit(&mut document);

        assert_eq!(document.revision(), 1);
        assert_eq!(document.undo.len(), 1);
        document.undo();
        assert_eq!(state_snapshot(&document), initial);
    }

    #[test]
    #[ignore = "requires an isolated Alps copy and an on-disk GLB fixture; modifies the given installation"]
    fn installed_alps_import_save_in_place() {
        use crate::{import::Installation, object_import::Prepared, objects::MeshKey};

        let installation = std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap();
        let fixture = std::env::var_os("TRACK_EDITOR_TEST_GLB").unwrap();
        let track = Installation::discover(Path::new(&installation))
            .unwrap()
            .load("alps")
            .unwrap();
        let mut document = Document::new(
            track.root.clone(),
            track.files.clone(),
            track.camera_bytes,
            &track.scene,
        )
        .unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);

        let prepared = Arc::new(Prepared::new(&fs::read(fixture).unwrap()).unwrap());
        let document_id = document.id.to_string();
        let (asset, _placement) = document
            .import_object(
                &document_id,
                0,
                &prepared,
                &Bindings::new(),
                [-146.6, 0.3, 224.9],
                [0.0; 3],
            )
            .unwrap();
        let tag = asset.tag;
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.saved.len(), 3, "{:?}", report.saved);

        let reopened = Installation::discover(Path::new(&installation))
            .unwrap()
            .load("alps")
            .unwrap();
        assert!(reopened.imported_tags.contains(&tag));
        assert!(reopened.objects.iter().any(|object| {
            object.source == MeshKey::Scn(tag) && object.transform.position == [-146.6, 0.3, 224.9]
        }));
        assert!(!document.has_unsaved_changes());
    }

    #[test]
    #[ignore = "requires an installed copy of Alps"]
    fn installed_alps_resources_save_round_trip() {
        use crate::{import::Installation, objects::MeshKey};
        use nfs_formats::{
            crp::{Crp, tags},
            refpack::maybe_decompress,
        };

        let installation = std::env::var_os("TRACK_EDITOR_TEST_INSTALLATION").unwrap();
        let track = Installation::discover(Path::new(&installation))
            .unwrap()
            .load("alps")
            .unwrap();
        let copy = tempfile::tempdir().unwrap();
        let root = copy.path().canonicalize().unwrap();
        let original_crp = track.track_geometry.clone();
        let original_scn = track.object_scene.clone().unwrap();
        let geometry_path = write_resource(&root, &track.files.geometry, &original_crp);
        let scene_path = write_resource(
            &root,
            track.files.object_scene.as_deref().unwrap(),
            &original_scn,
        );
        let camera_path = write_resource(
            &root,
            track.files.camera_scene.as_deref().unwrap(),
            &track.camera_bytes,
        );
        let input = maybe_decompress(&original_crp).unwrap();
        let crp = Crp::parse(&input).unwrap();
        let articles = crp.articles(&input).unwrap();
        let mut document =
            Document::new(root, track.files, track.camera_bytes, &track.scene).unwrap();
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        let mut placed = None;
        let mut baked = None;
        let mut deleted = None;
        for object in document.objects() {
            let MeshKey::Crp(index) = object.source else {
                continue;
            };
            let article = &articles[index];
            if article.find(tags::TR, 0).is_some() {
                placed.get_or_insert((object.id, index));
            } else if article.level(tags::ANQT).is_none() {
                if baked.is_none() {
                    baked = Some((object.id, index));
                } else {
                    deleted.get_or_insert((object.id, index));
                }
            }
        }
        let (placed_id, placed_index) = placed.unwrap();
        let (baked_id, baked_index) = baked.unwrap();
        let (deleted_id, deleted_index) = deleted.unwrap();
        let mut expected = Vec::new();
        for (id, index) in [(placed_id, placed_index), (baked_id, baked_index)] {
            let position = document.object(id).unwrap().transform.position;
            document
                .edit_object(
                    id,
                    ObjectEdit::Move([position[0] + 15.0, position[1] + 5.0, position[2]]),
                )
                .unwrap();
            document
                .edit_object(id, ObjectEdit::Rotate([10.0, 25.0, -5.0]))
                .unwrap();
            expected.push((index, document.object(id).unwrap().model()));
        }
        document
            .edit_object(deleted_id, ObjectEdit::Delete)
            .unwrap();
        document
            .edit_object(0, ObjectEdit::Rotate([0.0, 90.0, 0.0]))
            .unwrap();
        document.edit_object(1, ObjectEdit::Delete).unwrap();
        document.select(0);
        let [x, y, z] = document.cameras[0].position;
        document.move_selected([x, y + 20.0, z]).unwrap();
        let report = document.save_changes();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(
            report.saved,
            [
                camera_path.as_path(),
                scene_path.as_path(),
                geometry_path.as_path()
            ]
        );
        assert!(!document.has_unsaved_changes());
        let output = fs::read(&geometry_path).unwrap();
        let exported = Crp::parse(&output).unwrap();
        let staged_articles = exported.articles(&output).unwrap();
        assert_eq!(staged_articles.len(), articles.len());
        for (index, model) in expected {
            let before = crp.article_geometry(&input, &articles[index]).unwrap();
            let after = exported
                .article_geometry(&output, &staged_articles[index])
                .unwrap();
            let world = after
                .transform
                .map_or(glam::Mat4::IDENTITY, |m| glam::Mat4::from_cols_array(&m));
            assert_eq!(before.primitives.len(), after.primitives.len());
            for (old, new) in before.primitives.iter().zip(after.primitives) {
                let expected = model.transform_point3(old.positions[0].into());
                let actual = world.transform_point3(new.positions[0].into());
                assert!((expected - actual).length() < 0.002);
            }
        }
        assert!(
            exported
                .article_geometry(&output, &staged_articles[deleted_index])
                .unwrap()
                .primitives
                .is_empty()
        );
        for (index, before) in articles.iter().enumerate() {
            if [placed_index, baked_index, deleted_index].contains(&index) {
                continue;
            }
            let after = &staged_articles[index];
            assert_eq!(before.parts, after.parts);
            for entry in &before.parts {
                assert_eq!(
                    crp.entry_data(&input, entry).unwrap(),
                    exported.entry_data(&output, entry).unwrap()
                );
            }
        }
        for _ in 0..8 {
            document.undo();
        }
        assert_eq!(
            document.save_changes().saved,
            [
                camera_path.as_path(),
                scene_path.as_path(),
                geometry_path.as_path()
            ]
        );
        assert_eq!(fs::read(geometry_path).unwrap(), original_crp);
        assert_eq!(fs::read(scene_path).unwrap(), original_scn);
    }
}
