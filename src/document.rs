use anyhow::{Context, Result, ensure};
use nfs_formats::scn::{ElementKind, Scene};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
};
use uuid::Uuid;

use crate::{
    import::TrackFiles,
    objects::{Object, Transform},
};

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
    Object {
        id: usize,
        before: Option<Transform>,
        after: Option<Transform>,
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

pub struct Document {
    id: Uuid,
    revision: u64,
    pub selected: Option<usize>,
    pub cameras: Vec<Camera>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    installation: PathBuf,
    files: TrackFiles,
    original: Vec<u8>,
    objects: Vec<Object>,
    object_scene: Option<Vec<u8>>,
    track_geometry: Vec<u8>,
}

#[derive(Serialize)]
pub struct EditorContext<'a> {
    pub document_id: Option<String>,
    pub track_id: Option<&'a str>,
    pub revision: Option<u64>,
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
            cameras,
            undo: Vec::new(),
            redo: Vec::new(),
            installation,
            files,
            original,
            objects: Vec::new(),
            object_scene: None,
            track_geometry: Vec::new(),
        })
    }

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

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.objects.iter().filter(|object| !object.deleted)
    }

    pub fn object(&self, id: usize) -> Option<&Object> {
        self.objects.get(id).filter(|object| !object.deleted)
    }

    pub fn check_revision(&self, document_id: &str, revision: u64) -> Result<()> {
        if document_id.parse::<Uuid>().ok() != Some(self.id) || revision != self.revision {
            return Err(EditConflict.into());
        }
        Ok(())
    }

    pub fn edit_object(&mut self, id: usize, edit: ObjectEdit) -> Result<ObjectEditResult<'_>> {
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
                    rotation_degrees: rotation.map(|axis| {
                        let angle = axis % 360.0;
                        if angle >= 180.0 {
                            angle - 360.0
                        } else if angle < -180.0 {
                            angle + 360.0
                        } else {
                            angle
                        }
                    }),
                    ..before
                })
            }
            ObjectEdit::Delete => None,
        };
        let changed = Some(before) != after;
        if changed {
            self.commit(Edit::Object {
                id,
                before: Some(before),
                after,
            });
        }
        Ok(ObjectEditResult {
            revision: self.revision,
            object: self.object(id),
            changed,
        })
    }

    pub fn track_id(&self) -> &str {
        &self.files.id
    }

    pub fn context(document: Option<&Self>) -> EditorContext<'_> {
        EditorContext {
            document_id: document.map(|document| document.id.to_string()),
            track_id: document.map(Self::track_id),
            revision: document.map(|document| document.revision),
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
        self.move_selected(request.position)
    }

    pub fn move_selected(&mut self, position: Position) -> Result<MoveResult> {
        validate_position(position)?;
        let camera = self.selected_camera().context("Select a camera first")?;
        let changed = camera.position != position;
        if changed {
            let movement = Move {
                id: camera.id,
                before: camera.position,
                after: position,
            };
            self.commit(Edit::Camera(movement));
        }
        Ok(MoveResult {
            revision: self.revision,
            position,
            changed,
        })
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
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
        }
    }

    fn exported_bytes(&self) -> Result<Vec<u8>> {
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
            Scene::parse(std::str::from_utf8(&bytes)?).context("Cannot reparse staged scene")?;
        ensure!(
            parsed
                .of_kind(&ElementKind::Camera)
                .map(|camera| camera.position)
                .eq(self.cameras.iter().map(|camera| camera.position)),
            "Staged camera coordinates did not round-trip"
        );
        Ok(bytes)
    }

    pub fn export(&self, staging: &Path) -> Result<PathBuf> {
        self.stage(staging, &self.files.camera_scene, || self.exported_bytes())
    }

    pub fn has_object_scene(&self) -> bool {
        self.object_scene.is_some()
    }

    pub fn export_object_scene(&self, staging: &Path) -> Result<PathBuf> {
        let (path, source) = self
            .files
            .object_scene
            .as_ref()
            .zip(self.object_scene.as_ref())
            .context("No forward object scene")?;
        self.stage(staging, path, || {
            crate::objects::write_scn(source, &self.objects)
        })
    }

    pub fn export_track_geometry(&self, staging: &Path) -> Result<PathBuf> {
        self.stage(staging, &self.files.geometry, || {
            crate::crp_export::write(&self.track_geometry, &self.objects)
        })
    }

    fn stage(
        &self,
        staging: &Path,
        path: &Path,
        bytes: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<PathBuf> {
        let staging = staging
            .canonicalize()
            .context("Cannot open the staging folder")?;
        let destination = staging.join(path);
        for candidate in destination.ancestors() {
            match fs::symlink_metadata(&candidate) {
                Ok(_) => {
                    let resolved = candidate.canonicalize()?;
                    ensure!(
                        !resolved.starts_with(&self.installation),
                        "Export destination is inside the source installation"
                    );
                    ensure!(
                        resolved.starts_with(&staging),
                        "Export destination resolves outside the staging folder"
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("Cannot inspect the export destination"),
            }
            if candidate == staging {
                break;
            }
        }
        let bytes = bytes()?;
        let parent = destination.parent().context("Invalid export path")?;
        fs::create_dir_all(parent).context("Cannot create the staged track folder")?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).context("Cannot create the temporary scene")?;
        temporary
            .write_all(&bytes)
            .context("Cannot write the staged scene")?;
        temporary
            .as_file()
            .sync_all()
            .context("Cannot flush the staged scene")?;
        temporary
            .persist(&destination)
            .context("Cannot publish the staged scene")?;
        Ok(destination)
    }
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
        camera_scene: "GameData/Track/Coastal_Cameras.scn".into(),
        object_scene: Some("GameData/Track/Coastal_FStart.scn".into()),
        geometry: "GameData/Track/Coastal.crp".into(),
    }
}

#[cfg(test)]
mod tests {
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
    fn export_preserves_every_untouched_byte_and_protects_source() {
        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let original = source.path().join("GameData/Track/Coastal_Cameras.scn");
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::write(&original, SOURCE).unwrap();
        let mut document = document(source.path());
        let path = document.export(staging.path()).unwrap();
        assert_eq!(
            path,
            staging
                .path()
                .canonicalize()
                .unwrap()
                .join("GameData/Track/Coastal_Cameras.scn")
        );
        assert_eq!(fs::read(&path).unwrap(), SOURCE.as_bytes());
        document.select(0);
        document.move_selected([12.25, 2.0, 3.0]).unwrap();
        let changed = SOURCE.replacen("1.000", "12.25", 1);
        document.export(staging.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), changed.as_bytes());
        assert!(document.export(source.path()).is_err());
        assert_eq!(fs::read(original).unwrap(), SOURCE.as_bytes());
        document.undo();
        document.export(staging.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), SOURCE.as_bytes());
    }

    #[cfg(windows)]
    #[test]
    fn failed_publish_preserves_the_previous_scene() {
        use std::os::windows::fs::OpenOptionsExt;

        let source = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let staged = document.export(staging.path()).unwrap();
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&staged)
            .unwrap();
        document.select(0);
        document.move_selected([12.25, 2.0, 3.0]).unwrap();
        assert!(
            document
                .export(staging.path())
                .unwrap_err()
                .to_string()
                .contains("publish")
        );
        drop(locked);
        assert_eq!(fs::read(staged).unwrap(), SOURCE.as_bytes());
    }

    #[test]
    fn placed_objects_share_history_and_export_without_touching_other_records() {
        const FIRST: &str = "GEOM_ELEMENT 5\r\n1.000 2 3\r\n1 0 0\t0 1 0\t0 0 1\r\n0 1213419078 0 0 -1 1 1 61.5 61.5 61.5\r\nFirst\r\n";
        const SECOND: &str =
            "GEOM_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\n0 1213419078 0 0 -1 1 1 100\r\nSecond";
        let source = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let mut document = document(source.path());
        let original = format!("{SOURCE}\r\n\r\n{FIRST}{SECOND}").into_bytes();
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
        let staged = document.export_object_scene(stage.path()).unwrap();
        let track_folder = stage.path().canonicalize().unwrap().join("GameData/Track");
        assert_eq!(staged, track_folder.join("Coastal_FStart.scn"));
        assert_eq!(
            document.export_track_geometry(stage.path()).unwrap(),
            track_folder.join("Coastal.crp")
        );
        let expected = format!("{SOURCE}\r\n\r\n{}", FIRST.replace("1.000", "4"));
        assert_eq!(fs::read_to_string(&staged).unwrap(), expected);
        assert!(document.export_object_scene(source.path()).is_err());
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
        document.export_object_scene(stage.path()).unwrap();
        assert_eq!(fs::read(staged).unwrap(), original);
    }

    #[test]
    #[ignore = "requires an installed copy of Alps"]
    fn installed_alps_object_exports_round_trip() {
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
        let stage = tempfile::tempdir().unwrap();
        let original_crp = track.track_geometry.clone();
        let original_scn = track.object_scene.clone().unwrap();
        let input = maybe_decompress(&original_crp).unwrap();
        let crp = Crp::parse(&input).unwrap();
        let articles = crp.articles(&input).unwrap();
        let mut document = Document::new(
            track.root.clone(),
            track.files.clone(),
            track.camera_bytes,
            &track.scene,
        )
        .unwrap();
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
        let staged = document.export_track_geometry(stage.path()).unwrap();
        document.export_object_scene(stage.path()).unwrap();
        let output = fs::read(&staged).unwrap();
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
        assert_eq!(
            fs::read(track.root.join(&track.files.geometry)).unwrap(),
            original_crp
        );
        assert_eq!(
            fs::read(track.root.join(track.files.object_scene.as_ref().unwrap())).unwrap(),
            original_scn
        );
        for _ in 0..7 {
            document.undo();
        }
        document.export_track_geometry(stage.path()).unwrap();
        assert_eq!(fs::read(staged).unwrap(), original_crp);
    }
}
