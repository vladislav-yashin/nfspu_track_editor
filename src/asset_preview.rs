//! Read-only target validation and revision snapshots for asset previews.
//!
//! A preview request names one of three targets: a drawable library asset tag,
//! an existing placement ID, or an exact replaceable texture name. Lookups
//! resolve the effective mesh or pixels at the requested document revision and
//! own their data so callers can encode an image after releasing the editor
//! lock.

use crate::{document::Document, objects::MeshKey};
use serde_json::{Value, json};

/// Unvalidated fields of one preview target.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PreviewTargetRequest {
    /// `model` or `texture`.
    pub kind: String,
    /// Drawable library asset tag for a model preview.
    pub asset_tag: Option<u32>,
    /// Existing placement ID for a model preview.
    pub object_id: Option<usize>,
    /// Exact replaceable texture name for a texture preview.
    pub texture_name: Option<String>,
}

/// A preview target validated against its kind.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewTarget {
    LibraryModel { asset_tag: u32 },
    PlacedObject { object_id: usize },
    Texture { texture_name: String },
}

impl PreviewTargetRequest {
    /// Validates that the request names exactly one target of its declared kind.
    pub fn validate(&self) -> Result<PreviewTarget, AssetPreviewError> {
        let texture_name = self.texture_name.as_deref();
        match self.kind.as_str() {
            "model" => {
                if texture_name.is_some() {
                    return Err(AssetPreviewError::MismatchedKind {
                        kind: self.kind.clone(),
                        field: "texture_name",
                    });
                }
                match (self.asset_tag, self.object_id) {
                    (Some(asset_tag), None) => Ok(PreviewTarget::LibraryModel { asset_tag }),
                    (None, Some(object_id)) => Ok(PreviewTarget::PlacedObject { object_id }),
                    (Some(_), Some(_)) => Err(AssetPreviewError::AmbiguousModelTarget),
                    (None, None) => Err(AssetPreviewError::MissingTarget {
                        kind: self.kind.clone(),
                        expected: "asset_tag or object_id",
                    }),
                }
            }
            "texture" => {
                if self.asset_tag.is_some() {
                    return Err(AssetPreviewError::MismatchedKind {
                        kind: self.kind.clone(),
                        field: "asset_tag",
                    });
                }
                if self.object_id.is_some() {
                    return Err(AssetPreviewError::MismatchedKind {
                        kind: self.kind.clone(),
                        field: "object_id",
                    });
                }
                match texture_name {
                    Some(name) if !name.trim().is_empty() => Ok(PreviewTarget::Texture {
                        texture_name: name.to_owned(),
                    }),
                    _ => Err(AssetPreviewError::MissingTarget {
                        kind: self.kind.clone(),
                        expected: "texture_name",
                    }),
                }
            }
            kind => Err(AssetPreviewError::InvalidKind(kind.to_owned())),
        }
    }
}

/// A structured target or snapshot failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssetPreviewError {
    Conflict,
    InvalidKind(String),
    MismatchedKind {
        kind: String,
        field: &'static str,
    },
    AmbiguousModelTarget,
    MissingTarget {
        kind: String,
        expected: &'static str,
    },
    UnknownAsset(u32),
    UnknownObject(usize),
    UnknownTexture(String),
}

impl AssetPreviewError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Conflict => "conflict",
            Self::InvalidKind(_) => "invalid_target_kind",
            Self::MismatchedKind { .. } => "mismatched_target_kind",
            Self::AmbiguousModelTarget => "ambiguous_target",
            Self::MissingTarget { .. } => "missing_target",
            Self::UnknownAsset(_) => "unknown_asset",
            Self::UnknownObject(_) => "unknown_object",
            Self::UnknownTexture(_) => "unknown_texture",
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Conflict => {
                "The document or revision changed. Read the editor context again.".to_owned()
            }
            Self::InvalidKind(kind) => {
                format!("Unsupported asset preview kind {kind:?}; use model or texture")
            }
            Self::MismatchedKind { kind, field } => {
                format!("A {kind} preview does not accept {field}")
            }
            Self::AmbiguousModelTarget => {
                "Use either asset_tag or object_id for a model preview, not both".to_owned()
            }
            Self::MissingTarget { kind, expected } => {
                format!("A {kind} preview requires {expected}")
            }
            Self::UnknownAsset(asset_tag) => format!(
                "Asset tag {asset_tag} is not a drawable library asset in the active revision"
            ),
            Self::UnknownObject(object_id) => {
                format!("Object {object_id} does not exist in the active revision")
            }
            Self::UnknownTexture(name) => format!(
                "Texture {name:?} is not an effective replaceable texture in the active revision"
            ),
        }
    }

    /// The structured error returned by the MCP tool.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let code = self.code();
        let message = self.message();
        match self {
            Self::Conflict | Self::AmbiguousModelTarget => {
                json!({ "code": code, "message": message })
            }
            Self::InvalidKind(kind) => {
                json!({ "code": code, "message": message, "kind": kind })
            }
            Self::MismatchedKind { kind, field } => {
                json!({ "code": code, "message": message, "kind": kind, "field": field })
            }
            Self::MissingTarget { kind, expected } => {
                json!({ "code": code, "message": message, "kind": kind, "expected": expected })
            }
            Self::UnknownAsset(asset_tag) => {
                json!({ "code": code, "message": message, "asset_tag": asset_tag })
            }
            Self::UnknownObject(object_id) => {
                json!({ "code": code, "message": message, "object_id": object_id })
            }
            Self::UnknownTexture(texture_name) => {
                json!({ "code": code, "message": message, "texture_name": texture_name })
            }
        }
    }
}

impl std::fmt::Display for AssetPreviewError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for AssetPreviewError {}

/// Effective pixels of one replaceable texture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextureSnapshot {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub replaced: bool,
    /// Top-down, tightly packed RGBA pixels of the effective image.
    pub rgba: Vec<u8>,
}

/// The resolved data needed to render or encode one preview.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewSnapshot {
    LibraryModel {
        asset_tag: u32,
        mesh: MeshKey,
        name: String,
        fourcc: String,
    },
    PlacedObject {
        object_id: usize,
        mesh: MeshKey,
        name: String,
    },
    Texture(TextureSnapshot),
}

/// One target and context resolved at a document revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetPreviewSnapshot {
    pub document_id: String,
    pub track_id: String,
    pub revision: u64,
    pub target: PreviewSnapshot,
}

impl AssetPreviewSnapshot {
    /// Resolves one target against `document` at `expected_revision`.
    ///
    /// The returned snapshot owns its texture pixels, so callers can release
    /// the editor lock before encoding an image.
    pub fn resolve(
        document: &Document,
        document_id: &str,
        expected_revision: u64,
        request: &PreviewTargetRequest,
    ) -> Result<Self, AssetPreviewError> {
        let target = request.validate()?;
        document
            .check_revision(document_id, expected_revision)
            .map_err(|_| AssetPreviewError::Conflict)?;
        let target = match target {
            PreviewTarget::LibraryModel { asset_tag } => {
                let asset = document
                    .assets()
                    .iter()
                    .find(|asset| asset.tag == asset_tag)
                    .ok_or(AssetPreviewError::UnknownAsset(asset_tag))?;
                PreviewSnapshot::LibraryModel {
                    asset_tag,
                    mesh: MeshKey::Scn(asset_tag),
                    name: asset.name.clone(),
                    fourcc: asset.fourcc.clone(),
                }
            }
            PreviewTarget::PlacedObject { object_id } => {
                let object = document
                    .object(object_id)
                    .ok_or(AssetPreviewError::UnknownObject(object_id))?;
                PreviewSnapshot::PlacedObject {
                    object_id,
                    mesh: object.source,
                    name: object.name.clone(),
                }
            }
            PreviewTarget::Texture { texture_name } => {
                let preview = document
                    .texture_preview(&texture_name)
                    .ok_or_else(|| AssetPreviewError::UnknownTexture(texture_name.clone()))?;
                PreviewSnapshot::Texture(TextureSnapshot {
                    name: texture_name,
                    width: preview.state.width,
                    height: preview.state.height,
                    original_width: preview.state.original_width,
                    original_height: preview.state.original_height,
                    replaced: preview.state.replaced,
                    rgba: preview.rgba.to_vec(),
                })
            }
        };
        Ok(Self {
            document_id: document_id.to_owned(),
            track_id: document.track_id().to_owned(),
            revision: document.revision(),
            target,
        })
    }

    /// Fails with `conflict` when the document changed after the snapshot.
    pub fn check_current(&self, document: &Document) -> Result<(), AssetPreviewError> {
        document
            .check_revision(&self.document_id, self.revision)
            .map_err(|_| AssetPreviewError::Conflict)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Document, ObjectEdit},
        objects::MeshKey,
        textures::test_support,
    };
    use serde_json::json;
    use std::path::Path;

    const TAG: u32 = 1_213_419_078;

    fn fixture() -> Document {
        test_support::document(Path::new(""))
    }

    fn context(document: &Document) -> (String, u64) {
        let context = Document::context(Some(document));
        (context.document_id.unwrap(), context.revision.unwrap())
    }

    fn model_tag(asset_tag: u32) -> PreviewTargetRequest {
        PreviewTargetRequest {
            kind: "model".into(),
            asset_tag: Some(asset_tag),
            ..PreviewTargetRequest::default()
        }
    }

    fn model_object(object_id: usize) -> PreviewTargetRequest {
        PreviewTargetRequest {
            kind: "model".into(),
            object_id: Some(object_id),
            ..PreviewTargetRequest::default()
        }
    }

    fn texture(texture_name: &str) -> PreviewTargetRequest {
        PreviewTargetRequest {
            kind: "texture".into(),
            texture_name: Some(texture_name.into()),
            ..PreviewTargetRequest::default()
        }
    }

    #[test]
    fn library_model_lookup_resolves_the_asset_under_the_current_revision() {
        let document = fixture();
        let (document_id, revision) = context(&document);

        let snapshot =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &model_tag(TAG))
                .unwrap();
        assert_eq!(snapshot.document_id, document_id);
        assert_eq!(snapshot.track_id, "coastal");
        assert_eq!(snapshot.revision, revision);
        let PreviewSnapshot::LibraryModel {
            asset_tag,
            mesh,
            name,
            fourcc,
        } = &snapshot.target
        else {
            panic!("expected a library model snapshot");
        };
        assert_eq!(*asset_tag, TAG);
        assert_eq!(*mesh, MeshKey::Scn(TAG));
        assert_eq!(name.as_str(), "fixture");
        assert_eq!(fourcc.as_str(), "FNSH");

        snapshot.check_current(&document).unwrap();
        assert_eq!(document.revision(), revision);
        assert!(!document.can_undo());
    }

    #[test]
    fn placed_object_lookup_resolves_its_current_mesh() {
        let document = fixture();
        let (document_id, revision) = context(&document);
        let expected = document.object(0).unwrap();
        let expected_mesh = expected.source;
        let expected_name = expected.name.clone();

        let snapshot =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &model_object(0))
                .unwrap();
        let PreviewSnapshot::PlacedObject {
            object_id,
            mesh,
            name,
        } = &snapshot.target
        else {
            panic!("expected a placed object snapshot");
        };
        assert_eq!(*object_id, 0);
        assert_eq!(*mesh, expected_mesh);
        assert_eq!(*name, expected_name);
        snapshot.check_current(&document).unwrap();
    }

    #[test]
    fn texture_lookup_returns_effective_pixels_across_replacement_and_undo() {
        let mut document = fixture();
        let (document_id, revision) = context(&document);
        let request = texture("base");

        let original =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &request).unwrap();
        let PreviewSnapshot::Texture(texture) = &original.target else {
            panic!("expected a texture snapshot");
        };
        assert_eq!(texture.name, "base");
        assert_eq!((texture.width, texture.height), (2, 2));
        assert_eq!((texture.original_width, texture.original_height), (2, 2));
        assert!(!texture.replaced);
        assert_eq!(texture.rgba, [0_u8, 0, 0, 255].repeat(4));

        let edit = document
            .replace_texture("base", &test_support::encode_png(4, 4, [255, 0, 50, 120]))
            .unwrap();
        assert!(edit.changed);
        let replaced_revision = document.revision();
        assert_eq!(replaced_revision, revision + 1);

        let replaced =
            AssetPreviewSnapshot::resolve(&document, &document_id, replaced_revision, &request)
                .unwrap();
        let PreviewSnapshot::Texture(texture) = &replaced.target else {
            panic!("expected a texture snapshot");
        };
        assert_eq!((texture.width, texture.height), (4, 4));
        assert_eq!((texture.original_width, texture.original_height), (2, 2));
        assert!(texture.replaced);
        assert_eq!(texture.rgba, [255_u8, 0, 50, 120].repeat(16));

        let stale =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &request).unwrap_err();
        assert_eq!(stale, AssetPreviewError::Conflict);
        assert_eq!(
            original.check_current(&document).unwrap_err(),
            AssetPreviewError::Conflict
        );

        document.undo();
        let restored =
            AssetPreviewSnapshot::resolve(&document, &document_id, document.revision(), &request)
                .unwrap();
        let PreviewSnapshot::Texture(texture) = &restored.target else {
            panic!("expected a texture snapshot");
        };
        assert_eq!((texture.width, texture.height), (2, 2));
        assert!(!texture.replaced);
        assert_eq!(texture.rgba, [0_u8, 0, 0, 255].repeat(4));
    }

    #[test]
    fn deleted_objects_and_their_old_revision_are_structured_errors() {
        let mut document = fixture();
        let (document_id, revision) = context(&document);
        let request = model_object(0);
        AssetPreviewSnapshot::resolve(&document, &document_id, revision, &request).unwrap();

        document.edit_object(0, ObjectEdit::Delete).unwrap();
        assert_eq!(document.revision(), revision + 1);

        let stale =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &request).unwrap_err();
        assert_eq!(stale, AssetPreviewError::Conflict);

        let deleted =
            AssetPreviewSnapshot::resolve(&document, &document_id, document.revision(), &request)
                .unwrap_err();
        assert_eq!(deleted, AssetPreviewError::UnknownObject(0));
        assert_eq!(deleted.code(), "unknown_object");
        assert_eq!(
            deleted.to_json(),
            json!({
                "code": "unknown_object",
                "message": deleted.message(),
                "object_id": 0,
            })
        );

        document.undo();
        let restored =
            AssetPreviewSnapshot::resolve(&document, &document_id, document.revision(), &request)
                .unwrap();
        assert!(matches!(
            restored.target,
            PreviewSnapshot::PlacedObject { object_id: 0, .. }
        ));
    }

    #[test]
    fn unknown_asset_object_and_texture_ids_are_structured_errors() {
        let document = fixture();
        let (document_id, revision) = context(&document);

        let unknown_asset =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &model_tag(42))
                .unwrap_err();
        assert_eq!(unknown_asset, AssetPreviewError::UnknownAsset(42));
        assert_eq!(unknown_asset.code(), "unknown_asset");
        assert_eq!(unknown_asset.to_json()["asset_tag"], 42);

        let unknown_object =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &model_object(99))
                .unwrap_err();
        assert_eq!(unknown_object, AssetPreviewError::UnknownObject(99));
        assert_eq!(unknown_object.code(), "unknown_object");
        assert_eq!(unknown_object.to_json()["object_id"], 99);

        let unknown_texture =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &texture("missing"))
                .unwrap_err();
        assert_eq!(
            unknown_texture,
            AssetPreviewError::UnknownTexture("missing".into())
        );
        assert_eq!(unknown_texture.code(), "unknown_texture");
        assert_eq!(unknown_texture.to_json()["texture_name"], "missing");
    }

    #[test]
    fn mismatched_and_missing_target_fields_are_rejected() {
        let mismatched = PreviewTargetRequest {
            kind: "model".into(),
            texture_name: Some("base".into()),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            mismatched.validate().unwrap_err(),
            AssetPreviewError::MismatchedKind {
                kind: "model".into(),
                field: "texture_name",
            }
        );

        let texture_with_tag = PreviewTargetRequest {
            kind: "texture".into(),
            asset_tag: Some(TAG),
            texture_name: Some("base".into()),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            texture_with_tag.validate().unwrap_err(),
            AssetPreviewError::MismatchedKind {
                kind: "texture".into(),
                field: "asset_tag",
            }
        );

        let texture_with_object = PreviewTargetRequest {
            kind: "texture".into(),
            object_id: Some(0),
            texture_name: Some("base".into()),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            texture_with_object.validate().unwrap_err(),
            AssetPreviewError::MismatchedKind {
                kind: "texture".into(),
                field: "object_id",
            }
        );

        let ambiguous = PreviewTargetRequest {
            kind: "model".into(),
            asset_tag: Some(TAG),
            object_id: Some(0),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            ambiguous.validate().unwrap_err(),
            AssetPreviewError::AmbiguousModelTarget
        );

        let missing_model = PreviewTargetRequest {
            kind: "model".into(),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            missing_model.validate().unwrap_err(),
            AssetPreviewError::MissingTarget {
                kind: "model".into(),
                expected: "asset_tag or object_id",
            }
        );

        let missing_texture = PreviewTargetRequest {
            kind: "texture".into(),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            missing_texture.validate().unwrap_err(),
            AssetPreviewError::MissingTarget {
                kind: "texture".into(),
                expected: "texture_name",
            }
        );

        let blank_texture = texture("   ");
        assert_eq!(
            blank_texture.validate().unwrap_err(),
            AssetPreviewError::MissingTarget {
                kind: "texture".into(),
                expected: "texture_name",
            }
        );

        let invalid = PreviewTargetRequest {
            kind: "mesh".into(),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            invalid.validate().unwrap_err(),
            AssetPreviewError::InvalidKind("mesh".into())
        );
    }

    #[test]
    fn valid_targets_distinguish_library_models_placed_objects_and_textures() {
        assert_eq!(
            model_tag(TAG).validate().unwrap(),
            PreviewTarget::LibraryModel { asset_tag: TAG }
        );
        assert_eq!(
            model_object(3).validate().unwrap(),
            PreviewTarget::PlacedObject { object_id: 3 }
        );
        assert_eq!(
            texture("base").validate().unwrap(),
            PreviewTarget::Texture {
                texture_name: "base".into(),
            }
        );
    }

    #[test]
    fn target_validation_errors_carry_stable_codes_and_details() {
        let cases = [
            (AssetPreviewError::Conflict, "conflict"),
            (
                AssetPreviewError::InvalidKind("mesh".into()),
                "invalid_target_kind",
            ),
            (
                AssetPreviewError::MismatchedKind {
                    kind: "texture".into(),
                    field: "asset_tag",
                },
                "mismatched_target_kind",
            ),
            (AssetPreviewError::AmbiguousModelTarget, "ambiguous_target"),
            (
                AssetPreviewError::MissingTarget {
                    kind: "model".into(),
                    expected: "asset_tag or object_id",
                },
                "missing_target",
            ),
            (AssetPreviewError::UnknownAsset(42), "unknown_asset"),
            (AssetPreviewError::UnknownObject(99), "unknown_object"),
            (
                AssetPreviewError::UnknownTexture("missing".into()),
                "unknown_texture",
            ),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.to_json()["code"], code);
            assert_eq!(error.to_string(), error.message());
        }
    }
}
