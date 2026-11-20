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

use crate::import::{SCENE_PATH, TRACK_ID};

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

pub struct Document {
    id: Uuid,
    revision: u64,
    pub selected: Option<usize>,
    pub cameras: Vec<Camera>,
    undo: Vec<Move>,
    redo: Vec<Move>,
    installation: PathBuf,
    original: Vec<u8>,
}

#[derive(Serialize)]
pub struct EditorContext {
    document_id: Option<String>,
    track_id: Option<&'static str>,
    revision: Option<u64>,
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
    pub fn new(installation: PathBuf, original: Vec<u8>, scene: &Scene) -> Result<Self> {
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
            original,
        })
    }

    pub fn context(document: Option<&Self>) -> EditorContext {
        EditorContext {
            document_id: document.map(|document| document.id.to_string()),
            track_id: document.map(|_| TRACK_ID),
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
        if request.document_id.parse::<Uuid>().ok() != Some(self.id)
            || request.expected_revision != self.revision
            || self.selected != Some(request.camera_id)
        {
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
            self.cameras[movement.id].position = movement.after;
            self.undo.push(movement);
            self.redo.clear();
            self.revision += 1;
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
        if let Some(movement) = self.undo.pop() {
            self.cameras[movement.id].position = movement.before;
            self.redo.push(movement);
            self.revision += 1;
        }
    }

    pub fn redo(&mut self) {
        if let Some(movement) = self.redo.pop() {
            self.cameras[movement.id].position = movement.after;
            self.undo.push(movement);
            self.revision += 1;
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
        let staging = staging
            .canonicalize()
            .context("Cannot open the staging folder")?;
        let destination = staging.join(SCENE_PATH);
        for component in ["", "GameData", "GameData/Track", SCENE_PATH] {
            let candidate = staging.join(component);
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
        }
        let bytes = self.exported_bytes()?;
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
mod tests {
    use super::*;

    const SOURCE: &str = "CAMERA_ELEMENT 4\r\n\t1.000  2\t3.00\r\n1 0 0 0 1 0 0 0 1\r\nFirst\r\n\r\nTRIGGER_ELEMENT 5\r\n4 5 6\r\n1 0 0 0 1 0 0 0 1\r\n\r\nCAMERA_ELEMENT 4\r\n7 8 9\r\n1 0 0 0 1 0 0 0 1\r\nSecond";

    fn document(root: &Path) -> Document {
        Document::new(
            root.canonicalize().unwrap(),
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
        let original = source.path().join(SCENE_PATH);
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::write(&original, SOURCE).unwrap();
        let mut document = document(source.path());
        let path = document.export(staging.path()).unwrap();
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
}
