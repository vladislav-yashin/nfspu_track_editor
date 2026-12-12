use anyhow::{Context, Result, ensure};
use nfs_formats::scn::{ElementKind, Scene};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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
    file_transaction::{self, PendingWrite},
    import::TrackFiles,
    object_import::{self, Asset, Bindings, Prepared},
    objects::{LibraryAsset, MeshKey, Object, Transform},
    textures::{Replacements, TextureCatalog, TexturePixels, TexturePreview, TextureState},
    track_loader::InstalledPackage,
};

#[path = "document_circuit_update.rs"]
pub(crate) mod circuit_update;
#[path = "document_gameplay.rs"]
mod gameplay;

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
    Edges(collision_edges::EdgeEdit),
    Compound(Vec<Edit>),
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
        before: Option<Transform>,
        after: Option<Transform>,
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
        ids: Vec<usize>,
        before: Transform,
        after: Transform,
    },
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
    object_scene: Option<Vec<u8>>,
    track_geometry: Vec<u8>,
    circuit_road: Option<Arc<circuit_update::CircuitRoad>>,
    circuit_road_generation: u64,
    pub edges: Option<CollisionEdges>,
    gameplay: Arc<gameplay::GameplayEdits>,
    saved_cameras: Option<Saved<Vec<Position>>>,
    saved_scene: Option<Saved<Vec<Option<Transform>>>>,
    saved_geometry: Option<Saved<BTreeMap<usize, Option<Transform>>>>,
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
            object_scene: None,
            track_geometry: Vec::new(),
            circuit_road: None,
            circuit_road_generation: 0,
            edges: None,
            gameplay: Arc::default(),
            saved_cameras: None,
            saved_scene: None,
            saved_geometry: None,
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
            object_scene: self.object_scene.clone(),
            track_geometry: self.track_geometry.clone(),
            circuit_road: self.circuit_road.clone(),
            circuit_road_generation: self.circuit_road_generation,
            edges: self.edges.clone(),
            gameplay: Arc::clone(&self.gameplay),
            saved_cameras: None,
            saved_scene: None,
            saved_geometry: None,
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
        let ids = self.commit_import(vec![asset], transform)?;
        Ok((self.assets.last().unwrap(), ids[0]))
    }

    pub fn import_object_groups(
        &mut self,
        document_id: &str,
        revision: u64,
        prepared: &Arc<Prepared>,
        bindings: &Bindings,
        options: object_import::SplitOptions,
        transform: Transform,
    ) -> Result<(Vec<u32>, Vec<usize>, object_import::SplitPlan)> {
        self.check_revision(document_id, revision)?;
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
        let ids = self.commit_import(assets, transform)?;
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
                    MeshKey::Crp(_) | MeshKey::Retired => None,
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

    fn commit_import(&mut self, assets: Vec<Asset>, transform: Transform) -> Result<Vec<usize>> {
        let assets: Vec<_> = assets.into_iter().map(Arc::new).collect();
        let mut imports = self.imports.clone();
        imports.extend(assets.iter().cloned());
        crate::crp_export::append_assets(&self.track_geometry, &imports)?;
        let texture_count: usize = self.imports.iter().map(|asset| asset.textures.len()).sum();
        let first_texture = self.textures.as_ref().unwrap().source_count() + texture_count;
        let first_placement = self.objects.len();
        let group = (assets.len() > 1).then_some(first_placement);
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

    fn prepare_object_edit(&self, id: usize, edit: ObjectEdit) -> Result<PreparedObjectEdit> {
        let object = self.object(id).context("Object does not exist")?;
        let before = object.transform;
        let after = match edit {
            ObjectEdit::Move(position) => {
                ensure!(
                    position.iter().all(|axis| axis.is_finite()),
                    "Object coordinates must be finite numbers"
                );
                Some(Transform { position, ..before })
            }
            ObjectEdit::Rotate(rotation) => {
                ensure!(
                    rotation.iter().all(|axis| axis.is_finite()),
                    "Object rotation angles must be finite numbers"
                );
                Some(Transform {
                    rotation_degrees: normalize_rotation(rotation),
                    ..before
                })
            }
            ObjectEdit::Delete => None,
        };
        let changed = Some(before) != after;
        let edit = changed.then(|| {
            if let (Some(group), Some(after)) = (object.model_group, after) {
                let ids = self
                    .objects()
                    .filter(|member| member.model_group == Some(group))
                    .map(|member| member.id)
                    .collect();
                Edit::GroupTransform { ids, before, after }
            } else {
                Edit::Object {
                    id,
                    before: Some(before),
                    after,
                }
            }
        });
        Ok(PreparedObjectEdit { edit, changed })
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
            after: Some(transform),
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

    pub fn selected_camera(&self) -> Option<&Camera> {
        self.selected.and_then(|id| self.cameras.get(id))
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
                if let Some(transform) = state {
                    object.transform = transform;
                }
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
            Edit::GroupTransform {
                ref ids,
                before,
                after,
            } => {
                for &id in ids {
                    self.objects[id].transform = if forward { after } else { before };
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
        self.has_in_place_changes() || self.has_edge_changes() || self.gameplay.changed()
    }

    /// Compares the state that the batch edit allowlist can change. Revision,
    /// history, textures, assets and imports are excluded. The dense edge
    /// selection is included: a topology edit can change it even when the
    /// serialized EDG bytes return to their initial value.
    fn editable_state_differs(&self, other: &Self) -> bool {
        self.cameras.len() != other.cameras.len()
            || self.camera_positions().ne(other.camera_positions())
            || self.objects.len() != other.objects.len()
            || self
                .objects
                .iter()
                .zip(&other.objects)
                .any(|(a, b)| a.deleted != b.deleted || a.transform != b.transform)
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
            && (self.cameras_changed()
                || objects_changed(self.scene_objects(), &self.saved_scene)
                || self.geometry_objects_changed()
                || self.textures_changed()
                || self.imports_changed())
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
            || (self.gameplay.changed() && self.textures.is_some())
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
                &self.files.id,
                &self.objects,
                circuit.use_imported_road,
            )
            .with_context(|| format!("Circuit geometry {}", self.files.geometry.display()))?
        } else {
            (crp, Default::default())
        };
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
        let report = if distributable {
            crate::validation::validate_distributable(snapshot.path(), &self.files.id)
        } else {
            crate::validation::validate(&input)
        };
        crate::validation::write_report(snapshot.path(), &report)?;
        Ok(StagedTrack { snapshot, report })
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
        if self.gameplay.changed() || imports_changed || self.geometry_objects_changed() {
            add_edit(
                self.files.geometry.as_path(),
                self.gameplay_geometry_bytes()?,
            )?;
        }
        if imports_changed || self.textures_changed() {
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
        for (native, name) in package.manifest.files() {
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
        let report = crate::validation::validate_distributable(snapshot.path(), &self.files.id);
        Ok(StagedTrack { snapshot, report })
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
        } = match &installed {
            Some(package) if !self.is_generated_circuit() => {
                self.prepare_installed_export(package, parent)?
            }
            _ => self.prepare_track_snapshot(
                parent,
                &[],
                crate::validation::DEFAULT_RACER_COUNT,
                true,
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
        match installed {
            Some(package) => crate::enhanced_export::export_installed(
                snapshot.path(),
                package.manifest,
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
        }
    }

    /// Validate the active document's staged output without publishing it.
    pub fn validate_staged_for(
        &self,
        parent: &Path,
        targets: &[crate::circuit_registration::Target],
        racer_count: usize,
    ) -> Result<(crate::validation::ValidationReport, PathBuf)> {
        let staged = self.prepare_track_snapshot(parent, targets, racer_count, false)?;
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
        crate::crp_export::append_assets(&crp, &self.imports)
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
        let fsh = crate::fsh_export::append_entries(catalog.source(), textures)?;
        let fsh = crate::fsh_export::write(&fsh, &self.current_replacements())?;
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
        let mut report = SaveReport::default();
        if self.circuit_road.is_some() {
            report
                .failed
                .push("Stage the regenerated circuit to save its changes".to_owned());
            return report;
        }
        let imports_changed = self.imports_changed();
        let scene_changed = objects_changed(self.scene_objects(), &self.saved_scene);
        let geometry_changed = self.geometry_objects_changed();
        let textures_changed = self.textures_changed();
        let mut prepared = Vec::new();
        let result = (|| -> Result<()> {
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
            if geometry_changed || imports_changed {
                let expected = self
                    .saved_geometry
                    .as_ref()
                    .map_or_else(|| self.track_geometry.clone(), |saved| saved.bytes.clone());
                push_prepared(
                    &mut prepared,
                    SavedResource::Geometry,
                    &self.installation,
                    &self.files.geometry,
                    expected,
                    self.geometry_bytes(),
                )?;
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
                    self.saved_geometry = Some(Saved { state, bytes });
                }
                SavedResource::Textures => {
                    let state = self.current_replacements();
                    self.saved_textures = Some(Saved { state, bytes });
                }
            }
        }
        self.saved_imports = self.imports.clone();
        report.saved = paths;
        report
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

fn object_state(object: &Object) -> Option<Transform> {
    (!object.deleted).then_some(object.transform)
}

fn objects_changed<'a>(
    mut objects: impl Iterator<Item = &'a Object>,
    saved: &Option<Saved<Vec<Option<Transform>>>>,
) -> bool {
    match saved {
        Some(saved) => objects.map(object_state).ne(saved.state.iter().copied()),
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

    pub(crate) fn minimal_crp() -> Vec<u8> {
        fn level(tag: &[u8; 4], a: u32, b: u32, c: u32) -> [u8; 16] {
            let mut entry = [0; 16];
            entry[..4].copy_from_slice(tag);
            entry[4..8].copy_from_slice(&a.to_le_bytes());
            entry[8..12].copy_from_slice(&b.to_le_bytes());
            entry[12..16].copy_from_slice(&c.to_le_bytes());
            entry
        }
        fn part(index: u16, tag: &[u8; 2], a: u32, b: u32, c: u32) -> [u8; 16] {
            let mut entry = [0; 16];
            entry[..2].copy_from_slice(&index.to_le_bytes());
            entry[2..4].copy_from_slice(tag);
            entry[4..8].copy_from_slice(&a.to_le_bytes());
            entry[8..12].copy_from_slice(&b.to_le_bytes());
            entry[12..16].copy_from_slice(&c.to_le_bytes());
            entry
        }

        let mut file = b"karT".to_vec();
        file.extend(58u32.to_le_bytes());
        file.extend(2u32.to_le_bytes());
        file.extend(1u32.to_le_bytes());
        file.extend(level(b"itrA", 26, 2, 2));
        file.extend(part(0, b"tm", (76 << 8) | 3, 1, 48));
        file.extend(level(b"esaB", 112 << 8, 0, 108));
        file.extend(level(b"emaN", 5 << 8, 0, 204));

        let mut material = vec![0; 76];
        material[4..8].copy_from_slice(&4u32.to_le_bytes());
        material[16..22].copy_from_slice(b"Opaque");
        material[40..44].copy_from_slice(b"base");
        file.extend(material);
        file.extend([0; 112]);
        file.extend(b"test\0");
        file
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
            vec![vec![crate::crp_export::NewPart::level(
                nfs_formats::crp::tags::NAME,
                b"Template\0".to_vec(),
            )]],
            vec![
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
        let loader = fs::read(root.join(enhanced_export::LOADER)).unwrap();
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
        use crate::crp_export::{NewPart, copy_parts, primitive_parts, sort_parts};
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
            crate::crp_export::static_circuit(&raw_geometry, id, &[], false).unwrap();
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
