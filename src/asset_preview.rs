//! Read-only target validation and revision snapshots for asset previews.
//!
//! A preview request names one of two targets: a drawable library asset tag or
//! an exact replaceable texture name. Lookups resolve the effective mesh or
//! pixels at the requested document revision and own their data so callers can
//! encode an image after releasing the editor lock.

use crate::{
    document::Document,
    objects::MeshKey,
    viewport::mcp_image::{PngImage, RgbaView, RowOrder},
};
use anyhow::Result;
use serde_json::{Map, Value, json};

/// Unvalidated fields of one preview target.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PreviewTargetRequest {
    /// `model` or `texture`.
    pub kind: String,
    /// Drawable library asset tag for a model preview.
    pub asset_tag: Option<u32>,
    /// Exact replaceable texture name for a texture preview.
    pub texture_name: Option<String>,
}

/// A preview target validated against its kind.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewTarget {
    LibraryModel { asset_tag: u32 },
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
                match self.asset_tag {
                    Some(asset_tag) => Ok(PreviewTarget::LibraryModel { asset_tag }),
                    None => Err(AssetPreviewError::MissingTarget {
                        kind: self.kind.clone(),
                        expected: "asset_tag",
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
    NoDocument,
    InvalidKind(String),
    MismatchedKind {
        kind: String,
        field: &'static str,
    },
    MissingTarget {
        kind: String,
        expected: &'static str,
    },
    UnknownAsset(u32),
    UnknownTexture(String),
    MeshUndrawable(u32),
}

impl AssetPreviewError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Conflict => "conflict",
            Self::NoDocument => "no_document",
            Self::InvalidKind(_) => "invalid_target_kind",
            Self::MismatchedKind { .. } => "mismatched_target_kind",
            Self::MissingTarget { .. } => "missing_target",
            Self::UnknownAsset(_) => "unknown_asset",
            Self::UnknownTexture(_) => "unknown_texture",
            Self::MeshUndrawable(_) => "mesh_undrawable",
        }
    }

    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Conflict => {
                "The document or revision changed. Read the editor context again.".to_owned()
            }
            Self::NoDocument => "Open a track before previewing an asset".to_owned(),
            Self::InvalidKind(kind) => {
                format!("Unsupported asset preview kind {kind:?}; use model or texture")
            }
            Self::MismatchedKind { kind, field } => {
                format!("A {kind} preview does not accept {field}")
            }
            Self::MissingTarget { kind, expected } => {
                format!("A {kind} preview requires {expected}")
            }
            Self::UnknownAsset(asset_tag) => format!(
                "Asset tag {asset_tag} is not a drawable library asset in the active revision"
            ),
            Self::UnknownTexture(name) => format!(
                "Texture {name:?} is not an effective replaceable texture in the active revision"
            ),
            Self::MeshUndrawable(asset_tag) => format!(
                "Asset tag {asset_tag} has no drawable triangles to frame in the active revision"
            ),
        }
    }

    /// The structured error returned by the MCP tool.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let code = self.code();
        let message = self.message();
        match self {
            Self::Conflict | Self::NoDocument => {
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
            Self::UnknownAsset(asset_tag) | Self::MeshUndrawable(asset_tag) => {
                json!({ "code": code, "message": message, "asset_tag": asset_tag })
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

impl TextureSnapshot {
    /// Encodes the effective image with alpha and aspect ratio preserved.
    ///
    /// The longest side is bounded by `max_dimension`; smaller images are
    /// returned at their source size.
    pub fn png(&self, max_dimension: u32) -> Result<PngImage> {
        PngImage::encode(
            RgbaView::new(self.width, self.height, &self.rgba, RowOrder::TopDown)?,
            max_dimension,
        )
    }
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

    /// Metadata that describes the resolved target alongside the image.
    #[must_use]
    pub fn details(&self) -> Map<String, Value> {
        let mut details = Map::new();
        match &self.target {
            PreviewSnapshot::LibraryModel {
                asset_tag,
                name,
                fourcc,
                ..
            } => {
                details.insert("kind".into(), Value::from("model"));
                details.insert("asset_tag".into(), Value::from(*asset_tag));
                details.insert("name".into(), Value::from(name.clone()));
                details.insert("fourcc".into(), Value::from(fourcc.clone()));
            }
            PreviewSnapshot::Texture(texture) => {
                details.insert("kind".into(), Value::from("texture"));
                details.insert("texture_name".into(), Value::from(texture.name.clone()));
                details.insert("original_width".into(), Value::from(texture.original_width));
                details.insert(
                    "original_height".into(),
                    Value::from(texture.original_height),
                );
                details.insert("replaced".into(), Value::from(texture.replaced));
            }
        }
        details
    }

    /// Library asset tag when the snapshot targets a model.
    #[must_use]
    pub fn asset_tag(&self) -> Option<u32> {
        match &self.target {
            PreviewSnapshot::LibraryModel { asset_tag, .. } => Some(*asset_tag),
            PreviewSnapshot::Texture(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{document::Document, objects::MeshKey, textures::test_support};
    use serde_json::json;
    use std::io::Cursor;
    use std::path::Path;

    const TAG: u32 = 1_213_419_078;

    fn fixture() -> Document {
        test_support::document(Path::new(""))
    }

    fn decode_png(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        pixels.truncate(frame.buffer_size());
        (frame.width, frame.height, pixels)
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
    fn unknown_asset_and_texture_ids_are_structured_errors() {
        let document = fixture();
        let (document_id, revision) = context(&document);

        let unknown_asset =
            AssetPreviewSnapshot::resolve(&document, &document_id, revision, &model_tag(42))
                .unwrap_err();
        assert_eq!(unknown_asset, AssetPreviewError::UnknownAsset(42));
        assert_eq!(unknown_asset.code(), "unknown_asset");
        assert_eq!(unknown_asset.to_json()["asset_tag"], 42);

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
        };
        assert_eq!(
            texture_with_tag.validate().unwrap_err(),
            AssetPreviewError::MismatchedKind {
                kind: "texture".into(),
                field: "asset_tag",
            }
        );

        let missing_model = PreviewTargetRequest {
            kind: "model".into(),
            ..PreviewTargetRequest::default()
        };
        assert_eq!(
            missing_model.validate().unwrap_err(),
            AssetPreviewError::MissingTarget {
                kind: "model".into(),
                expected: "asset_tag",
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
    fn valid_targets_distinguish_library_models_and_textures() {
        assert_eq!(
            model_tag(TAG).validate().unwrap(),
            PreviewTarget::LibraryModel { asset_tag: TAG }
        );
        assert_eq!(
            texture("base").validate().unwrap(),
            PreviewTarget::Texture {
                texture_name: "base".into(),
            }
        );
    }

    #[test]
    fn texture_png_preserves_alpha_and_reports_source_dimensions() {
        let snapshot = TextureSnapshot {
            name: "base".into(),
            width: 3,
            height: 2,
            original_width: 2,
            original_height: 1,
            replaced: true,
            rgba: [
                255, 0, 50, 120, 0, 255, 0, 0, 10, 20, 30, 200, 1, 2, 3, 64, 4, 5, 6, 128, 7, 8, 9,
                255,
            ]
            .to_vec(),
        };

        let image = snapshot.png(8).unwrap();
        assert_eq!((image.width(), image.height()), (3, 2));
        assert_eq!(decode_png(image.data()), (3, 2, snapshot.rgba.clone()));

        let bounded = snapshot.png(2).unwrap();
        assert_eq!((bounded.width(), bounded.height()), (2, 1));
        let (_, _, pixels) = decode_png(bounded.data());
        // Alpha is weighted, so the fully transparent green sample contributes
        // no colour while the visible samples keep their alpha coverage.
        assert_eq!(pixels, [167, 1, 34, 92, 7, 11, 16, 146]);
    }

    #[test]
    fn texture_png_does_not_enlarge_and_keeps_portrait_orientation() {
        let snapshot = TextureSnapshot {
            name: "tall".into(),
            width: 2,
            height: 4,
            original_width: 2,
            original_height: 4,
            replaced: false,
            rgba: [9, 8, 7, 255].repeat(8),
        };
        let image = snapshot.png(2048).unwrap();
        assert_eq!((image.width(), image.height()), (2, 4));
        let portrait = snapshot.png(2).unwrap();
        assert_eq!((portrait.width(), portrait.height()), (1, 2));
        assert_eq!(decode_png(portrait.data()).2, [9, 8, 7, 255].repeat(2));
    }

    #[test]
    fn target_validation_errors_carry_stable_codes_and_details() {
        let cases = [
            (AssetPreviewError::Conflict, "conflict"),
            (AssetPreviewError::NoDocument, "no_document"),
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
            (
                AssetPreviewError::MissingTarget {
                    kind: "model".into(),
                    expected: "asset_tag",
                },
                "missing_target",
            ),
            (AssetPreviewError::UnknownAsset(42), "unknown_asset"),
            (
                AssetPreviewError::UnknownTexture("missing".into()),
                "unknown_texture",
            ),
            (AssetPreviewError::MeshUndrawable(TAG), "mesh_undrawable"),
        ];
        for (error, code) in cases {
            assert_eq!(error.code(), code);
            assert_eq!(error.to_json()["code"], code);
            assert_eq!(error.to_string(), error.message());
        }
        assert_eq!(
            AssetPreviewError::MeshUndrawable(TAG).to_json(),
            json!({
                "code": "mesh_undrawable",
                "message": AssetPreviewError::MeshUndrawable(TAG).message(),
                "asset_tag": TAG,
            })
        );
    }
}
