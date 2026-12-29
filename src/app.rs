use crate::{
    asset_preview::PreviewSnapshot,
    circuit::{self, Circuit},
    collision_edges::{CollisionEdges, EffectiveEdge, MATERIALS, material_name},
    document::{Document, HistoryAction, ObjectEdit, Position},
    import::{Installation, LoadPolicy, SurfaceMaterial, SurfaceTexture, drawable_articles},
    mcp::{
        AssetPreviewCommand, BoundAssetPreview, BoundViewport, Endpoint, OpenTrackCommand,
        OpenTrackTarget, SharedDocument, UiCommand, UiCommandKind, UiFailure, ViewportRequest,
    },
    mesh_edit::PrivateMeshAsset,
    object_import::Asset,
    objects::{MeshKey, Transform},
    settings::Settings,
    textures::{TexturePixels, TexturePreview, read_png},
    theme::{IMAGE_TINT, Palette},
    track_loader,
    viewport::{self, CaptureFailure, DrawInstance, Preview, View},
};
use anyhow::{Context as _, Result};
use eframe::{
    egui::{self, AtomExt as _, Color32, RichText},
    glow,
};
use glam::{Mat3, Mat4, Vec3};
use nfs_assets::{texture::TextureImage, track::TrackGeometry};
use serde_json::json;
use std::{
    collections::{BTreeSet, HashMap},
    f32::consts::{PI, TAU},
    path::{Path, PathBuf},
    sync::Arc,
};

mod glb_import;

use self::glb_import::GlbImportDialog;

const COMPACT_WIDTH: f32 = 1000.0;
const COMPACT_INSPECTOR_WIDTH: f32 = 244.0;
const SCENE_PANEL_WIDTH: f32 = 344.0;
const COMPACT_SCENE_PANEL_WIDTH: f32 = 190.0;
const SCENE_ROW_HEIGHT: f32 = 28.0;
const AXIS_X: Color32 = Color32::from_rgb(224, 108, 117);
const AXIS_Y: Color32 = Color32::from_rgb(152, 195, 121);
const AXIS_Z: Color32 = Color32::from_rgb(97, 175, 239);
const GIZMO_AXIS_PIXELS: f32 = 82.0;
const GIZMO_RING_PIXELS: f32 = 66.0;
const GIZMO_HIT_PIXELS: f32 = 9.0;
const DRAG_THRESHOLD_PIXELS: f32 = 4.0;
const DELETE_OFFSET_PIXELS: f32 = 108.0;
const DELETE_HIT_PIXELS: f32 = 13.0;

#[derive(Clone, Default)]
struct IntroDraft {
    revision: u64,
    clips: Vec<crate::intro_camera::IntroClip>,
    slot: usize,
    key: usize,
}

pub(crate) fn opening_camera_preset() -> anyhow::Result<crate::intro_camera::IntroClip> {
    use crate::intro_camera::{IntroClip, IntroKeyframe};
    let pose = |xyz: [f32; 3]| {
        let p = glam::Vec3::from_array(xyz);
        let forward = -p.normalize();
        let right = glam::Vec3::Y.cross(forward).normalize();
        let up = right.cross(-forward);
        let q = glam::Quat::from_mat3(&glam::Mat3::from_cols(right, -forward, up));
        IntroKeyframe::new(xyz, q.to_array())
    };
    IntroClip::from_two_poses(
        "camera00".to_owned(),
        4.25,
        pose([7.0, 3.0, 8.0]),
        pose([3.0, 2.0, -7.0]),
    )
}

fn intro_camera_controls(ui: &mut egui::Ui, document: &mut Document) -> anyhow::Result<()> {
    let id = ui.id().with(("intro", document.uuid()));
    let mut draft = ui.data_mut(|d| d.get_temp::<IntroDraft>(id));
    if draft
        .as_ref()
        .is_none_or(|d| d.revision != document.revision())
    {
        draft = Some(IntroDraft {
            revision: document.revision(),
            clips: document.intro_cameras()?,
            ..Default::default()
        });
    }
    let mut draft = draft.expect("draft initialized");
    ui.label("The opening shot follows the starter car. It is separate from replay cameras.");
    if draft.clips.is_empty() {
        if ui.button("Create opening shot").clicked() {
            let clip = opening_camera_preset()?;
            document.set_intro_camera(0, clip)?;
            ui.data_mut(|d| d.remove::<IntroDraft>(id));
            return Ok(());
        }
    } else {
        let old_slot = draft.slot;
        egui::ComboBox::from_id_salt("intro-slot")
            .selected_text(&draft.clips[draft.slot].name)
            .show_ui(ui, |ui| {
                for (slot, clip) in draft.clips.iter().enumerate() {
                    ui.selectable_value(
                        &mut draft.slot,
                        slot,
                        format!("{} · {}", slot + 1, clip.name),
                    );
                }
            });
        if old_slot != draft.slot {
            draft.key = 0;
        }
        let clip = &draft.clips[draft.slot];
        ui.label(format!(
            "{:.2} s · {} keys · 28 keys/s",
            clip.duration_seconds(),
            clip.frames.len()
        ));
        if draft.clips.len() > 1 {
            ui.small("The game rotates through existing shots on successive races.");
        }
        let clip = &mut draft.clips[draft.slot];
        ui.add(egui::Slider::new(&mut draft.key, 0..=clip.frames.len() - 2).text("Key"));
        let key = &mut clip.frames[draft.key];
        ui.label("Position relative to car (metres)");
        ui.horizontal(|ui| {
            for (axis, value) in ["X ", "Y ", "Z "].into_iter().zip(&mut key.position) {
                ui.add(egui::DragValue::new(value).speed(0.1).prefix(axis));
            }
        });
        ui.label("Orientation (native quaternion XYZW)");
        ui.horizontal_wrapped(|ui| {
            for (axis, value) in ["X ", "Y ", "Z ", "W "].into_iter().zip(&mut key.rotation) {
                ui.add(egui::DragValue::new(value).speed(0.01).prefix(axis));
            }
        });
        let (response, painter) =
            ui.allocate_painter(egui::vec2(ui.available_width(), 96.0), egui::Sense::hover());
        let center = response.rect.center();
        let extent = clip
            .frames
            .iter()
            .flat_map(|key| [key.position[0].abs(), key.position[2].abs()])
            .fold(1.0_f32, f32::max);
        if extent.is_finite() {
            let scale = response.rect.width().min(response.rect.height()) * 0.44 / extent;
            let project = |key: &crate::intro_camera::IntroKeyframe| {
                center + egui::vec2(key.position[0], -key.position[2]) * scale
            };
            painter.circle_filled(center, 3.0, AXIS_Y);
            for pair in clip.frames.windows(2) {
                painter.line_segment(
                    [project(&pair[0]), project(&pair[1])],
                    egui::Stroke::new(1.5_f32, AXIS_Z),
                );
            }
            painter.circle_filled(project(&clip.frames[draft.key]), 4.0, AXIS_X);
        }
        ui.small("Top-down path preview · green: car · red: selected key");
        if ui.button("Reset shot to imported track").clicked() {
            document.reset_intro_camera(draft.slot)?;
            ui.data_mut(|d| d.remove::<IntroDraft>(id));
            return Ok(());
        }

        if ui.button("Apply shot edits").clicked() {
            document.set_intro_camera(draft.slot, clip.clone())?;
            draft.revision = document.revision();
        }
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum SceneTab {
    Objects,
    Cameras,
    Edges,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GizmoMode {
    Move,
    Rotate,
}

impl HistoryAction {
    fn status(self) -> &'static str {
        match self {
            Self::Undo => "Edit undone",
            Self::Redo => "Edit redone",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GizmoAxis {
    X,
    Y,
    Z,
}

impl GizmoAxis {
    const ALL: [Self; 3] = [Self::X, Self::Y, Self::Z];

    fn vector(self) -> Vec3 {
        match self {
            Self::X => Vec3::X,
            Self::Y => Vec3::Y,
            Self::Z => Vec3::Z,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::X => 0,
            Self::Y => 1,
            Self::Z => 2,
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::X => AXIS_X,
            Self::Y => AXIS_Y,
            Self::Z => AXIS_Z,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GizmoHandle {
    Move(GizmoAxis),
    Rotate(GizmoAxis),
    Delete,
}

struct GizmoScreen {
    pivot: egui::Pos2,
    axes: [(GizmoAxis, Option<egui::Pos2>); 3],
    rings: [(GizmoAxis, Vec<egui::Pos2>); 3],
    delete: egui::Pos2,
}

struct ObjectDrag {
    id: usize,
    revision: u64,
    mode: GizmoMode,
    axis: GizmoAxis,
    start_pointer: egui::Pos2,
    viewport: egui::Rect,
    start_transform: Transform,
    preview: Transform,
    active: bool,
    last_angle: f32,
    angle_delta: f32,
}

fn application_icon() -> Result<egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/app-icon.png"))
        .context("Cannot decode the Track Editor icon")
}

#[cfg(test)]
#[test]
fn application_icon_assets() {
    let icon = application_icon().expect("valid application PNG");
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    assert!(icon.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
    assert!(icon.rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 255));

    let ico = include_bytes!("../assets/app-icon.ico");
    assert_eq!(&ico[..4], &[0, 0, 1, 0]);
    assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 7);
    let mut sizes = Vec::new();
    for entry in ico[6..6 + 7 * 16].as_chunks::<16>().0 {
        let dim = |v| if v == 0 { 256 } else { u16::from(v) };
        let width = dim(entry[0]);
        assert_eq!(width, dim(entry[1]));
        let length = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        assert!(length > 0 && offset >= 6 + 7 * 16 && offset + length <= ico.len());
        sizes.push(width);
    }
    sizes.sort_unstable();
    assert_eq!(sizes, [16, 24, 32, 48, 64, 128, 256]);
}

pub fn run(installation: Option<PathBuf>, track_id: Option<String>) -> Result<()> {
    let icon = application_icon()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size([1250.0, 800.0])
            .with_min_inner_size([750.0, 480.0]),
        depth_buffer: 24,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "NFSPU Track editor",
        options,
        Box::new(move |creation| {
            let mut editor = Editor::new(creation);
            if let Some(path) = installation {
                let first = editor.discover(&path);
                if let Some(id) = track_id.or(first) {
                    editor.open_track(&id, creation.gl.as_deref(), false);
                }
            }
            Ok(Box::new(editor))
        }),
    )
    .map_err(|error| anyhow::anyhow!("Cannot open the desktop editor: {error}"))
}

struct EnhancedExportDraft {
    id: String,
    name: String,
    version: String,
    author: String,
    track_type: Option<crate::enhanced_export::TrackType>,
    accelerate_rendering: Option<bool>,
    preserve_texture_addressing: bool,
    installed: bool,
}

impl EnhancedExportDraft {
    fn new(id: String, installed_metadata: Option<crate::enhanced_export::Metadata>) -> Self {
        let installed = installed_metadata.is_some();
        let metadata = installed_metadata.unwrap_or_else(|| crate::enhanced_export::Metadata {
            track_type: Some(crate::enhanced_export::TrackType::Circuit),
            accelerate_rendering: Some(true),
            ..crate::enhanced_export::Metadata::for_id(&id)
        });
        Self {
            id,
            name: metadata.name,
            version: metadata.version.unwrap_or_default(),
            author: metadata.author.unwrap_or_default(),
            track_type: metadata.track_type,
            accelerate_rendering: metadata.accelerate_rendering,
            preserve_texture_addressing: false,
            installed,
        }
    }
}

struct Draft {
    revision: u64,
    position: Position,
    fields: [String; 3],
}

impl Draft {
    fn pristine(&self) -> bool {
        self.fields == self.position.map(|axis| axis.to_string())
    }
}

struct EdgeDraft {
    original: [Position; 2],
    revision: u64,
    id: usize,
    /// Monotonic token for one concrete draft. Included in the widget scope so
    /// a draft rebuilt for the same revision and edge still gets fresh
    /// `TextEdit` state instead of inheriting another draft's undo history.
    generation: u64,
    fields: [[String; 3]; 2],
    material: Option<u8>,
}

impl EdgeDraft {
    fn new(revision: u64, id: usize, endpoints: [Position; 2], generation: u64) -> Self {
        Self {
            revision,
            id,
            generation,
            original: endpoints,
            fields: endpoints.map(|point| point.map(|axis| axis.to_string())),
            material: None,
        }
    }

    fn pristine(&self) -> bool {
        self.material.is_none()
            && self.fields
                == self
                    .original
                    .map(|point| point.map(|axis| axis.to_string()))
    }

    /// Widget scope for the endpoint fields. `TextEdit` keeps its own text
    /// undo history under the widget ID, so a draft rebuilt for a different
    /// revision, edge or draft generation must not inherit the previous
    /// edge's undo state. Typing in the same draft keeps this scope stable.
    fn scope(&self) -> (u64, u64, usize) {
        (self.generation, self.revision, self.id)
    }
}

/// Widget identities actually rendered by the edge inspector. The editor
/// ignores them; tests use them to focus the real fields instead of guessing
/// the scoped IDs.
struct EdgeInspectorLayout {
    endpoints: [[egui::Id; 3]; 2],
    apply: egui::Rect,
}

struct ObjectDraft {
    revision: u64,
    original: Transform,
    position: [String; 3],
    rotation: [String; 3],
}

impl ObjectDraft {
    fn new(revision: u64, original: Transform) -> Self {
        Self {
            revision,
            original,
            position: original.position.map(|axis| axis.to_string()),
            rotation: original.rotation_degrees.map(|axis| axis.to_string()),
        }
    }

    fn pristine(&self) -> bool {
        self.position == self.original.position.map(|axis| axis.to_string())
            && self.rotation == self.original.rotation_degrees.map(|axis| axis.to_string())
    }
}

struct CreateObjectDraft {
    knockable: bool,
    filter: String,
    selected: Option<u32>,
    position: [String; 3],
    rotation: [String; 3],
    error: Option<String>,
}

struct RenderTrack {
    geometry: TrackGeometry,
    materials: Vec<SurfaceMaterial>,
    textures: Vec<TextureImage>,
    imported_tags: BTreeSet<u32>,
}

impl RenderTrack {
    fn preview(
        &self,
        gl: &glow::Context,
        imports: &[Arc<Asset>],
        candidate: Option<&Asset>,
        road: Option<&crate::document::circuit_update::CircuitRoad>,
        private_assets: &[Arc<PrivateMeshAsset>],
        knockable: Option<(&crate::knockable::Prefab, crate::knockable::ConeShape)>,
    ) -> Result<Preview> {
        let mut materials = self.materials.clone();
        if let Some(road) = road {
            let images = self
                .textures
                .iter()
                .enumerate()
                .map(|(index, image)| (image.name.as_str(), index))
                .collect();
            materials.extend(
                road.materials
                    .iter()
                    .skip(materials.len())
                    .map(|(material, alpha)| SurfaceMaterial::resolve(material, *alpha, &images)),
            );
        }
        let mut textures = Vec::new();
        let mut names: HashMap<_, _> = self
            .textures
            .iter()
            .enumerate()
            .filter_map(|(index, texture)| {
                <[u8; 4]>::try_from(texture.name.as_bytes())
                    .ok()
                    .map(|name| (name, index))
            })
            .collect();
        let mut articles = Vec::new();
        for asset in imports.iter().map(Arc::as_ref).chain(candidate) {
            for (name, pixels) in &asset.textures {
                names.insert(*name, self.textures.len() + textures.len());
                textures.push(TextureImage {
                    name: String::from_utf8_lossy(name).into_owned(),
                    width: pixels.width,
                    height: pixels.height,
                    mips: pixels.mips.clone(),
                    has_alpha: pixels.has_alpha,
                    code: nfs_formats::fsh::block_code::ARGB8888,
                    page: 0,
                    x: 0,
                    y: 0,
                    place: [0; 2],
                    text: None,
                });
            }
            let mut slots = HashMap::new();
            for (&slot, material) in &asset.materials {
                let index = u16::try_from(materials.len())?;
                slots.insert(slot, index);
                let image = *names
                    .get(&material.texture)
                    .context("Imported texture is unavailable")?;
                materials.push(SurfaceMaterial::Textured(SurfaceTexture {
                    image,
                    address: material.address,
                    alpha_mode: material.alpha_mode,
                }));
            }
            articles.push(asset.article(|slot| slots[&slot]));
        }
        if candidate.is_none() {
            articles.extend(private_assets.iter().map(|asset| asset.article()));
        }
        let knockable = if let Some((prefab, shape)) = knockable {
            let slot = u16::try_from(materials.len())?;
            let image = self.textures.len() + textures.len();
            textures.push(prefab.image());
            materials.push(SurfaceMaterial::Textured(SurfaceTexture {
                image,
                address: [1, 1],
                alpha_mode: crate::object_import::AlphaMode::Opaque,
            }));
            Some(prefab.preview(slot, shape))
        } else {
            None
        };
        let get_texture = |index| {
            self.textures
                .get(index)
                .unwrap_or_else(|| &textures[index - self.textures.len()])
        };
        if candidate.is_some() {
            let article = articles.last().context("No preview geometry")?;
            Preview::from_articles(
                gl,
                std::iter::once((MeshKey::Scn(article.tag), article, true)),
                &materials,
                get_texture,
            )
        } else {
            Preview::from_articles(
                gl,
                drawable_articles(&self.geometry)
                    .filter(|(key, _)| {
                        !matches!((key, road), (MeshKey::Crp(id), Some(road)) if road.original_generated.contains(id))
                    })
                    .chain(road.into_iter().flat_map(|road| drawable_articles(&road.display)))
                    .map(|(key, article)| {
                        let tint =
                            matches!(key, MeshKey::Scn(tag) if self.imported_tags.contains(&tag));
                        (key, article, tint)
                    })
                    .chain(
                        articles
                            .iter()
                            .map(|article| (MeshKey::Scn(article.tag), article, true)),
                    )
                    .chain(knockable.iter().map(|article| (MeshKey::Knockable(article.tag), article, false))),
                &materials,
                get_texture,
            )
        }
    }
}

struct PreparedTrack {
    document: Document,
    render_track: RenderTrack,
    view: View,
    status: String,
}

impl CreateObjectDraft {
    fn new(transform: Transform) -> Self {
        Self {
            knockable: false,
            filter: String::new(),
            selected: None,
            position: transform.position.map(|axis| axis.to_string()),
            rotation: transform.rotation_degrees.map(|axis| axis.to_string()),
            error: None,
        }
    }
}

#[derive(Default)]
struct TexturePreviews {
    object: Option<usize>,
    open: Option<String>,
    images: HashMap<String, CachedTexturePreview>,
}

struct CachedTexturePreview {
    handle: egui::TextureHandle,
    replacement: Option<Arc<TexturePixels>>,
}

impl TexturePreviews {
    fn select(&mut self, object: Option<usize>) {
        if self.object != object {
            self.object = object;
            self.open = None;
            self.images.clear();
        }
    }

    fn image(&mut self, ctx: &egui::Context, preview: &TexturePreview<'_>) -> egui::TextureId {
        let state = &preview.state;
        let color_image = || {
            egui::ColorImage::from_rgba_unmultiplied(
                [state.width as usize, state.height as usize],
                preview.rgba,
            )
        };
        let cached =
            self.images
                .entry(state.name.to_owned())
                .or_insert_with(|| CachedTexturePreview {
                    handle: ctx.load_texture(
                        state.name,
                        color_image(),
                        egui::TextureOptions::LINEAR,
                    ),
                    replacement: preview.replacement.cloned(),
                });
        let is_current = match (&cached.replacement, preview.replacement) {
            (Some(cached), Some(current)) => Arc::ptr_eq(cached, current),
            (None, None) => true,
            _ => false,
        };
        if !is_current {
            cached
                .handle
                .set(color_image(), egui::TextureOptions::LINEAR);
            cached.replacement = preview.replacement.cloned();
        }
        cached.handle.id()
    }
}

struct Editor {
    installation: Option<Installation>,
    pending_track_open: Option<String>,
    document: SharedDocument,
    preview: Option<Arc<Preview>>,
    render_track: Option<RenderTrack>,
    rendered_import_generation: u64,
    rendered_circuit_generation: u64,
    glb_import: GlbImportDialog,
    view: View,
    draft: Option<Draft>,
    scene_tab: SceneTab,
    edge_draft: Option<EdgeDraft>,
    next_draft_generation: u64,
    edge_diagnostics_only: bool,
    edge_filter: String,
    object_draft: Option<ObjectDraft>,
    create_object_draft: Option<CreateObjectDraft>,
    object_filter: String,
    reveal_selection: bool,
    compact_inspector_open: bool,
    gizmo_mode: GizmoMode,
    object_drag: Option<ObjectDrag>,
    delete_request: Option<usize>,
    enhanced_export: Option<EnhancedExportDraft>,
    texture_import: Option<(String, u64, String)>,
    texture_previews: TexturePreviews,
    mcp: Option<Endpoint>,
    pending_viewport: Option<BoundViewport>,
    pending_asset_preview: Option<BoundAssetPreview>,
    mcp_port: String,
    settings: Settings,
    status: String,
    error: bool,
    missing_enhanced: bool,
}

impl Editor {
    fn open_circuit(
        &mut self,
        package: &Path,
        gl: Option<&glow::Context>,
    ) -> Result<serde_json::Value> {
        anyhow::ensure!(
            !self
                .document
                .lock()
                .expect("editor state")
                .as_ref()
                .is_some_and(Document::has_unsaved_changes),
            "Resolve unsaved changes before opening a circuit"
        );
        let (installation, id) = circuit::open_package(package)?;
        let previous = self.installation.replace(installation);
        self.open_track(&id, gl, true);
        if self.error {
            self.installation = previous;
            anyhow::bail!("{}", self.status);
        }
        self.pending_track_open = None;
        let mut active = self.document.lock().expect("editor state");
        if let Some(document) = active.as_mut() {
            document.select(0);
        }
        Ok(serde_json::to_value(Document::context(active.as_ref()))?)
    }

    fn catalogue(&self) -> Result<serde_json::Value> {
        let Some(installation) = &self.installation else {
            return Err(UiFailure::new(
                "no_installation",
                "Select a game installation in the editor before listing tracks.",
            )
            .into());
        };
        let active = self.document.lock().expect("editor state");
        let context = Document::context(active.as_ref());
        Ok(json!({
            "catalogue_token": installation.catalogue().token,
            "tracks": installation.catalogue().entries,
            "active_track_id": context.track_id,
            "document_id": context.document_id,
            "revision": context.revision,
        }))
    }

    fn prepare_track(&self, id: &str, policy: LoadPolicy) -> Result<PreparedTrack> {
        let installation = self
            .installation
            .as_ref()
            .context("Open the game folder first")?;
        let track = installation.load_with(id, policy)?;
        let recovered = track.recovered;
        let mut document =
            Document::new(track.root, track.files, track.camera_bytes, &track.scene)?;
        document.load_objects(track.objects, track.object_scene, track.track_geometry);
        document.edges = track.edges;
        document.load_assets(track.assets);
        document.load_textures(track.texture_catalog);
        let render_track = RenderTrack {
            geometry: track.geometry,
            materials: track.materials,
            textures: track.textures,
            imported_tags: track.imported_tags,
        };
        let view = document
            .cameras
            .first()
            .map(|camera| camera.position)
            .or_else(|| {
                render_track
                    .geometry
                    .world
                    .iter()
                    .flat_map(|article| article.meshes())
                    .find_map(|mesh| mesh.mesh.vertices.first().map(|vertex| vertex.position))
            })
            .unwrap_or_default();
        let count = document.cameras.len();
        let objects = document.objects().count();
        let recovery = if recovered {
            " · restored an interrupted save"
        } else {
            ""
        };
        Ok(PreparedTrack {
            document,
            render_track,
            view: View::near(view),
            status: format!("{count} cameras · {objects} objects{recovery}"),
        })
    }

    fn commit_prepared_track(
        &mut self,
        prepared: PreparedTrack,
        gl: Option<&glow::Context>,
        target: Option<&OpenTrackTarget>,
        cancelled: Option<&dyn Fn() -> bool>,
        locked: Option<&mut Option<Document>>,
    ) -> Result<serde_json::Value> {
        let gl = gl.context("OpenGL is required for the track viewport")?;
        ensure_open_not_cancelled(cancelled)?;
        let preview = Arc::new(prepared.render_track.preview(
            gl,
            &[],
            None,
            None,
            &[],
            prepared.document.knockable_preview().ok(),
        )?);
        self.commit_prepared_preview(prepared, preview, Some(gl), target, cancelled, locked)
    }

    /// Commits a prepared track and viewport handle, replacing the active
    /// document and resetting editor-only state.
    ///
    /// `locked` carries the desktop path's already-held document guard. MCP
    /// opens pass `None`, so the commit acquires the shared document after the
    /// preview is built and rechecks the target under that fresh guard.
    fn commit_prepared_preview(
        &mut self,
        prepared: PreparedTrack,
        preview: Arc<Preview>,
        gl: Option<&glow::Context>,
        target: Option<&OpenTrackTarget>,
        cancelled: Option<&dyn Fn() -> bool>,
        locked: Option<&mut Option<Document>>,
    ) -> Result<serde_json::Value> {
        if let Err(error) = ensure_open_not_cancelled(cancelled) {
            destroy_preview(&preview, gl);
            return Err(error);
        }
        let PreparedTrack {
            mut document,
            render_track,
            view,
            status,
        } = prepared;
        let shared;
        let mut guard;
        let active = if let Some(locked) = locked {
            locked
        } else {
            shared = self.document.clone();
            guard = shared.lock().expect("editor state");
            &mut *guard
        };
        let checks = (|| {
            ensure_open_not_cancelled(cancelled)?;
            if let Some(target) = target {
                check_mcp_open(active, target)?;
            }
            Ok(())
        })();
        if let Err(error) = checks {
            destroy_preview(&preview, gl);
            return Err(error);
        }
        let previous = self.preview.replace(preview);
        self.render_track = Some(render_track);
        self.rendered_import_generation = 0;
        self.rendered_circuit_generation = 0;
        if let Some(gl) = gl {
            self.glb_import.clear_draft(gl);
        }
        self.view = view;
        document.set_objects_mode(self.scene_tab == SceneTab::Objects);
        *active = Some(document);
        self.reset_after_track_open();
        self.report(Ok(status));
        if let Some(previous) = previous {
            destroy_preview(&previous, gl);
        }
        Ok(json!(Document::context(active.as_ref())))
    }

    fn reset_after_track_open(&mut self) {
        self.draft = None;
        self.edge_draft = None;
        self.edge_diagnostics_only = false;
        self.edge_filter.clear();
        self.texture_previews.select(None);
        self.object_draft = None;
        self.create_object_draft = None;
        self.object_drag = None;
        self.delete_request = None;
        self.enhanced_export = None;
        self.object_filter.clear();
        self.reveal_selection = false;
    }

    fn has_pending_editor_input(&self) -> bool {
        self.pending_track_open.is_some()
            || self.glb_import.is_open()
            || self.draft.as_ref().is_some_and(|draft| !draft.pristine())
            || self
                .edge_draft
                .as_ref()
                .is_some_and(|draft| !draft.pristine())
            || self
                .object_draft
                .as_ref()
                .is_some_and(|draft| !draft.pristine())
            || self.create_object_draft.is_some()
            || self.object_drag.is_some()
            || self.delete_request.is_some()
            || self.enhanced_export.is_some()
            || self.texture_import.is_some()
            || self.texture_previews.open.is_some()
            || self.missing_enhanced
    }

    fn open_track_for_mcp(
        &mut self,
        command: &OpenTrackCommand,
        gl: Option<&glow::Context>,
        request: &UiCommand,
    ) -> Result<serde_json::Value> {
        anyhow::ensure!(
            !request.is_cancelled(),
            UiFailure::new("cancelled", "The request was cancelled")
        );
        if self
            .mcp
            .as_ref()
            .is_some_and(Endpoint::has_unfinished_history)
        {
            return Err(UiFailure::new(
                "editor_busy",
                "Another editor change is queued. Read the editor context before retrying.",
            )
            .into());
        }
        if self.has_pending_editor_input() {
            return Err(UiFailure::new(
                "editor_busy",
                "Finish or cancel the pending editor edit or dialog before opening a track.",
            )
            .into());
        }
        let (track_id, catalogue_token) = {
            let installation = self.installation.as_ref().ok_or_else(|| {
                UiFailure::new(
                    "no_installation",
                    "Select a game installation in the editor before opening a track.",
                )
            })?;
            let catalogue = installation.catalogue();
            if command.catalogue_token != catalogue.token.as_str() {
                return Err(UiFailure::new(
                    "stale_catalogue",
                    "The track catalogue changed. Call list_tracks again.",
                )
                .detail("catalogue_token", catalogue.token.to_string())
                .into());
            }
            let track = installation.track(&command.track_id).ok_or_else(|| {
                UiFailure::new(
                    "unknown_track",
                    format!(
                        "Track {:?} is not in the selected catalogue",
                        command.track_id
                    ),
                )
                .detail("catalogue_token", catalogue.token.to_string())
            })?;
            (track.id.clone(), catalogue.token.to_string())
        };
        {
            let active = self.document.lock().expect("editor state");
            check_mcp_open(&active, &command.target)?;
        }
        let prepared = self
            .prepare_track(&track_id, LoadPolicy::new(false))
            .map_err(|error| selection_load_error(error, &catalogue_token))?;
        anyhow::ensure!(
            !request.is_cancelled(),
            UiFailure::new("cancelled", "The request was cancelled")
        );
        self.finish_mcp_open(prepared, &catalogue_token, command, request, gl)
    }

    fn finish_mcp_open(
        &mut self,
        prepared: PreparedTrack,
        catalogue_token: &str,
        command: &OpenTrackCommand,
        request: &UiCommand,
        gl: Option<&glow::Context>,
    ) -> Result<serde_json::Value> {
        let mut result = self.commit_prepared_track(
            prepared,
            gl,
            Some(&command.target),
            Some(&|| request.is_cancelled()),
            None,
        )?;
        insert_catalogue_token(&mut result, catalogue_token);
        Ok(result)
    }

    fn handle_ui_request(
        &mut self,
        request: &UiCommand,
        gl: Option<&glow::Context>,
    ) -> Result<serde_json::Value> {
        anyhow::ensure!(
            !request.is_cancelled(),
            UiFailure::new("cancelled", "The request was cancelled")
        );
        match &request.kind {
            UiCommandKind::ListTracks => self.catalogue(),
            UiCommandKind::OpenCircuit { package } => self.open_circuit(package, gl),
            UiCommandKind::OpenTrack(command) => self.open_track_for_mcp(command, gl, request),
        }
    }

    fn new(creation: &eframe::CreationContext<'_>) -> Self {
        crate::theme::install(&creation.egui_ctx);
        let settings = Settings::load();
        let mcp_port = settings
            .mcp_port
            .map(|port| port.to_string())
            .unwrap_or_default();
        Self {
            installation: None,
            pending_track_open: None,
            document: Default::default(),
            preview: None,
            render_track: None,
            rendered_import_generation: 0,
            rendered_circuit_generation: 0,
            glb_import: GlbImportDialog::default(),
            view: View::near([0.0; 3]),
            draft: None,
            scene_tab: SceneTab::Objects,
            edge_draft: None,
            next_draft_generation: 0,
            edge_diagnostics_only: false,
            edge_filter: String::new(),
            object_draft: None,
            create_object_draft: None,
            object_filter: String::new(),
            reveal_selection: false,
            compact_inspector_open: false,
            gizmo_mode: GizmoMode::Move,
            object_drag: None,
            delete_request: None,
            enhanced_export: None,
            texture_import: None,
            texture_previews: TexturePreviews::default(),
            mcp: None,
            pending_viewport: None,
            pending_asset_preview: None,
            mcp_port,
            settings,
            status: String::new(),
            error: false,
            missing_enhanced: false,
        }
    }

    fn report(&mut self, result: Result<String>) {
        self.error = result.is_err();
        self.missing_enhanced = result
            .as_ref()
            .is_err_and(|error| error.is::<track_loader::MissingEnhanced>());
        self.status = result.unwrap_or_else(|error| format!("{error:#}"));
    }

    fn create_installed_circuit(
        &mut self,
        template: &str,
        gl: Option<&glow::Context>,
    ) -> Result<()> {
        let source = self
            .installation
            .as_ref()
            .context("Open the game folder first")?;
        track_loader::require_enhanced(&source.root)?;
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open circuit route")
            .add_filter("Circuit JSON", &["json"])
            .pick_file()
        else {
            return Ok(());
        };
        let route = Circuit::read(&path)?;
        let installed = circuit::install(&route, source, template)?;
        self.installation = Some(Installation::discover(&source.root).with_context(|| {
            format!(
                "Circuit installed at {}. Cannot refresh the track list",
                installed.directory.display()
            )
        })?);
        self.report(Ok(String::new()));
        self.open_track(&route.id, gl, false);
        anyhow::ensure!(
            !self.error,
            "Circuit installed at {}. {}",
            installed.directory.display(),
            self.status
        );
        let loader_status = if installed.loader_installed {
            "Track Loader installed. "
        } else {
            ""
        };
        let race_type = if installed.circuit_race_type {
            ""
        } else {
            " The loader uses its default race type."
        };
        self.report(Ok(format!(
            "{} added to CustomTracks. {loader_status}Start or restart the game to see it.{race_type}",
            route.id
        )));
        Ok(())
    }

    fn missing_enhanced_dialog(&mut self, ctx: &egui::Context) {
        if !self.missing_enhanced {
            return;
        }
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("missing-nfs5-enhanced")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Install NFS5 Enhanced");
            ui.label(&self.status);
            ui.hyperlink_to(
                "Open NFS5 Enhanced releases",
                track_loader::ENHANCED_RELEASES,
            );
            close = ui.button("Close").clicked();
        });
        if close || response.should_close() {
            self.missing_enhanced = false;
        }
    }

    fn discover(&mut self, path: &Path) -> Option<String> {
        let result = Installation::discover(path).map(|installation| {
            let first = installation.tracks.first().map(|track| track.id.clone());
            let status = format!("Found {} tracks", installation.tracks.len());
            self.installation = Some(installation);
            self.pending_track_open = None;
            (status, first)
        });
        let first = result.as_ref().ok().and_then(|(_, first)| first.clone());
        self.report(result.map(|(status, _)| status));
        first
    }

    fn open_track(&mut self, id: &str, gl: Option<&glow::Context>, confirmed: bool) {
        self.fail_pending_viewport("The track is changing");
        self.fail_pending_asset_preview("The track is changing");
        if self.installation.is_none() {
            return;
        }
        let shared = self.document.clone();
        let mut active = shared.lock().expect("editor state");
        if !confirmed && active.as_ref().is_some_and(Document::has_unsaved_changes) {
            self.pending_track_open = Some(id.to_owned());
            return;
        }
        let outcome = (|| {
            let gl = gl.context("OpenGL is required for the track viewport")?;
            let prepared = self.prepare_track(id, LoadPolicy::new(true))?;
            self.commit_prepared_track(prepared, Some(gl), None, None, Some(&mut active))
        })();
        if let Err(error) = outcome {
            self.report(Err(error));
        }
    }

    /// Runs one shared history transition for toolbar clicks and MCP requests.
    fn apply_history(&mut self, action: HistoryAction) -> bool {
        let changed = {
            let mut active = self.document.lock().expect("editor state");
            let Some(document) = active.as_mut() else {
                return false;
            };
            let changed = match action {
                HistoryAction::Undo => document.can_undo(),
                HistoryAction::Redo => document.can_redo(),
            };
            if changed {
                match action {
                    HistoryAction::Undo => document.undo(),
                    HistoryAction::Redo => document.redo(),
                }
            }
            changed
        };
        if changed {
            self.clear_history_drafts();
        }
        changed
    }

    fn clear_history_drafts(&mut self) {
        self.draft = None;
        self.object_draft = None;
        self.edge_draft = None;
        self.object_drag = None;
        self.delete_request = None;
    }

    fn queue_viewport(&mut self, request: ViewportRequest) {
        if self.pending_viewport.is_some() {
            request.fail_busy("Another viewport capture is already pending");
            return;
        }
        if self.preview.is_none() {
            request.fail_unavailable("The viewport renderer is unavailable");
            return;
        }
        if let Some(message) = self.viewport_obstruction() {
            request.fail_unavailable(message);
            return;
        }
        if let Some(bound) = request.bind(&self.document) {
            self.pending_viewport = Some(bound);
        }
    }

    fn viewport_obstruction(&self) -> Option<&'static str> {
        if self.object_drag.is_some() {
            Some("Finish the active viewport drag before capturing")
        } else if self.compact_inspector_open {
            Some("Close the inspector before capturing the viewport")
        } else if self.viewport_is_covered() {
            Some("Close panels and dialogs before capturing the viewport")
        } else {
            None
        }
    }

    fn viewport_paint_blocker(&self, rect: egui::Rect, overlay: Option<egui::Rect>) -> bool {
        overlay.is_some() || !rect.is_positive() || self.viewport_obstruction().is_some()
    }

    fn fail_pending_viewport(&mut self, message: &str) {
        if let Some(bound) = self.pending_viewport.take() {
            bound.deliver_failure(CaptureFailure::Unavailable(message.to_owned()));
        }
    }

    fn queue_asset_preview(&mut self, request: AssetPreviewCommand) {
        if self.pending_asset_preview.is_some() {
            request.fail_busy("Another asset preview is already pending");
            return;
        }
        if self.preview.is_none() {
            request.fail_unavailable("The viewport renderer is unavailable");
            return;
        }
        if let Some(bound) = request.bind(&self.document) {
            self.pending_asset_preview = Some(bound);
        }
    }

    fn fail_pending_asset_preview(&mut self, message: &str) {
        if let Some(bound) = self.pending_asset_preview.take() {
            bound.deliver_failure(viewport::IsolatedPreviewFailure::Unavailable(
                message.to_owned(),
            ));
        }
    }

    fn render_asset_preview(&mut self, gl: Option<&glow::Context>) {
        let Some(bound) = self.pending_asset_preview.take() else {
            return;
        };
        if bound.is_closed() {
            return;
        }
        let Some(gl) = gl else {
            bound.deliver_failure(viewport::IsolatedPreviewFailure::Unavailable(
                "The viewport renderer is unavailable".to_owned(),
            ));
            return;
        };
        let Some(preview) = self.preview.clone() else {
            bound.deliver_failure(viewport::IsolatedPreviewFailure::Unavailable(
                "The viewport renderer is unavailable".to_owned(),
            ));
            return;
        };
        let PreviewSnapshot::LibraryModel { mesh, .. } = &bound.snapshot().target else {
            bound.deliver_failure(viewport::IsolatedPreviewFailure::Unavailable(
                "The resolved target is not a model".to_owned(),
            ));
            return;
        };
        let mesh = *mesh;
        let size = bound.max_dimension();
        match preview.render_isolated(gl, mesh, size) {
            Ok(frame) => bound.deliver_frame(frame),
            Err(failure) => bound.deliver_failure(failure),
        }
    }

    fn viewport_is_covered(&self) -> bool {
        self.pending_track_open.is_some()
            || self.enhanced_export.is_some()
            || self.missing_enhanced
            || self.texture_previews.open.is_some()
            || self.delete_request.is_some()
            || self.create_object_draft.is_some()
            || self.texture_import.is_some()
            || self.glb_import.is_open()
    }

    fn paint_viewport_capture(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        overlay: Option<egui::Rect>,
        gl: Option<&glow::Context>,
    ) {
        let Some(bound) = self.pending_viewport.take() else {
            return;
        };
        if bound.is_closed() {
            return;
        }
        if gl.is_none() {
            bound.deliver_failure(CaptureFailure::Unavailable(
                "The viewport renderer is unavailable".to_owned(),
            ));
            return;
        }
        if self.viewport_paint_blocker(rect, overlay) {
            bound.deliver_failure(CaptureFailure::Unavailable(
                "The viewport is busy, covered, or incomplete".to_owned(),
            ));
            return;
        }
        let document = self.document.clone();
        let (document_id, revision) = {
            let (document_id, revision) = bound.target();
            (document_id.to_owned(), revision)
        };
        let is_current = move || {
            let active = document.lock().expect("editor state");
            active.as_ref().is_some_and(|document| {
                document.revision() == revision
                    && Document::context(Some(document)).document_id.as_deref()
                        == Some(document_id.as_str())
            })
        };
        viewport::paint_capture(painter, rect, is_current, move |result| match result {
            Ok(frame) => bound.deliver_frame(frame),
            Err(failure) => bound.deliver_failure(failure),
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, palette: Palette) {
        ui.horizontal(|ui| {
            let (track_id, undo, redo) =
                self.document.lock().expect("editor state").as_ref().map_or(
                    (None, false, false),
                    |document| {
                        (
                            Some(document.track_id().to_owned()),
                            document.can_undo(),
                            document.can_redo(),
                        )
                    },
                );
            let active = track_id.as_deref().unwrap_or("No track open");
            ui.label(
                RichText::new(active)
                    .size(16.0)
                    .strong()
                    .color(if track_id.is_some() {
                        palette.accent
                    } else {
                        palette.muted
                    }),
            );
            let mut browse = false;
            let mut create_circuit = false;
            let mut export_enhanced = false;
            let can_export = self.document.lock().expect("editor state").as_ref()
                .is_some_and(Document::can_export_track_loader_package);
            let mut requested_track = None;
            ui.menu_button("Track…", |ui| {
                ui.set_min_width(210.0);
                if let Some(installation) = &self.installation {
                    ui.label("Installed tracks");
                    egui::ScrollArea::vertical()
                        .max_height(230.0)
                        .show(ui, |ui| {
                            for track in &installation.tracks {
                                if ui.button(&track.id).clicked() {
                                    requested_track = Some(track.id.clone());
                                }
                            }
                        });
                    ui.separator();
                }
                browse = ui.button("Open installation…").clicked();
                create_circuit = ui.add_enabled(track_id.is_some() && self.installation.is_some(),
                    egui::Button::new("Create circuit from JSON…")).clicked();
                export_enhanced = ui.add_enabled(can_export,
                    egui::Button::new("Export track loader package…")).clicked();
                if browse || create_circuit || export_enhanced || requested_track.is_some() {
                    ui.close();
                }
            });
            if export_enhanced
                && let Some(id) = track_id.clone()
            {
                let metadata = self.document.lock().expect("editor state").as_ref()
                    .and_then(Document::package_metadata);
                self.enhanced_export = Some(EnhancedExportDraft::new(id, metadata));
            }
            if create_circuit
                && let Some(template) = track_id.as_deref()
                && let Err(error) = self.create_installed_circuit(template, frame.gl().map(Arc::as_ref))
            {
                self.report(Err(error));
            }
            if browse
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Select the game installation")
                    .pick_folder()
                && let Some(id) = self.discover(&path)
            {
                self.open_track(&id, frame.gl().map(Arc::as_ref), false);
                ui.ctx().request_repaint();
            }
            if let Some(id) = requested_track {
                self.open_track(&id, frame.gl().map(Arc::as_ref), false);
                ui.ctx().request_repaint();
            }
            ui.separator();
            let undo_clicked = ui.add_enabled(undo, egui::Button::new("Undo")).clicked();
            let redo_clicked = ui.add_enabled(redo, egui::Button::new("Redo")).clicked();
            if undo_clicked || redo_clicked {
                let action = if undo_clicked {
                    HistoryAction::Undo
                } else {
                    HistoryAction::Redo
                };
                if self.apply_history(action) {
                    self.report(Ok(action.status().to_owned()));
                }
            }
            let (can_save, can_export, can_stage) =
                self.document.lock().expect("editor state").as_ref().map_or(
                    (false, false, false),
                    |document| {
                        (
                            document.has_in_place_changes(),
                            document.has_pending_textures(),
                            document.can_stage_track(),
                        )
                    },
                );
            let (save_clicked, export_clicked, stage_clicked) = ui
                .with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let save = ui
                        .add_enabled(
                            can_save,
                            egui::Button::new(RichText::new("Save changes").strong()),
                        )
                        .on_hover_text(
                            "Save all changed track resources to the active installation atomically",
                        )
                        .clicked();
                    let export = ui
                        .add_enabled(can_export, egui::Button::new("Export textures…"))
                        .on_hover_text("Stage the current FSH in a separate folder")
                        .clicked();
                    let stage = ui
                        .add_enabled(can_stage, egui::Button::new("Stage track…"))
                        .on_hover_text("Export CRP, FSH and any available forward SCN and EDG")
                        .clicked();
                    (save, export, stage)
                })
                .inner;
            if save_clicked {
                let report = self
                    .document
                    .lock()
                    .expect("editor state")
                    .as_mut()
                    .map(Document::save_changes);
                if let Some(report) = report {
                    let mut messages = Vec::new();
                    if !report.saved.is_empty() {
                        let files = report
                            .saved
                            .iter()
                            .map(|path| path.file_name().unwrap_or_default().to_string_lossy())
                            .collect::<Vec<_>>()
                            .join(", ");
                        messages.push(format!("Saved {files}"));
                    }
                    messages.extend(
                        report
                            .failed
                            .iter()
                            .map(|error| format!("Save failed · {error}")),
                    );
                    let status = messages.join(" · ");
                    self.report(if !report.failed.is_empty() {
                        Err(anyhow::anyhow!("{status}"))
                    } else if status.is_empty() {
                        Ok("No changes to save".into())
                    } else {
                        Ok(status)
                    });
                }
            }
            if export_clicked
                && let Some(parent) = rfd::FileDialog::new()
                    .set_title("Select a staging folder for the texture archive")
                    .pick_folder()
            {
                let outcome = self
                    .document
                    .lock()
                    .expect("editor state")
                    .as_mut()
                    .context("No track open")
                    .and_then(|document| document.export_textures(&parent))
                    .map(|path| format!("Exported {}", path.display()));
                self.report(outcome);
            }
            if stage_clicked
                && let Some(parent) = rfd::FileDialog::new()
                    .set_title("Select a track staging folder")
                    .pick_folder()
            {
                let outcome = self
                    .document
                    .lock()
                    .expect("editor state")
                    .as_ref()
                    .context("No track open")
                    .and_then(|document| document.stage_track(&parent))
                    .map(|path| format!("Staged track at {}", path.display()));
                self.report(outcome);
            }
        });
    }

    fn track_open_dialog(&mut self, ctx: &egui::Context, gl: Option<&glow::Context>) {
        let Some(id) = self.pending_track_open.as_deref() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let dialog = egui::Modal::new(egui::Id::new("replace-track")).show(ctx, |ui| {
            ui.heading(format!("Open {id}?"));
            ui.label("Opening a track discards unsaved changes and undo history.");
            ui.horizontal(|ui| {
                confirm = ui.button("Replace track").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if confirm || cancel || dialog.should_close() {
            let requested_track = self.pending_track_open.take();
            if confirm && let Some(id) = requested_track {
                self.open_track(&id, gl, true);
            }
        }
    }

    fn enhanced_export_dialog(&mut self, ctx: &egui::Context, palette: Palette) {
        let Some(draft) = self.enhanced_export.as_mut() else {
            return;
        };
        let mut export = None;
        let mut cancel = false;
        let dialog = egui::Modal::new(egui::Id::new("export-enhanced-package")).show(ctx, |ui| {
            ui.set_width(470.0);
            ui.heading("Export track loader package");
            ui.label(
                RichText::new(format!(
                    "Track ID {} stays the same across exports.",
                    draft.id
                ))
                .color(palette.muted),
            );
            ui.add_space(8.0);
            egui::Grid::new("enhanced-export-metadata")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Display name");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.name)
                            .desired_width(300.0)
                            .hint_text("Circuit name in the track list"),
                    );
                    ui.end_row();
                    ui.label("Version");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.version)
                            .desired_width(160.0)
                            .hint_text("Optional"),
                    );
                    ui.end_row();
                    ui.label("Author");
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.author)
                            .desired_width(300.0)
                            .hint_text("Optional"),
                    );
                    ui.end_row();
                    ui.label("Track type");
                    ui.horizontal(|ui| {
                        use crate::enhanced_export::TrackType;
                        if draft.installed {
                            ui.radio_value(&mut draft.track_type, None, "Loader default");
                        }
                        ui.radio_value(&mut draft.track_type, Some(TrackType::Circuit), "Circuit");
                        ui.radio_value(&mut draft.track_type, Some(TrackType::Sprint), "Sprint");
                    });
                    ui.end_row();
                    ui.label("Rendering");
                    if draft.installed {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut draft.accelerate_rendering, None, "Loader default");
                            ui.radio_value(&mut draft.accelerate_rendering, Some(true), "Accelerated");
                            ui.radio_value(&mut draft.accelerate_rendering, Some(false), "Native");
                        });
                    } else {
                        ui.checkbox(draft.accelerate_rendering.get_or_insert(true), "Accelerated rendering");
                    }
                    ui.end_row();
                    ui.label("Textures");
                    ui.checkbox(&mut draft.preserve_texture_addressing, "Preserve texture addressing")
                        .on_hover_text("Use each material's clamp or repeat mode. Requires an accelerated loader with .samplers support.");
                    ui.end_row();
                });
            let metadata = crate::enhanced_export::Metadata {
                name: draft.name.clone(),
                version: Some(draft.version.trim().to_owned()).filter(|value| !value.is_empty()),
                author: Some(draft.author.trim().to_owned()).filter(|value| !value.is_empty()),
                track_type: draft.track_type,
                accelerate_rendering: draft.accelerate_rendering,
                preserve_texture_addressing: draft.preserve_texture_addressing,
            };
            let valid = crate::enhanced_export::validate(&draft.id, &metadata);
            if let Err(error) = &valid {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("{error:#}")).color(palette.danger));
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Players need nfs5_track_loader.asi. The ZIP includes the loader requirements and installation instructions.",
                )
                .color(palette.muted),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        valid.is_ok(),
                        egui::Button::new("Choose folder and export…"),
                    )
                    .clicked()
                {
                    export = Some(metadata);
                }
                cancel = ui.button("Cancel").clicked();
            });
        });
        if dialog.should_close() {
            cancel = true;
        }
        if cancel {
            self.enhanced_export = None;
            return;
        }
        let Some(metadata) = export else {
            return;
        };
        let Some(parent) = rfd::FileDialog::new()
            .set_title("Select a folder for the Track Loader package")
            .pick_folder()
        else {
            return;
        };
        let result = {
            let guard = self.document.lock().expect("editor state");
            guard
                .as_ref()
                .context("No track open")
                .and_then(|document| document.export_enhanced_package(&parent, &metadata))
        };
        match result {
            Ok(exported) => {
                self.enhanced_export = None;
                let warnings = exported.validation.warning_count;
                let suffix = if warnings == 0 {
                    String::new()
                } else {
                    format!(" ({warnings} warning(s))")
                };
                self.report(Ok(format!(
                    "Exported Track Loader package {}{suffix}",
                    exported.archive.display()
                )));
            }
            Err(error) => {
                self.enhanced_export = None;
                self.report(Err(error));
            }
        }
    }

    fn scene_panel(&mut self, ui: &mut egui::Ui, palette: Palette) {
        ui.heading("Scene");
        let shared = self.document.clone();
        let mut state = shared.lock().expect("editor state");
        let previous_tab = self.scene_tab;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.scene_tab, SceneTab::Objects, "Objects");
            ui.selectable_value(&mut self.scene_tab, SceneTab::Cameras, "Cameras");
            ui.selectable_value(&mut self.scene_tab, SceneTab::Edges, "Edges")
                .on_hover_text("Show and select collision edges in the viewport");
        });
        if previous_tab != self.scene_tab {
            if let Some(document) = state.as_mut() {
                document.set_objects_mode(self.scene_tab == SceneTab::Objects);
            }
            self.draft = None;
            self.object_drag = None;
            self.delete_request = None;
            self.create_object_draft = None;
        }
        ui.separator();
        if let Some(document) = state.as_mut() {
            match self.scene_tab {
                SceneTab::Objects => self.object_list(ui, document, palette),
                SceneTab::Cameras => self.camera_list(ui, document, palette),
                SceneTab::Edges => self.edge_list(ui, document, palette),
            }
        }
    }

    fn mcp_controls(&mut self, ui: &mut egui::Ui, palette: Palette) {
        if self.mcp.is_some() {
            if ui.button("Disable server").clicked() {
                self.mcp = None;
            }
        } else if ui.button("Enable server").clicked() {
            let requested = match self.mcp_port.trim() {
                "" => Ok(None),
                value => value
                    .parse::<u16>()
                    .ok()
                    .filter(|port| *port != 0)
                    .map(Some)
                    .ok_or_else(|| anyhow::anyhow!("MCP port must be between 1 and 65535")),
            };
            match requested
                .and_then(|port| Endpoint::start(self.document.clone(), ui.ctx().clone(), port))
            {
                Ok(endpoint) => {
                    self.mcp_port = endpoint.port.to_string();
                    self.settings.mcp_port = Some(endpoint.port);
                    self.mcp = Some(endpoint);
                    if let Err(error) = self.settings.save() {
                        self.report(Err(error));
                    }
                }
                Err(error) => self.report(Err(error)),
            }
        }
        let editable = self.mcp.is_none();
        ui.horizontal(|ui| {
            ui.label("Port");
            let response = ui.add_enabled(
                editable,
                egui::TextEdit::singleline(&mut self.mcp_port)
                    .hint_text("auto")
                    .desired_width(64.0),
            );
            if response.lost_focus() {
                self.save_mcp_port();
            }
        });
        if let Some(endpoint) = &self.mcp {
            ui.label(
                RichText::new("Disable the server to change the port.")
                    .small()
                    .color(palette.muted),
            );
            ui.label(
                RichText::new(&endpoint.url)
                    .monospace()
                    .color(palette.accent),
            );
            if ui.button("Copy endpoint").clicked() {
                ui.ctx().copy_text(endpoint.url.clone());
            }
        }
    }

    fn save_mcp_port(&mut self) {
        let port = match self.mcp_port.trim() {
            "" => None,
            value => match value.parse::<u16>() {
                Ok(port) if port != 0 => Some(port),
                _ => return,
            },
        };
        if self.settings.mcp_port != port {
            self.settings.mcp_port = port;
            if let Err(error) = self.settings.save() {
                self.report(Err(error));
            }
        }
    }

    fn select_object(&mut self, document: &mut Document, id: Option<usize>) {
        if document.selected_object_id != id {
            document.selected_object_id = id;
            self.object_draft = None;
            self.object_drag = None;
        }
    }

    fn object_list(&mut self, ui: &mut egui::Ui, document: &mut Document, palette: Palette) {
        let mut create = false;
        let mut create_knockable = false;
        ui.horizontal_wrapped(|ui| {
            let response = ui.add_enabled(
                document.can_create_objects(),
                egui::Button::new("Add object…"),
            );
            let response = if let Some(reason) = document.creation_unavailable_reason() {
                response.on_hover_text(reason)
            } else {
                response
            };
            create = response.clicked();
            let donor = document.knockable_preview();
            let response = ui.add_enabled(donor.is_ok(), egui::Button::new("Add knockable"));
            create_knockable = if let Err(error) = donor {
                response.on_hover_text(error.to_string()).clicked()
            } else {
                response.clicked()
            };
            if ui
                .add_enabled(
                    document.can_import_objects(),
                    egui::Button::new("Import GLB…"),
                )
                .clicked()
            {
                self.glb_import.request_open();
            }
        });
        if create || create_knockable {
            let transform = document.selected_object().map_or_else(
                || Transform::new(self.view.target(70.0)),
                |object| object.transform,
            );
            let mut draft = CreateObjectDraft::new(transform);
            draft.knockable = create_knockable;
            if create_knockable {
                draft.selected = Some(crate::knockable::CONE);
            }
            self.create_object_draft = Some(draft);
        }
        let filter_changed = ui
            .add(
                egui::TextEdit::singleline(&mut self.object_filter)
                    .hint_text("Filter by name or ID")
                    .desired_width(f32::INFINITY),
            )
            .changed();
        let filter = self.object_filter.trim().to_lowercase();
        let visible: Vec<_> = document
            .objects()
            .filter(|object| {
                filter.is_empty()
                    || object.name.to_lowercase().contains(&filter)
                    || object.id.to_string().contains(&filter)
            })
            .collect();
        let mut scroll = egui::ScrollArea::vertical().id_salt("object-list");
        if filter_changed {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        let selected = document.selected_object();
        let selected_id = selected.map(|object| object.id);
        if std::mem::take(&mut self.reveal_selection)
            && let Some(index) = visible
                .iter()
                .position(|object| Some(object.id) == selected_id)
        {
            scroll = reveal_scene_row(scroll, ui, index);
        }
        if visible.is_empty() {
            ui.label(RichText::new("No matching objects").color(palette.muted));
        }
        let selected_group = selected.and_then(|object| object.model_group);
        let mut clicked = None;
        scroll.show_rows(ui, SCENE_ROW_HEIGHT, visible.len(), |ui, rows| {
            for object in &visible[rows] {
                let response = scene_row(
                    ui,
                    object.id,
                    &object.name,
                    &object.model_group.map_or_else(
                        || format!("{} #{}", object_source(object.source), object.id),
                        |group| format!("Model group #{group} · object #{}", object.id),
                    ),
                    selected_id == Some(object.id)
                        || selected_group.is_some() && selected_group == object.model_group,
                    palette,
                );
                if response.clicked() {
                    clicked = Some(object.id);
                }
                if response.double_clicked() {
                    self.view.focus(object.transform.position);
                }
            }
        });
        if clicked.is_some() {
            self.select_object(document, clicked);
        }
    }

    fn camera_list(&mut self, ui: &mut egui::Ui, document: &mut Document, palette: Palette) {
        ui.collapsing("Opening flythrough", |ui| {
            if let Err(error) = intro_camera_controls(ui, document) {
                ui.label(format!("{error:#}"));
            }
        });
        let mut scroll = egui::ScrollArea::vertical().id_salt("camera-list");
        if std::mem::take(&mut self.reveal_selection)
            && let Some(index) = document
                .cameras
                .iter()
                .position(|camera| Some(camera.id) == document.selected)
        {
            scroll = reveal_scene_row(scroll, ui, index);
        }
        scroll.show_rows(ui, SCENE_ROW_HEIGHT, document.cameras.len(), |ui, rows| {
            let mut selected = None;
            for camera in &document.cameras[rows] {
                let response = scene_row(
                    ui,
                    camera.id,
                    &camera.name,
                    &format!("#{}", camera.id),
                    document.selected == Some(camera.id),
                    palette,
                );
                if response.clicked() {
                    selected = Some(camera.id);
                }
                if response.double_clicked() {
                    self.view.focus(camera.position);
                }
            }
            if let Some(id) = selected {
                self.select_camera(document, id);
            }
        });
    }

    fn select_camera(&mut self, document: &mut Document, id: usize) {
        if document.selected != Some(id) {
            document.select(id);
            self.draft = None;
        }
    }

    fn select_edge(&mut self, document: &mut Document, id: usize) {
        if document.selected_edge != Some(id) {
            document.selected_edge = Some(id);
            self.edge_draft = None;
        }
    }

    /// Reserve a token that is unique for every edge draft this editor creates.
    /// The counter survives draft discard and track switches so widget scopes
    /// never repeat across documents that share a revision and edge ID.
    fn reserve_draft_generation(&mut self) -> u64 {
        let generation = self.next_draft_generation;
        self.next_draft_generation = generation.wrapping_add(1);
        generation
    }

    fn edge_list(&mut self, ui: &mut egui::Ui, document: &mut Document, palette: Palette) {
        let Some(edges) = &document.edges else {
            ui.label("Collision edges unavailable. This track has no EDG file.");
            return;
        };
        ui.label(format!("{} collision edges", edges.len()));
        if document.has_edge_changes() {
            ui.label(
                RichText::new("Edge edits are included in Stage track…").color(palette.warning),
            );
        }
        let mut filter_changed = ui
            .checkbox(&mut self.edge_diagnostics_only, "Diagnostics only")
            .changed();
        filter_changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.edge_filter)
                    .hint_text("Find by record ID")
                    .desired_width(f32::INFINITY),
            )
            .changed();
        let filter = self.edge_filter.trim();
        let matching_id = filter.parse::<usize>().ok();
        let rows: Vec<_> = edges
            .iter()
            .filter(|(id, _)| filter.is_empty() || matching_id == Some(*id))
            .filter_map(|(id, edge)| {
                let effective = EffectiveEdge::new(edge);
                let diagnostic = edge_diagnostic(&effective);
                (!self.edge_diagnostics_only || diagnostic.is_some())
                    .then_some((id, edge, effective, diagnostic))
            })
            .collect();
        let mut scroll = egui::ScrollArea::vertical().id_salt("edge-list");
        if filter_changed {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        if std::mem::take(&mut self.reveal_selection)
            && let Some(index) = rows
                .iter()
                .position(|(id, _, _, _)| Some(*id) == document.selected_edge)
        {
            scroll = reveal_scene_row(scroll, ui, index);
        }
        if rows.is_empty() {
            ui.label("No matching collision edges.");
        }
        let mut selected = None;
        scroll.show_rows(ui, SCENE_ROW_HEIGHT, rows.len(), |ui, range| {
            for (id, edge, effective, diagnostic) in &rows[range] {
                let response = scene_row(
                    ui,
                    *id,
                    &format!("Edge #{id}"),
                    diagnostic.unwrap_or_else(|| material_name(edge.tag as u8)),
                    document.selected_edge == Some(*id),
                    palette,
                );
                if response.clicked() {
                    selected = Some(*id);
                }
                if response.double_clicked()
                    && let Some(position) = edge_focus(effective)
                {
                    self.view.focus(position);
                }
            }
        });
        if let Some(id) = selected {
            self.select_edge(document, id);
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, compact: bool, palette: Palette) {
        ui.horizontal(|ui| {
            ui.heading("Inspector");
            if compact {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        self.compact_inspector_open = false;
                    }
                });
            }
        });
        ui.separator();
        let document = self.document.clone();
        let mut state = document.lock().expect("editor state");
        if let Some(document) = state.as_mut() {
            egui::ScrollArea::vertical()
                .id_salt("inspector-properties")
                .show(ui, |ui| match self.scene_tab {
                    SceneTab::Objects => self.object_inspector(ui, document, palette),
                    SceneTab::Cameras => self.camera_inspector(ui, document, palette),
                    SceneTab::Edges => {
                        self.edge_inspector(ui, document, palette);
                    }
                });
        }
    }

    fn object_inspector(&mut self, ui: &mut egui::Ui, document: &mut Document, palette: Palette) {
        let Some(object) = document.selected_object() else {
            self.object_draft = None;
            ui.label(
                RichText::new("Select an object in the list or click its mesh in the viewport.")
                    .color(palette.muted),
            );
            return;
        };
        let id = object.id;
        ui.label(RichText::new(&object.name).strong());
        ui.label(
            RichText::new(format!("{} #{}", object_source(object.source), id))
                .monospace()
                .color(palette.muted)
                .small(),
        );
        ui.add_space(5.0);
        let revision = document.revision();
        let draft = self
            .object_draft
            .get_or_insert_with(|| ObjectDraft::new(revision, object.transform));
        if draft.revision != revision && draft.pristine() {
            *draft = ObjectDraft::new(revision, object.transform);
        }
        let current = draft.revision == revision;
        ui.label(RichText::new("Position").strong());
        ui.label(RichText::new("Game-space XYZ").small().color(palette.muted));
        coordinate_fields(ui, "object-position", &mut draft.position);
        let move_clicked = ui
            .add_enabled(current, egui::Button::new("Apply position"))
            .clicked();
        ui.add_space(5.0);
        ui.label(RichText::new("Rotation").strong());
        ui.label(
            RichText::new("World axes · degrees from import")
                .small()
                .color(palette.muted),
        );
        coordinate_fields(ui, "object-rotation", &mut draft.rotation);
        let rotate_clicked = ui
            .add_enabled(current, egui::Button::new("Apply rotation"))
            .clicked();
        ui.separator();
        let delete_clicked = ui
            .add_enabled(current, egui::Button::new("Delete object…"))
            .clicked();
        let edit = if move_clicked {
            Some(parse_fields(&draft.position).map(ObjectEdit::Move))
        } else if rotate_clicked {
            Some(parse_fields(&draft.rotation).map(ObjectEdit::Rotate))
        } else {
            None
        };
        ui.separator();
        self.object_texture_list(ui, document, id, palette);
        if !current {
            ui.label(
                RichText::new("The scene changed. Refresh the object before applying.")
                    .color(palette.accent),
            );
            if ui.button("Refresh").clicked() {
                self.object_draft = None;
            }
            return;
        }
        if delete_clicked {
            self.delete_request = Some(id);
            return;
        }
        let Some(edit) = edit else {
            return;
        };
        let result = edit
            .and_then(|edit| document.edit_object(id, edit))
            .map(|result| {
                if result.object.is_none() {
                    "Object deleted"
                } else if result.changed {
                    "Object updated"
                } else {
                    "Object is unchanged"
                }
                .to_owned()
            });
        if result.is_ok() {
            self.object_draft = None;
        }
        self.report(result);
    }

    fn object_texture_list(
        &mut self,
        ui: &mut egui::Ui,
        document: &Document,
        id: usize,
        palette: Palette,
    ) {
        self.texture_previews.select(Some(id));
        ui.label(RichText::new("Textures").strong());
        let Ok(textures) = document.object_textures(id) else {
            return;
        };
        if textures.is_empty() {
            ui.label(RichText::new("No replaceable track textures").color(palette.muted));
            return;
        }
        ui.label(
            RichText::new("Replacement affects every surface using the texture.")
                .small()
                .color(palette.muted),
        );
        for texture in textures {
            ui.push_id(texture.name, |ui| {
                ui.horizontal(|ui| {
                    let (response, painter) =
                        ui.allocate_painter(egui::Vec2::splat(56.0), egui::Sense::click());
                    if ui.is_rect_visible(response.rect)
                        && let Some(preview) = document.texture_preview(texture.name)
                    {
                        let image = self.texture_previews.image(ui.ctx(), &preview);
                        paint_texture_preview(
                            &painter,
                            response.rect,
                            &preview,
                            image,
                            7.0,
                            palette,
                        );
                        let stroke = ui.style().interact(&response).fg_stroke.color;
                        let border = if response.hovered() || response.has_focus() {
                            stroke
                        } else {
                            palette.border
                        };
                        painter.rect_stroke(
                            response.rect,
                            0.0,
                            (1.0, border),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let label = format!("Preview texture {}", texture.name);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label)
                    });
                    if response
                        .on_hover_text(label)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.texture_previews.open = Some(texture.name.to_owned());
                    }
                    ui.vertical(|ui| {
                        ui.label(RichText::new(texture.name).strong());
                        let status = if texture.replaced { " · Replaced" } else { "" };
                        ui.label(
                            RichText::new(format!(
                                "{} × {}{status}",
                                texture.width, texture.height
                            ))
                            .small()
                            .color(if texture.replaced {
                                palette.accent
                            } else {
                                palette.muted
                            }),
                        );
                        if ui.button("Replace PNG…").clicked() {
                            let context = Document::context(Some(document));
                            self.texture_import = Some((
                                context.document_id.unwrap(),
                                document.revision(),
                                texture.name.to_owned(),
                            ));
                        }
                    });
                });
            });
        }
    }

    fn texture_preview_dialog(&mut self, ctx: &egui::Context, palette: Palette) {
        let guard = self.document.lock().expect("editor state");
        let document = guard.as_ref();
        let selection = document
            .and_then(Document::selected_object)
            .map(|object| object.id);
        self.texture_previews.select(selection);
        let Some(name) = self.texture_previews.open.as_deref() else {
            return;
        };
        let Some(preview) = document.and_then(|document| document.texture_preview(name)) else {
            self.texture_previews.open = None;
            return;
        };
        let image = self.texture_previews.image(ctx, &preview);
        let available = ctx.content_rect().size();
        let size = egui::vec2(available.x * 0.72, available.y * 0.68).min(egui::vec2(760.0, 620.0));
        let modal = egui::Modal::new(egui::Id::new("texture-preview")).show(ctx, |ui| {
            ui.set_width(size.x);
            let close = ui
                .horizontal(|ui| {
                    ui.heading(preview.state.name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.button("Close").clicked()
                    })
                    .inner
                })
                .inner;
            let status = if preview.state.replaced {
                " · Replaced"
            } else {
                ""
            };
            ui.label(
                RichText::new(format!(
                    "{} × {}{status}",
                    preview.state.width, preview.state.height
                ))
                .color(palette.muted),
            );
            let (response, painter) = ui.allocate_painter(size, egui::Sense::hover());
            paint_texture_preview(&painter, response.rect, &preview, image, 14.0, palette);
            close
        });
        if modal.inner || modal.should_close() {
            self.texture_previews.open = None;
        }
    }

    fn import_texture(&mut self, context: &egui::Context) {
        let Some((id, revision, name)) = self.texture_import.take() else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(format!("Replace texture {name}"))
            .add_filter("PNG image", &["png"])
            .pick_file()
        else {
            return;
        };
        let result = (|| {
            let bytes = read_png(&path)?;
            let mut active = self.document.lock().expect("editor state");
            let document = active.as_mut().context("No track open")?;
            document.check_revision(&id, revision)?;
            let edit = document.replace_texture(&name, &bytes)?;
            Ok(if edit.changed {
                format!("Updated texture {name}")
            } else {
                format!("Texture {name} is unchanged")
            })
        })();
        self.report(result);
        context.request_repaint();
    }

    fn camera_inspector(&mut self, ui: &mut egui::Ui, document: &mut Document, palette: Palette) {
        let Some(camera) = document.selected_camera() else {
            ui.label(
                RichText::new("Select a camera in the list or viewport.").color(palette.muted),
            );
            return;
        };
        ui.label(RichText::new(&camera.name).strong());
        ui.add_space(5.0);
        ui.label(RichText::new("Position").strong());
        ui.label(RichText::new("Game-space XYZ").small().color(palette.muted));
        let revision = document.revision();
        let draft = self.draft.get_or_insert_with(|| Draft {
            revision,
            position: camera.position,
            fields: camera.position.map(|axis| axis.to_string()),
        });
        let is_stale = draft.revision != revision;
        if is_stale && draft.pristine() {
            draft.revision = revision;
            draft.position = camera.position;
            draft.fields = camera.position.map(|axis| axis.to_string());
        }
        coordinate_fields(ui, "camera-position", &mut draft.fields);
        let stale_draft = draft.revision != revision;
        if stale_draft {
            ui.label(
                RichText::new("The scene changed. Refresh the coordinates before applying.")
                    .color(palette.accent),
            );
            let [x, y, z] = camera.position;
            ui.monospace(format!("Current: {x}, {y}, {z}"));
        }
        let mut apply = false;
        let mut refresh = false;
        ui.horizontal(|ui| {
            apply = ui
                .add_enabled(!stale_draft, egui::Button::new("Apply position"))
                .clicked();
            refresh = ui.button("Refresh").clicked();
        });
        if apply {
            let result = parse_fields(&draft.fields)
                .and_then(|position| document.move_selected(position))
                .map(|result| {
                    if result.changed {
                        "Camera position updated"
                    } else {
                        "Camera position is unchanged"
                    }
                    .to_owned()
                });
            if result.is_ok() {
                self.draft = None;
            }
            self.report(result);
        } else if refresh {
            self.draft = None;
        }
    }

    fn edge_inspector(
        &mut self,
        ui: &mut egui::Ui,
        document: &mut Document,
        palette: Palette,
    ) -> Option<EdgeInspectorLayout> {
        let Some(edges) = &document.edges else {
            self.edge_draft = None;
            ui.label("Collision edges unavailable.");
            return None;
        };
        let Some((id, edge)) = document
            .selected_edge
            .and_then(|id| edges.get(id).map(|edge| (id, edge)))
        else {
            self.edge_draft = None;
            ui.label("Select an edge in the list or viewport.");
            return None;
        };
        ui.label(RichText::new(format!("Edge #{id}")).strong());
        let effective = EffectiveEdge::new(edge);
        if let Some(diagnostic) = edge_diagnostic(&effective) {
            ui.label(RichText::new(diagnostic).color(palette.warning));
        }
        if effective.collapsed {
            let [a, b] = effective.endpoints;
            ui.label("Effective endpoints (XYZ)");
            ui.monospace(format!("1  {}, {}, {}", a[0], a[1], a[2]));
            ui.monospace(format!("2  {}, {}, {}", b[0], b[1], b[2]));
        }
        if !effective.filtered {
            let [a, b] = effective.endpoints.map(Vec3::from);
            let delta = b - a;
            ui.monospace(format!("1 → 2  ΔXZ ({:.3}, {:.3})", delta.x, delta.z));
        }
        let endpoints = [edge.p1, edge.p2];
        let current_fields = endpoints.map(|point| point.map(|axis| axis.to_string()));
        let revision = document.revision();
        let rebuild = self
            .edge_draft
            .as_ref()
            .is_none_or(|draft| draft.revision != revision || draft.id != id);
        if rebuild {
            let generation = self.reserve_draft_generation();
            self.edge_draft = Some(EdgeDraft::new(revision, id, endpoints, generation));
        }
        let draft = self.edge_draft.as_mut().expect("edge draft");
        let mut layout = EdgeInspectorLayout {
            endpoints: [[egui::Id::NULL; 3]; 2],
            apply: egui::Rect::NOTHING,
        };
        ui.push_id(draft.scope(), |ui| {
            ui.label(RichText::new("Endpoint 1 (XYZ)").color(palette.accent));
            layout.endpoints[0] = coordinate_fields(ui, "edge-first", &mut draft.fields[0]);
            ui.label(RichText::new("Endpoint 2 (XYZ)").color(palette.warning));
            layout.endpoints[1] = coordinate_fields(ui, "edge-second", &mut draft.fields[1]);
        });

        let word = edge.tag as u8;
        ui.label("Wall material");
        egui::ComboBox::from_id_salt("edge-material")
            .selected_text(material_name(draft.material.unwrap_or(word)))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut draft.material,
                    None,
                    format!("Keep {} (0x{word:02X})", material_name(word)),
                );
                for (word, name) in MATERIALS {
                    ui.selectable_value(&mut draft.material, Some(word), name);
                }
            });
        let apply = ui.button("Apply edge");
        layout.apply = apply.rect;
        if apply.clicked() {
            // Preserve the exact source bits of every untouched field, even a legacy NaN.
            let mut edited = endpoints;
            let result = (|| {
                for point in 0..2 {
                    for axis in 0..3 {
                        if draft.fields[point][axis] != current_fields[point][axis] {
                            edited[point][axis] =
                                draft.fields[point][axis].trim().parse().with_context(|| {
                                    format!(
                                        "Endpoint {} has an invalid {} coordinate",
                                        point + 1,
                                        ["X", "Y", "Z"][axis]
                                    )
                                })?;
                        }
                    }
                }
                document.edit_edge(id, edited, draft.material)
            })();
            if result.is_ok() {
                self.edge_draft = None;
                ui.ctx().request_repaint();
            }
            self.report(result.map(|changed| {
                if changed {
                    "Collision edge updated"
                } else {
                    "Collision edge is unchanged"
                }
                .to_owned()
            }));
        }
        Some(layout)
    }

    fn viewport_toolbar(&mut self, ui: &mut egui::Ui, compact: bool) {
        let position = self
            .document
            .lock()
            .expect("editor state")
            .as_ref()
            .and_then(|document| match self.scene_tab {
                SceneTab::Objects => document
                    .selected_object()
                    .map(|object| object.transform.position),
                SceneTab::Cameras => document.selected_camera().map(|camera| camera.position),
                SceneTab::Edges => document
                    .edges
                    .as_ref()
                    .and_then(|edges| edges.get(document.selected_edge?))
                    .and_then(|edge| edge_focus(&EffectiveEdge::new(edge))),
            });
        ui.horizontal(|ui| {
            if self.scene_tab == SceneTab::Objects {
                ui.add_enabled_ui(position.is_some(), |ui| {
                    let previous_mode = self.gizmo_mode;
                    ui.selectable_value(&mut self.gizmo_mode, GizmoMode::Move, "Move");
                    ui.selectable_value(&mut self.gizmo_mode, GizmoMode::Rotate, "Rotate");
                    if self.gizmo_mode != previous_mode {
                        self.object_drag = None;
                    }
                });
                ui.separator();
            }
            if ui
                .add_enabled(position.is_some(), egui::Button::new("Focus"))
                .clicked()
                && let Some(position) = position
            {
                self.view.focus(position);
            }
            if compact {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.toggle_value(&mut self.compact_inspector_open, "Inspector");
                });
            }
        });
        ui.add_space(3.0);
    }

    fn compact_inspector(
        &mut self,
        ui: &mut egui::Ui,
        viewport: egui::Rect,
        palette: Palette,
    ) -> egui::Rect {
        let rect = egui::Rect::from_min_max(
            egui::pos2(viewport.right() - COMPACT_INSPECTOR_WIDTH, viewport.top()),
            viewport.right_bottom(),
        );
        egui::Area::new(egui::Id::new("compact-inspector"))
            .order(egui::Order::Middle)
            .fixed_pos(rect.min)
            .constrain_to(viewport)
            .show(ui.ctx(), |ui| {
                ui.set_max_size(rect.size());
                ui.set_min_size(rect.size());
                workspace_frame(palette, Chrome::Surface).show(ui, |ui| {
                    ui.set_min_size(rect.size() - egui::Vec2::splat(24.0));
                    self.inspector(ui, true, palette);
                });
            });
        rect
    }

    fn delete_dialog(&mut self, ctx: &egui::Context, palette: Palette) {
        let Some(id) = self.delete_request else {
            return;
        };
        let name = self
            .document
            .lock()
            .expect("editor state")
            .as_ref()
            .and_then(|document| document.object(id))
            .map(|object| object.name.clone());
        let Some(name) = name else {
            self.delete_request = None;
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("delete-object")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading("Delete object?");
            ui.add_space(8.0);
            ui.label(RichText::new(&name).strong().color(palette.text));
            ui.label(
                RichText::new("The object is removed from the scene. Undo can restore it.")
                    .color(palette.muted),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                confirm = ui
                    .add(
                        egui::Button::new(RichText::new("Delete").color(Color32::WHITE))
                            .fill(palette.danger_fill),
                    )
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if confirm {
            let result = {
                let mut guard = self.document.lock().expect("editor state");
                guard
                    .as_mut()
                    .context("Open a track first")
                    .and_then(|document| {
                        document.edit_object(id, ObjectEdit::Delete).map(|result| {
                            if result.changed {
                                "Object deleted"
                            } else {
                                "Object is unchanged"
                            }
                            .to_owned()
                        })
                    })
            };
            self.object_draft = None;
            self.object_drag = None;
            self.delete_request = None;
            self.report(result);
        } else if cancel {
            self.delete_request = None;
        }
    }

    fn refresh_track_meshes(&mut self, gl: Option<&glow::Context>) {
        let Some(gl) = gl else { return };
        self.glb_import.destroy_retired_preview(gl);
        let shared = self.document.clone();
        let guard = shared.lock().expect("editor state");
        if let (Some(document), Some(track)) = (guard.as_ref(), self.render_track.as_ref()) {
            let (circuit_generation, road) = document.circuit_render_state();
            let route_changed = circuit_generation != self.rendered_circuit_generation;
            if !route_changed && document.import_generation() == self.rendered_import_generation {
                return;
            }
            let private_assets: Vec<_> = document.mesh_assets().cloned().collect();
            match track.preview(
                gl,
                document.imports(),
                None,
                road,
                &private_assets,
                document.knockable_preview().ok(),
            ) {
                Ok(preview) => {
                    if let Some(previous) = self.preview.replace(Arc::new(preview)) {
                        previous.destroy(gl);
                    }
                    self.rendered_import_generation = document.import_generation();
                    self.rendered_circuit_generation = circuit_generation;
                    self.texture_previews.images.clear();
                    if route_changed {
                        self.clear_history_drafts();
                    }
                }
                Err(error) => self.report(Err(error)),
            }
        }
    }

    fn create_object_dialog(&mut self, ctx: &egui::Context, palette: Palette) {
        let Some(mut draft) = self.create_object_draft.take() else {
            return;
        };
        let (assets, unavailable) = {
            let guard = self.document.lock().expect("editor state");
            match guard.as_ref() {
                Some(document) if draft.knockable => match document.knockable_preview() {
                    Ok(_) => (
                        vec![crate::objects::LibraryAsset {
                            tag: crate::knockable::CONE,
                            name: crate::knockable::NAME.to_owned(),
                            fourcc: "CONE".to_owned(),
                        }],
                        None,
                    ),
                    Err(error) => (Vec::new(), Some(error.to_string())),
                },
                Some(document) => (
                    document.assets().to_vec(),
                    document
                        .creation_unavailable_reason()
                        .map(std::string::ToString::to_string),
                ),
                None => (Vec::new(), Some("Open a track first".to_owned())),
            }
        };
        let can_create = unavailable.is_none();
        let filter = draft.filter.trim().to_lowercase();
        let visible: Vec<_> = assets
            .iter()
            .filter(|asset| {
                filter.is_empty()
                    || asset.name.to_lowercase().contains(&filter)
                    || asset.fourcc.to_lowercase().contains(&filter)
                    || asset.tag.to_string().contains(&filter)
            })
            .collect();
        let preview = self.preview.clone();
        let preview_selected = draft.selected;
        let list_height = (ctx.content_rect().height() * 0.45).clamp(220.0, 400.0);
        let mut create = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("create-object")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(if draft.knockable {
                "Add native knockable prop"
            } else {
                "Add object"
            });
            ui.label(
                RichText::new("Choose a track library asset and set its initial transform.")
                    .color(palette.muted),
            );
            if let Some(reason) = &unavailable {
                ui.label(RichText::new(reason).color(palette.warning));
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(330.0);
                    ui.set_min_height(list_height + 32.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.filter)
                            .hint_text("Filter by name or tag")
                            .desired_width(f32::INFINITY),
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("create-object-assets")
                        .max_height(list_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if visible.is_empty() {
                                ui.label(
                                    RichText::new("No matching library assets")
                                        .color(palette.muted),
                                );
                            }
                            for asset in &visible {
                                let selected = draft.selected == Some(asset.tag);
                                let label = format!("{} · {}", asset.name, asset.fourcc);
                                if ui
                                    .selectable_label(selected, label)
                                    .on_hover_text(format!("{}\nTag {}", asset.name, asset.tag))
                                    .clicked()
                                {
                                    draft.selected = Some(asset.tag);
                                }
                            }
                        });
                });
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width(170.0);
                    if let Some(asset) = preview_selected
                        .and_then(|tag| assets.iter().find(|asset| asset.tag == tag))
                    {
                        ui.label(RichText::new(&asset.name).strong());
                        ui.label(
                            RichText::new(&asset.fourcc)
                                .monospace()
                                .small()
                                .color(palette.muted),
                        );
                    } else {
                        ui.label(RichText::new("Preview").strong());
                    }
                    ui.label(
                        RichText::new("Auto-rotating view")
                            .small()
                            .color(palette.muted),
                    );
                    let (response, painter) =
                        ui.allocate_painter(egui::vec2(160.0, 180.0), egui::Sense::hover());
                    painter.rect_filled(response.rect, 4.0, palette.recessed);
                    if let Some(tag) = preview_selected {
                        let key = if draft.knockable {
                            MeshKey::Knockable(tag)
                        } else {
                            MeshKey::Scn(tag)
                        };
                        let spin = (ui.input(|input| input.time) as f32 * 0.65) % TAU;
                        let rotation = Mat3::from_rotation_y(spin);
                        if let Some(preview) = &preview
                            && let Some((view_projection, model)) =
                                preview.frame(key, response.rect, rotation)
                        {
                            ui.ctx().request_repaint();
                            preview.paint(
                                &painter,
                                response.rect,
                                view_projection,
                                vec![DrawInstance::unselected(key, model)],
                                palette.accent,
                            );
                        } else {
                            painter.text(
                                response.rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "No drawable preview",
                                egui::FontId::proportional(13.0),
                                palette.muted,
                            );
                        }
                    } else {
                        painter.text(
                            response.rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Select an asset",
                            egui::FontId::proportional(13.0),
                            palette.muted,
                        );
                    }
                    painter.rect_stroke(
                        response.rect,
                        4.0,
                        (1.0, palette.border),
                        egui::StrokeKind::Inside,
                    );
                });
            });
            ui.add_space(5.0);
            ui.label(RichText::new("Position").strong());
            ui.label(RichText::new("Game-space XYZ").small().color(palette.muted));
            coordinate_fields(ui, "create-object-position", &mut draft.position);
            ui.add_space(5.0);
            ui.label(RichText::new("Rotation").strong());
            ui.label(
                RichText::new("World axes · degrees from import")
                    .small()
                    .color(palette.muted),
            );
            coordinate_fields(ui, "create-object-rotation", &mut draft.rotation);
            if let Some(error) = &draft.error {
                ui.label(RichText::new(error).color(palette.danger));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                create = ui
                    .add_enabled(can_create, egui::Button::new("Create"))
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if create {
            let outcome = (|| {
                let tag = draft.selected.context("Choose an asset")?;
                let position = parse_fields(&draft.position)?;
                let rotation = parse_fields(&draft.rotation)?;
                let shared = self.document.clone();
                let mut guard = shared.lock().expect("editor state");
                let document = guard.as_mut().context("Open a track first")?;
                let result = if draft.knockable {
                    document.place_knockable(tag, position, rotation)?
                } else {
                    document.create_object(tag, position, rotation)?
                };
                let id = result.object.map(|object| object.id);
                self.select_object(document, id);
                Ok::<_, anyhow::Error>(())
            })();
            match outcome {
                Ok(()) => {
                    self.object_filter.clear();
                    self.reveal_selection = true;
                    self.report(Ok("Object created".to_owned()));
                }
                Err(error) => {
                    draft.error = Some(format!("{error:#}"));
                    self.create_object_draft = Some(draft);
                }
            }
        } else if !cancel {
            self.create_object_draft = Some(draft);
        }
    }

    fn viewport(
        &mut self,
        ui: &mut egui::Ui,
        overlay: Option<egui::Rect>,
        gl: Option<&glow::Context>,
        palette: Palette,
    ) {
        let (response, painter) =
            ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
        let rect = response.rect;
        painter.rect_filled(rect, 4.0, palette.recessed);
        let Some(preview) = self.preview.clone() else {
            self.fail_pending_viewport("The viewport renderer is unavailable");
            let hint = if self.installation.is_some() {
                "Choose a track from the Track menu"
            } else {
                "Open a game installation from the Track menu"
            };
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                hint,
                egui::FontId::proportional(16.0),
                palette.muted,
            );
            return;
        };
        let latest_pointer = ui.input(|input| input.pointer.latest_pos());
        let covered = self.texture_previews.open.is_some()
            || latest_pointer
                .is_some_and(|pointer| overlay.is_some_and(|overlay| overlay.contains(pointer)));
        let primary_down = ui.input(|input| input.pointer.primary_down());
        if !covered && self.object_drag.is_none() && self.delete_request.is_none() && !primary_down
        {
            self.view.navigate(&response);
        }
        let matrix = self.view.matrix(rect);
        let pointer = latest_pointer.filter(|_| !covered);
        let primary_pressed =
            ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary));
        let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));

        let shared = self.document.clone();
        let mut guard = shared.lock().expect("editor state");
        let Some(document) = guard.as_mut() else {
            self.fail_pending_viewport("No track is open");
            return;
        };
        if gl.is_some() && self.rendered_circuit_generation != document.circuit_render_state().0 {
            ui.ctx().request_repaint();
            return;
        }
        if let Some(gl) = gl
            && let Err(error) = preview.sync_textures(gl, document.replacements())
        {
            self.report(Err(error));
        }

        if let Some(drag) = &self.object_drag
            && (drag.revision != document.revision()
                || document.selected_object().map(|object| object.id) != Some(drag.id)
                || drag.viewport != rect
                || covered)
        {
            self.object_drag = None;
        }

        // Finish or cancel a drag before painting so the viewport shows the current preview.
        let mut consumed = false;
        if let Some(mut drag) = self.object_drag.take() {
            consumed = true;
            let mut keep = true;
            if escape {
                keep = false;
            } else if let Some(pointer) = pointer {
                if !drag.active && pointer.distance(drag.start_pointer) >= DRAG_THRESHOLD_PIXELS {
                    drag.active = true;
                }
                if drag.active {
                    match drag.mode {
                        GizmoMode::Move => {
                            update_move_preview(&mut drag, &self.view, matrix, rect, pointer)
                        }
                        GizmoMode::Rotate => {
                            update_rotate_preview(&mut drag, &self.view, matrix, rect, pointer)
                        }
                    }
                }
                if !primary_down {
                    if drag.active && rect.contains(pointer) && drag.preview != drag.start_transform
                    {
                        let id = drag.id;
                        let edit = match drag.mode {
                            GizmoMode::Move => ObjectEdit::Move(drag.preview.position),
                            GizmoMode::Rotate => ObjectEdit::Rotate(drag.preview.rotation_degrees),
                        };
                        let result = document.edit_object(id, edit).map(|result| {
                            if !result.changed {
                                "Object is unchanged"
                            } else if drag.mode == GizmoMode::Move {
                                "Object moved"
                            } else {
                                "Object rotated"
                            }
                            .to_owned()
                        });
                        if result.is_ok() {
                            self.object_draft = None;
                        }
                        self.report(result);
                        ui.ctx().request_repaint();
                    }
                    keep = false;
                }
            } else if !primary_down {
                keep = false;
            }
            if keep {
                self.object_drag = Some(drag);
            }
        }

        if let Some(id) = document.selected_object_id
            && document.object(id).is_none()
        {
            self.select_object(document, None);
        }
        let selection = document.selected_object().map(|object| {
            let transform = self
                .object_drag
                .as_ref()
                .filter(|drag| drag.active && drag.id == object.id)
                .map_or(object.transform, |drag| drag.preview);
            (object.id, transform)
        });
        let gizmo = selection.as_ref().and_then(|(_, transform)| {
            gizmo_screen(
                &self.view,
                matrix,
                rect,
                transform.position,
                self.gizmo_mode,
            )
        });
        let hovered = match (&gizmo, pointer) {
            (Some(gizmo), Some(pointer)) if response.hovered() && self.object_drag.is_none() => {
                hit_gizmo(gizmo, pointer, self.gizmo_mode)
            }
            _ => None,
        };

        let active_drag = self.object_drag.as_ref().filter(|drag| drag.active);
        preview.paint(
            &painter,
            rect,
            matrix,
            scene_instances(document, active_drag),
            palette.accent,
        );

        if self.scene_tab == SceneTab::Edges {
            if let Some(edges) = &document.edges {
                let pointer = response
                    .interact_pointer_pos()
                    .filter(|_| !covered && response.clicked_by(egui::PointerButton::Primary));
                if let Some(id) = paint_edges(
                    &painter,
                    rect,
                    matrix,
                    edges,
                    document.selected_edge,
                    pointer,
                    palette,
                ) {
                    self.select_edge(document, id);
                    self.reveal_selection = true;
                    self.edge_diagnostics_only = false;
                    self.edge_filter.clear();
                    ui.ctx().request_repaint();
                }
            }
            paint_viewport_help(
                &painter,
                rect,
                "WASD move   Right drag look",
                200.0,
                palette,
            );
            self.paint_viewport_capture(&painter, rect, overlay, gl);
            return;
        }

        if self.scene_tab == SceneTab::Cameras {
            let pointer = response
                .interact_pointer_pos()
                .filter(|_| !covered && response.clicked_by(egui::PointerButton::Primary));
            let mut nearest = None;
            let mut distance = 14.0;
            for camera in &document.cameras {
                let Some(point) = viewport::project(camera.position, matrix, rect) else {
                    continue;
                };
                let selected = Some(camera.id) == document.selected;
                painter.circle_filled(
                    point,
                    if selected { 8.0 } else { 5.0 },
                    if selected {
                        palette.accent
                    } else {
                        palette.accent.gamma_multiply(0.75)
                    },
                );
                painter.circle_stroke(
                    point,
                    if selected { 8.0 } else { 5.0 },
                    (1.5, palette.recessed),
                );
                if selected {
                    let label = egui::Rect::from_min_size(
                        point + egui::vec2(12.0, -12.0),
                        egui::vec2(75.0, 24.0),
                    );
                    painter.rect_filled(label, 4.0, palette.panel);
                    painter.rect_stroke(
                        label,
                        4.0,
                        (1.0, palette.border),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        label.center(),
                        egui::Align2::CENTER_CENTER,
                        &camera.name,
                        egui::FontId::monospace(12.0),
                        palette.accent,
                    );
                }
                if let Some(pointer) = pointer {
                    let candidate = point.distance(pointer);
                    if candidate < distance {
                        distance = candidate;
                        nearest = Some(camera.id);
                    }
                }
            }
            if let Some(id) = nearest {
                self.select_camera(document, id);
                self.reveal_selection = true;
                ui.ctx().request_repaint();
            }
            paint_viewport_help(
                &painter,
                rect,
                "WASD move   Right drag look",
                200.0,
                palette,
            );
            self.paint_viewport_capture(&painter, rect, overlay, gl);
            return;
        }

        let mut pivot_nearest = None;
        let mut pivot_distance = 14.0;
        for object in document.objects() {
            let position = selection
                .as_ref()
                .filter(|(id, _)| *id == object.id)
                .map_or(object.transform.position, |(_, transform)| {
                    transform.position
                });
            let Some(point) = viewport::project(position, matrix, rect) else {
                continue;
            };
            if selection.as_ref().is_some_and(|(id, _)| *id == object.id) {
                painter.circle_stroke(point, 8.0, (2.0, palette.accent));
            }
            if let Some(pointer) = pointer.filter(|_| response.hovered()) {
                let candidate = point.distance(pointer);
                if candidate < pivot_distance {
                    pivot_distance = candidate;
                    pivot_nearest = Some((object.id, point));
                }
            }
        }
        if let Some((id, point)) = pivot_nearest
            && hovered.is_none()
            && self.object_drag.is_none()
            && let Some(name) = document.object(id).map(|object| object.name.as_str())
        {
            painter.circle_filled(point, 4.0, palette.accent);
            painter.text(
                point + egui::vec2(10.0, 0.0),
                egui::Align2::LEFT_CENTER,
                name,
                egui::FontId::proportional(13.0),
                palette.text,
            );
        }
        if let Some(gizmo) = &gizmo {
            paint_gizmo(
                &painter,
                gizmo,
                self.gizmo_mode,
                hovered,
                active_drag.map(|drag| (drag.mode, drag.axis)),
                palette,
            );
        }
        if self.object_drag.as_ref().is_some_and(|drag| drag.active) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if hovered.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }

        if self.object_drag.is_none()
            && self.delete_request.is_none()
            && !consumed
            && !covered
            && primary_pressed
            && response.hovered()
            && let (Some(gizmo), Some(pointer), Some((id, transform))) =
                (&gizmo, pointer, &selection)
        {
            let handle = hit_gizmo(gizmo, pointer, self.gizmo_mode);
            match handle {
                Some(GizmoHandle::Delete) => {
                    self.delete_request = Some(*id);
                    consumed = true;
                }
                Some(GizmoHandle::Move(axis)) => {
                    let angle = (pointer - gizmo.pivot).angle();
                    self.object_drag = Some(ObjectDrag {
                        id: *id,
                        revision: document.revision(),
                        mode: GizmoMode::Move,
                        axis,
                        start_pointer: pointer,
                        viewport: rect,
                        start_transform: *transform,
                        preview: *transform,
                        active: false,
                        last_angle: angle,
                        angle_delta: 0.0,
                    });
                    consumed = true;
                }
                Some(GizmoHandle::Rotate(axis)) => {
                    let angle = (pointer - gizmo.pivot).angle();
                    self.object_drag = Some(ObjectDrag {
                        id: *id,
                        revision: document.revision(),
                        mode: GizmoMode::Rotate,
                        axis,
                        start_pointer: pointer,
                        viewport: rect,
                        start_transform: *transform,
                        preview: *transform,
                        active: false,
                        last_angle: angle,
                        angle_delta: 0.0,
                    });
                    consumed = true;
                }
                None => {}
            }
        }

        if !consumed
            && !covered
            && self.delete_request.is_none()
            && response.clicked_by(egui::PointerButton::Primary)
        {
            let picked = response.interact_pointer_pos().and_then(|pointer| {
                let (origin, direction) = self.view.ray(rect, pointer)?;
                preview.pick(
                    document
                        .objects()
                        .map(|object| (object.id, object.source, object.model())),
                    origin,
                    direction,
                )
            });
            let target = picked.or_else(|| pivot_nearest.map(|(id, _)| id));
            self.select_object(document, target);
            if target.is_some() {
                self.reveal_selection = true;
            }
            ui.ctx().request_repaint();
        }
        if overlay.is_some() {
            paint_viewport_help(
                &painter,
                rect,
                "WASD move   Right drag look",
                200.0,
                palette,
            );
        } else {
            paint_viewport_help(
                &painter,
                rect,
                "Left click select   Drag handle edit   Esc cancel   WASD move   Right drag look",
                440.0,
                palette,
            );
        }
        self.paint_viewport_capture(&painter, rect, overlay, gl);
    }

    fn footer(&mut self, ui: &mut egui::Ui, palette: Palette) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mcp_state = if self.mcp.is_some() {
                "MCP: On"
            } else {
                "MCP: Off"
            };
            ui.menu_button(mcp_state, |ui| {
                ui.set_min_width(200.0);
                self.mcp_controls(ui, palette);
            });
            if let Some(preview) = &self.preview
                && !preview.missing_textures.is_empty()
            {
                let count = preview.missing_textures.len();
                ui.menu_button(
                    RichText::new(format!("Texture warnings ({count})")).color(palette.warning),
                    |ui| {
                        ui.set_width(320.0);
                        ui.label(RichText::new("Unresolved textures").strong());
                        ui.label("Affected surfaces use fallback shading.");
                        egui::ScrollArea::vertical()
                            .max_height(210.0)
                            .show(ui, |ui| {
                                for name in &preview.missing_textures {
                                    ui.monospace(name);
                                }
                            });
                    },
                );
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if !self.status.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(&self.status).color(if self.error {
                            palette.danger
                        } else {
                            palette.muted
                        }))
                        .truncate(),
                    )
                    .on_hover_text(&self.status);
                }
            });
        });
    }
}

/// Which palette role fills a workspace frame.
#[derive(Clone, Copy)]
enum Chrome {
    Panel,
    Surface,
    Recessed,
}

impl Chrome {
    fn fill(self, palette: Palette) -> Color32 {
        match self {
            Self::Panel => palette.panel,
            Self::Surface => palette.surface,
            Self::Recessed => palette.recessed,
        }
    }
}

fn workspace_frame(palette: Palette, chrome: Chrome) -> egui::Frame {
    egui::Frame::new()
        .fill(chrome.fill(palette))
        .inner_margin(12)
}

fn paint_texture_preview(
    painter: &egui::Painter,
    bounds: egui::Rect,
    preview: &TexturePreview<'_>,
    image: egui::TextureId,
    tile: f32,
    palette: Palette,
) {
    let dimensions = egui::vec2(preview.state.width as f32, preview.state.height as f32);
    let scale = (bounds.width() / dimensions.x).min(bounds.height() / dimensions.y);
    let rect = egui::Rect::from_center_size(bounds.center(), dimensions * scale);
    painter.rect_filled(bounds, 0.0, palette.recessed);
    painter.rect_filled(rect, 0.0, palette.surface);
    let columns = (rect.width() / tile).ceil() as usize;
    let rows = (rect.height() / tile).ceil() as usize;
    for row in 0..rows {
        for column in (row % 2..columns).step_by(2) {
            let origin = rect.min + egui::vec2(column as f32 * tile, row as f32 * tile);
            let square = egui::Rect::from_min_size(origin, egui::Vec2::splat(tile));
            painter.rect_filled(square.intersect(rect), 0.0, palette.border);
        }
    }
    painter.image(
        image,
        rect,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        IMAGE_TINT,
    );
}

fn object_source(source: MeshKey) -> &'static str {
    match source {
        MeshKey::Scn(_) => "SCN",
        MeshKey::Crp(_) => "CRP",
        MeshKey::Knockable(_) => "Native knockable",
        MeshKey::Retired => "",
    }
}

fn scene_row(
    ui: &mut egui::Ui,
    id: usize,
    name: &str,
    metadata: &str,
    selected: bool,
    palette: Palette,
) -> egui::Response {
    let width = ui.available_width();
    ui.push_id(id, |ui| {
        let name_atom = name
            .atom_grow(true)
            .atom_shrink(true)
            .atom_align(egui::Align2::LEFT_CENTER);
        let metadata = RichText::new(metadata)
            .monospace()
            .small()
            .color(palette.muted);
        ui.add(
            egui::Button::selectable(selected, (name_atom, metadata))
                .truncate()
                .min_size(egui::vec2(width, SCENE_ROW_HEIGHT)),
        )
        .on_hover_text(name)
    })
    .inner
}

fn reveal_scene_row(scroll: egui::ScrollArea, ui: &egui::Ui, index: usize) -> egui::ScrollArea {
    let row_height = SCENE_ROW_HEIGHT + ui.spacing().item_spacing.y;
    scroll.vertical_scroll_offset(
        ((index as f32 + 0.5) * row_height - ui.available_height() / 2.0).max(0.0),
    )
}

fn coordinate_fields(ui: &mut egui::Ui, id: &str, fields: &mut [String; 3]) -> [egui::Id; 3] {
    let field_id = ui.make_persistent_id(id);
    let mut ids = [egui::Id::NULL; 3];
    egui::Grid::new(id).show(ui, |ui| {
        for (index, (axis, field)) in ["X", "Y", "Z"].into_iter().zip(fields).enumerate() {
            ui.monospace(axis);
            ids[index] = ui
                .add_sized(
                    [158.0, 25.0],
                    egui::TextEdit::singleline(field)
                        .id(field_id.with(axis))
                        .font(egui::TextStyle::Monospace),
                )
                .id;
            ui.end_row();
        }
    });
    ids
}

fn scene_instances(document: &Document, active_drag: Option<&ObjectDrag>) -> Vec<DrawInstance> {
    let selected_id = document.selected_object().map(|object| object.id);
    let active_group = active_drag
        .and_then(|drag| document.object(drag.id))
        .and_then(|object| object.model_group);
    document
        .objects()
        .map(|object| {
            let model = active_drag
                .filter(|drag| {
                    drag.id == object.id
                        || active_group.is_some() && active_group == object.model_group
                })
                .map_or_else(|| object.model(), |drag| object.model_with(drag.preview));
            DrawInstance {
                mesh: object.source,
                model,
                selected: selected_id == Some(object.id),
            }
        })
        .collect()
}

fn update_move_preview(
    drag: &mut ObjectDrag,
    view: &View,
    matrix: Mat4,
    rect: egui::Rect,
    pointer: egui::Pos2,
) {
    let Some(start) = viewport::project_unclipped(drag.start_transform.position, matrix, rect)
    else {
        return;
    };
    let units_per_pixel = view.units_per_pixel(drag.start_transform.position, rect);
    let axis_world_length = GIZMO_AXIS_PIXELS * units_per_pixel;
    let axis_end =
        Vec3::from(drag.start_transform.position) + drag.axis.vector() * axis_world_length;
    let Some(end) = viewport::project_unclipped(axis_end.to_array(), matrix, rect) else {
        return;
    };
    let screen_axis = end - start;
    let screen_length = screen_axis.length();
    if !screen_length.is_finite() || screen_length < 0.5 {
        return;
    }
    let pixels = (pointer - drag.start_pointer).dot(screen_axis / screen_length);
    let world_per_pixel = (axis_world_length / screen_length).min(units_per_pixel * 12.0);
    let delta = pixels * world_per_pixel;
    if !delta.is_finite() {
        return;
    }
    let mut position = drag.start_transform.position;
    position[drag.axis.index()] += delta;
    if position.iter().all(|component| component.is_finite()) {
        drag.preview = Transform {
            position,
            ..drag.start_transform
        };
    }
}

fn update_rotate_preview(
    drag: &mut ObjectDrag,
    view: &View,
    matrix: Mat4,
    rect: egui::Rect,
    pointer: egui::Pos2,
) {
    let Some(center) = viewport::project_unclipped(drag.start_transform.position, matrix, rect)
    else {
        return;
    };
    let angle = (pointer - center).angle();
    let mut delta = angle - drag.last_angle;
    while delta > PI {
        delta -= TAU;
    }
    while delta < -PI {
        delta += TAU;
    }
    drag.last_angle = angle;
    let pivot = Vec3::from(drag.start_transform.position);
    let toward_eye = drag
        .axis
        .vector()
        .dot((view.eye() - pivot).normalize_or_zero())
        > 0.0;
    drag.angle_delta += world_rotation_delta(delta, toward_eye);
    let mut rotation = drag.start_transform.rotation_degrees;
    rotation[drag.axis.index()] += drag.angle_delta.to_degrees();
    if rotation.iter().all(|component| component.is_finite()) {
        drag.preview = Transform {
            rotation_degrees: rotation,
            ..drag.start_transform
        };
    }
}

fn world_rotation_delta(screen_delta: f32, axis_toward_eye: bool) -> f32 {
    if axis_toward_eye {
        -screen_delta
    } else {
        screen_delta
    }
}

fn gizmo_screen(
    view: &View,
    matrix: Mat4,
    rect: egui::Rect,
    position: [f32; 3],
    mode: GizmoMode,
) -> Option<GizmoScreen> {
    let pivot = viewport::project(position, matrix, rect)?;
    let center = Vec3::from(position);
    let units_per_pixel = view.units_per_pixel(position, rect);
    let axis_length = GIZMO_AXIS_PIXELS * units_per_pixel;
    let ring_radius = GIZMO_RING_PIXELS * units_per_pixel;
    let axes = GizmoAxis::ALL.map(|axis| {
        let end = if mode == GizmoMode::Move {
            viewport::project_unclipped(
                (center + axis.vector() * axis_length).to_array(),
                matrix,
                rect,
            )
        } else {
            None
        };
        (axis, end)
    });
    let rings = GizmoAxis::ALL.map(|axis| {
        let points = if mode == GizmoMode::Rotate {
            ring_screen_points(center, axis.vector(), ring_radius, matrix, rect)
        } else {
            Vec::new()
        };
        (axis, points)
    });
    Some(GizmoScreen {
        pivot,
        axes,
        rings,
        delete: pivot + egui::vec2(0.0, -DELETE_OFFSET_PIXELS),
    })
}

fn ring_screen_points(
    center: Vec3,
    axis: Vec3,
    radius: f32,
    matrix: Mat4,
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    const SEGMENTS: usize = 72;
    let helper = if axis.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let u = axis.cross(helper).normalize();
    let v = axis.cross(u).normalize();
    (0..=SEGMENTS)
        .map(|step| {
            let angle = step as f32 / SEGMENTS as f32 * TAU;
            let point = center + (u * angle.cos() + v * angle.sin()) * radius;
            viewport::project_unclipped(point.to_array(), matrix, rect)
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn hit_gizmo(gizmo: &GizmoScreen, pointer: egui::Pos2, mode: GizmoMode) -> Option<GizmoHandle> {
    if pointer.distance(gizmo.delete) <= DELETE_HIT_PIXELS {
        return Some(GizmoHandle::Delete);
    }
    let mut best: Option<(f32, GizmoHandle)> = None;
    match mode {
        GizmoMode::Move => {
            for (axis, end) in &gizmo.axes {
                let Some(end) = end else {
                    continue;
                };
                let start = gizmo.pivot.lerp(*end, 0.16);
                let distance = distance_to_segment(pointer, start, *end);
                if distance <= GIZMO_HIT_PIXELS && best.is_none_or(|(best, _)| distance < best) {
                    best = Some((distance, GizmoHandle::Move(*axis)));
                }
            }
        }
        GizmoMode::Rotate => {
            for (axis, points) in &gizmo.rings {
                for segment in points.windows(2) {
                    let distance = distance_to_segment(pointer, segment[0], segment[1]);
                    if distance <= GIZMO_HIT_PIXELS && best.is_none_or(|(best, _)| distance < best)
                    {
                        best = Some((distance, GizmoHandle::Rotate(*axis)));
                    }
                }
            }
        }
    }
    best.map(|(_, handle)| handle)
}

fn distance_to_segment(point: egui::Pos2, start: egui::Pos2, end: egui::Pos2) -> f32 {
    let segment = end - start;
    let length = segment.length_sq();
    if length <= f32::EPSILON {
        return point.distance(start);
    }
    let t = ((point - start).dot(segment) / length).clamp(0.0, 1.0);
    point.distance(start + segment * t)
}

fn paint_gizmo(
    painter: &egui::Painter,
    gizmo: &GizmoScreen,
    mode: GizmoMode,
    hovered: Option<GizmoHandle>,
    active: Option<(GizmoMode, GizmoAxis)>,
    palette: Palette,
) {
    match mode {
        GizmoMode::Move => {
            for (axis, end) in &gizmo.axes {
                let Some(end) = end else {
                    continue;
                };
                let highlighted = active == Some((GizmoMode::Move, *axis))
                    || hovered == Some(GizmoHandle::Move(*axis));
                let color = if highlighted {
                    lighten(axis.color())
                } else {
                    axis.color()
                };
                let width = if highlighted { 3.5_f32 } else { 2.0_f32 };
                painter.line_segment([gizmo.pivot, *end], egui::Stroke::new(width, color));
                let direction = (*end - gizmo.pivot).normalized();
                let normal = egui::vec2(-direction.y, direction.x);
                let base = *end - direction * 12.0;
                painter.add(egui::Shape::convex_polygon(
                    vec![*end, base + normal * 5.5, base - normal * 5.5],
                    color,
                    egui::Stroke::NONE,
                ));
                painter.text(
                    *end + direction * 14.0,
                    egui::Align2::CENTER_CENTER,
                    axis.label(),
                    egui::FontId::monospace(11.0),
                    color,
                );
            }
        }
        GizmoMode::Rotate => {
            for (axis, points) in &gizmo.rings {
                if points.len() < 2 {
                    continue;
                }
                let highlighted = active == Some((GizmoMode::Rotate, *axis))
                    || hovered == Some(GizmoHandle::Rotate(*axis));
                let color = if highlighted {
                    lighten(axis.color())
                } else {
                    axis.color()
                };
                let width = if highlighted { 3.5_f32 } else { 2.0_f32 };
                painter.add(egui::Shape::line(
                    points.clone(),
                    egui::Stroke::new(width, color),
                ));
            }
        }
    }
    painter.circle_filled(gizmo.pivot, 3.5, palette.text);
    painter.circle_stroke(gizmo.pivot, 4.5, egui::Stroke::new(1.0_f32, palette.panel));
    let hovered_delete = hovered == Some(GizmoHandle::Delete);
    let color = if hovered_delete {
        lighten(palette.danger)
    } else {
        palette.danger
    };
    // The chip keeps a raised surface so the danger glyph stays readable on it in both themes.
    painter.circle_filled(gizmo.delete, 10.0, palette.surface);
    painter.circle_stroke(
        gizmo.delete,
        10.0,
        egui::Stroke::new(if hovered_delete { 2.0_f32 } else { 1.5_f32 }, color),
    );
    painter.text(
        gizmo.delete,
        egui::Align2::CENTER_CENTER,
        "×",
        egui::FontId::proportional(15.0),
        color,
    );
    if hovered_delete {
        painter.text(
            gizmo.delete + egui::vec2(14.0, 0.0),
            egui::Align2::LEFT_CENTER,
            "Delete",
            egui::FontId::proportional(12.0),
            color,
        );
    }
}

fn lighten(color: Color32) -> Color32 {
    Color32::from_rgb(
        color.r().saturating_add(50),
        color.g().saturating_add(50),
        color.b().saturating_add(50),
    )
}

fn edge_diagnostic(edge: &EffectiveEdge) -> Option<&'static str> {
    match (edge.collapsed, edge.filtered) {
        (true, true) => Some("Collapsed and filtered by the loader"),
        (true, false) => Some("Collapsed by the loader"),
        (false, true) => Some("Filtered by the loader"),
        (false, false) => None,
    }
}

fn edge_focus(edge: &EffectiveEdge) -> Option<Position> {
    let [a, b] = edge.endpoints.map(Vec3::from);
    let center = a * 0.5 + b * 0.5;
    center.is_finite().then(|| center.to_array())
}

fn paint_edges(
    painter: &egui::Painter,
    rect: egui::Rect,
    matrix: Mat4,
    edges: &CollisionEdges,
    selected: Option<usize>,
    pointer: Option<egui::Pos2>,
    palette: Palette,
) -> Option<usize> {
    let mut best = None;
    let mut highlight = None;
    for (id, edge) in edges.iter() {
        let effective = EffectiveEdge::new(edge);
        if effective.filtered {
            continue;
        }
        let Some((line, depth)) = viewport::project_segment(effective.endpoints, matrix, rect)
        else {
            continue;
        };
        if selected == Some(id) {
            highlight = Some((line, effective.endpoints));
        } else {
            let color = if effective.collapsed {
                palette.warning
            } else {
                palette.accent.gamma_multiply(0.65)
            };
            painter.line_segment(line, (1.25, color));
        }
        if let Some(pointer) = pointer {
            let direction = line[1] - line[0];
            let length = direction.length_sq();
            let t = if length > 0.0 {
                ((pointer - line[0]).dot(direction) / length).clamp(0.0, 1.0)
            } else if depth[0] <= depth[1] {
                0.0
            } else {
                1.0
            };
            let distance = pointer.distance_sq(line[0] + t * direction);
            let key = (distance, egui::lerp(depth[0]..=depth[1], t), id);
            if distance <= 8.0 * 8.0 && best.is_none_or(|previous| key < previous) {
                best = Some(key);
            }
        }
    }
    if let Some((line, endpoints)) = highlight {
        painter.line_segment(line, (3.0, palette.accent));
        for (index, (point, color)) in endpoints
            .into_iter()
            .zip([palette.accent, palette.warning])
            .enumerate()
        {
            if let Some(position) = viewport::project(point, matrix, rect) {
                painter.circle_filled(position, 4.5, color);
                painter.text(
                    position + egui::vec2(5.0, -5.0),
                    egui::Align2::LEFT_BOTTOM,
                    (index + 1).to_string(),
                    egui::FontId::monospace(13.0),
                    color,
                );
            }
        }
    }
    best.map(|(_, _, id)| id)
}

fn paint_viewport_help(
    painter: &egui::Painter,
    rect: egui::Rect,
    text: &str,
    width: f32,
    palette: Palette,
) {
    let help = egui::Rect::from_min_size(
        rect.left_bottom() + egui::vec2(12.0, -39.0),
        egui::vec2(width, 26.0),
    );
    painter.rect_filled(help, 4.0, palette.panel);
    painter.text(
        help.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(12.0),
        palette.muted,
    );
}

fn ensure_open_not_cancelled(cancelled: Option<&dyn Fn() -> bool>) -> Result<()> {
    if let Some(cancelled) = cancelled {
        anyhow::ensure!(
            !cancelled(),
            UiFailure::new("cancelled", "The request was cancelled")
        );
    }
    Ok(())
}

fn destroy_preview(preview: &Preview, gl: Option<&glow::Context>) {
    match gl {
        Some(gl) => preview.destroy(gl),
        #[cfg(test)]
        None => preview.mark_destroyed(),
        #[cfg(not(test))]
        None => unreachable!("preview replacement requires OpenGL"),
    }
}

fn insert_catalogue_token(result: &mut serde_json::Value, catalogue_token: &str) {
    if let Some(result) = result.as_object_mut() {
        result.insert("catalogue_token".to_owned(), json!(catalogue_token));
    }
}

fn open_conflict(active: &Option<Document>) -> anyhow::Error {
    let context = Document::context(active.as_ref());
    UiFailure::new(
        "conflict",
        "The active document changed. Read list_tracks and the editor context again.",
    )
    .detail("active_document_id", json!(context.document_id))
    .detail("active_revision", json!(context.revision))
    .into()
}

fn check_mcp_open(active: &Option<Document>, target: &OpenTrackTarget) -> Result<()> {
    if active.as_ref().is_some_and(Document::has_unsaved_changes) {
        let context = Document::context(active.as_ref());
        return Err(UiFailure::new(
            "dirty_document",
            "Resolve unsaved changes before opening another track.",
        )
        .detail("active_document_id", json!(context.document_id))
        .detail("active_revision", json!(context.revision))
        .into());
    }
    match target {
        OpenTrackTarget::Empty => {
            if active.is_some() {
                return Err(open_conflict(active));
            }
        }
        OpenTrackTarget::Current {
            document_id,
            expected_revision,
        } => {
            let Some(document) = active.as_ref() else {
                return Err(open_conflict(active));
            };
            document
                .check_revision(document_id, *expected_revision)
                .map_err(|_| open_conflict(active))?;
        }
    }
    Ok(())
}

fn selection_load_error(error: anyhow::Error, catalogue_token: &str) -> anyhow::Error {
    let Some(pending) = error.downcast_ref::<crate::file_transaction::RecoveryPending>() else {
        return error;
    };
    UiFailure::new("recovery_pending", format!("{error:#}"))
        .detail("journal", json!(pending.journal))
        .detail("catalogue_token", catalogue_token.to_owned())
        .into()
}

impl eframe::App for Editor {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(request) = self.mcp.as_ref().and_then(Endpoint::take_ui_request) {
            let result = self.handle_ui_request(&request, frame.gl().map(Arc::as_ref));
            request.respond(result);
        }
        if let Some(request) = self.mcp.as_ref().and_then(Endpoint::take_history_request) {
            let result = request.execute(&self.document);
            if result.as_ref().is_ok_and(|result| result.changed) {
                self.clear_history_drafts();
            }
            request.respond(result);
        }
        if let Some(request) = self.mcp.as_ref().and_then(Endpoint::take_viewport_request)
            && !request.is_cancelled()
        {
            self.queue_viewport(request);
            ctx.request_repaint();
        }
        if let Some(request) = self
            .mcp
            .as_ref()
            .and_then(Endpoint::take_asset_preview_request)
            && !request.is_cancelled()
        {
            self.queue_asset_preview(request);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.refresh_track_meshes(frame.gl().map(Arc::as_ref));
        self.render_asset_preview(frame.gl().map(Arc::as_ref));
        let palette = Palette::of(ui.ctx().theme());
        let compact = ui.available_width() < COMPACT_WIDTH;
        if !compact {
            self.compact_inspector_open = false;
        }
        egui::Panel::top("toolbar")
            .frame(
                workspace_frame(palette, Chrome::Panel)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show_inside(ui, |ui| self.toolbar(ui, frame, palette));
        self.track_open_dialog(ui.ctx(), frame.gl().map(Arc::as_ref));
        self.enhanced_export_dialog(ui.ctx(), palette);
        self.missing_enhanced_dialog(ui.ctx());
        egui::Panel::bottom("status")
            .frame(
                workspace_frame(palette, Chrome::Panel)
                    .inner_margin(egui::Margin::symmetric(12, 5)),
            )
            .show_inside(ui, |ui| self.footer(ui, palette));
        egui::Panel::left("scene")
            .exact_size(if compact {
                COMPACT_SCENE_PANEL_WIDTH
            } else {
                SCENE_PANEL_WIDTH
            })
            .resizable(false)
            .frame(workspace_frame(palette, Chrome::Panel))
            .show_inside(ui, |ui| self.scene_panel(ui, palette));
        if !compact {
            egui::Panel::right("inspector")
                .exact_size(260.0)
                .resizable(false)
                .frame(workspace_frame(palette, Chrome::Panel))
                .show_inside(ui, |ui| self.inspector(ui, false, palette));
        }
        egui::CentralPanel::default()
            .frame(workspace_frame(palette, Chrome::Recessed))
            .show_inside(ui, |ui| {
                self.viewport_toolbar(ui, compact);
                let overlay = if compact && self.compact_inspector_open {
                    Some(self.compact_inspector(ui, ui.available_rect_before_wrap(), palette))
                } else {
                    None
                };
                self.viewport(ui, overlay, frame.gl().map(Arc::as_ref), palette);
            });
        self.delete_dialog(ui.ctx(), palette);
        self.create_object_dialog(ui.ctx(), palette);
        self.import_object_dialog(ui.ctx(), frame.gl().map(Arc::as_ref), palette);
        self.import_texture(ui.ctx());
        self.texture_preview_dialog(ui.ctx(), palette);
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        self.pending_viewport = None;
        self.fail_pending_asset_preview("The editor is closing");
        if let (Some(preview), Some(gl)) = (&self.preview, gl) {
            preview.destroy(gl);
        }
        if let Some(gl) = gl {
            self.glb_import.destroy_previews(gl);
        }
    }
}

fn parse_fields(fields: &[String; 3]) -> Result<Position> {
    let mut position = [0.0; 3];
    for (index, field) in fields.iter().enumerate() {
        position[index] = field
            .trim()
            .parse()
            .with_context(|| format!("{} must be a number", ["X", "Y", "Z"][index]))?;
    }
    Ok(position)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_editor(document: Document) -> Editor {
        Editor {
            installation: None,
            pending_track_open: None,
            document: Arc::new(std::sync::Mutex::new(Some(document))),
            preview: None,
            render_track: None,
            rendered_import_generation: 0,
            rendered_circuit_generation: 0,
            glb_import: GlbImportDialog::default(),
            view: View::near([0.0; 3]),
            draft: None,
            scene_tab: SceneTab::Objects,
            edge_draft: None,
            next_draft_generation: 0,
            edge_diagnostics_only: false,
            edge_filter: String::new(),
            object_draft: None,
            create_object_draft: None,
            object_filter: String::new(),
            reveal_selection: false,
            compact_inspector_open: false,
            gizmo_mode: GizmoMode::Move,
            object_drag: None,
            delete_request: None,
            enhanced_export: None,
            texture_import: None,
            texture_previews: TexturePreviews::default(),
            mcp: None,
            pending_viewport: None,
            pending_asset_preview: None,
            mcp_port: String::new(),
            settings: Settings::default(),
            status: String::new(),
            error: false,
            missing_enhanced: false,
        }
    }

    fn stock_track(root: &Path, id: &str) {
        let dir = root.join("GameData/Track");
        std::fs::create_dir_all(&dir).unwrap();
        for suffix in [".CRP", ".fsh", ".ENV", ".map", "_Cameras.SCN"] {
            std::fs::write(dir.join(format!("{id}{suffix}")), []).unwrap();
        }
    }

    fn package_track(root: &Path, id: &str, name: &str) {
        let dir = root.join("CustomTracks").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let resource = |suffix| format!("{id}{suffix}");
        let manifest = json!({
            "schema": 1,
            "id": id,
            "name": name,
            "resources": {
                "geometry": resource(".crp"),
                "textures": resource(".fsh"),
                "edges": resource(".edg"),
                "environment": resource(".env"),
                "map": resource(".map"),
                "start_forward": resource("_fstart.scn"),
                "start_backward": resource("_bstart.scn"),
                "racing_line_forward": resource("0.lsp"),
                "racing_line_backward": resource("1.lsp"),
            },
        });
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        for suffix in [
            ".crp",
            ".fsh",
            ".edg",
            ".env",
            ".map",
            "_fstart.scn",
            "_bstart.scn",
            "0.lsp",
            "1.lsp",
        ] {
            std::fs::write(dir.join(resource(suffix)), []).unwrap();
        }
    }

    fn catalogue_fixture(root: &Path) -> Installation {
        stock_track(root, "Coastal");
        package_track(root, "harbor", "Harbor Loop");
        Installation::discover(root).unwrap()
    }

    fn catalogue_token(editor: &Editor) -> String {
        editor
            .installation
            .as_ref()
            .unwrap()
            .catalogue()
            .token
            .to_string()
    }

    fn current_target(editor: &Editor) -> OpenTrackTarget {
        let active = editor.document.lock().expect("editor state");
        let document = active.as_ref().unwrap();
        OpenTrackTarget::Current {
            document_id: Document::context(Some(document)).document_id.unwrap(),
            expected_revision: document.revision(),
        }
    }

    fn open_track_command(editor: &Editor, track_id: &str, catalog: String) -> OpenTrackCommand {
        OpenTrackCommand {
            track_id: track_id.to_owned(),
            catalogue_token: catalog,
            target: current_target(editor),
        }
    }

    fn run_ui(
        editor: &mut Editor,
        kind: UiCommandKind,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<serde_json::Value> {
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (command, mut receive) = crate::mcp::ui_command_for_test(kind, cancelled);
        endpoint.queue_ui_for_test(command);
        editor.mcp = Some(endpoint);
        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(editor, &context, &mut frame);
        receive.try_recv().unwrap()
    }

    fn ui_failure_code(error: anyhow::Error) -> &'static str {
        error
            .downcast_ref::<UiFailure>()
            .unwrap_or_else(|| panic!("expected a UI failure, got {error:#}"))
            .code
    }

    fn fill_history_drafts(editor: &mut Editor) {
        editor.draft = Some(Draft {
            revision: 0,
            position: [1.0, 2.0, 3.0],
            fields: ["1".into(), "2".into(), "3".into()],
        });
        editor.edge_draft = Some(EdgeDraft {
            original: [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]],
            revision: 0,
            id: 0,
            generation: 0,
            fields: [
                ["1".into(), "2".into(), "3".into()],
                ["4".into(), "5".into(), "6".into()],
            ],
            material: Some(0),
        });
        editor.object_draft = Some(ObjectDraft::new(0, Transform::new([1.0, 2.0, 3.0])));
        editor.object_drag = Some(ObjectDrag {
            id: 0,
            revision: 0,
            mode: GizmoMode::Move,
            axis: GizmoAxis::X,
            start_pointer: egui::Pos2::ZERO,
            viewport: egui::Rect::ZERO,
            start_transform: Transform::new([1.0, 2.0, 3.0]),
            preview: Transform::new([2.0, 2.0, 3.0]),
            active: true,
            last_angle: 0.0,
            angle_delta: 0.0,
        });
        editor.delete_request = Some(0);
    }

    fn assert_history_drafts_cleared(editor: &Editor) {
        assert!(editor.draft.is_none());
        assert!(editor.edge_draft.is_none());
        assert!(editor.object_draft.is_none());
        assert!(editor.object_drag.is_none());
        assert!(editor.delete_request.is_none());
    }

    fn track_document(root: &Path, id: &str) -> Document {
        use nfs_formats::scn::Scene;

        let mut files = crate::document::track_fixture();
        files.id = id.to_owned();
        Document::new(root.to_owned(), files, Vec::new(), &Scene::default()).unwrap()
    }

    fn prepared_track(document: Document, view: [f32; 3]) -> PreparedTrack {
        PreparedTrack {
            document,
            render_track: RenderTrack {
                geometry: TrackGeometry::default(),
                materials: Vec::new(),
                textures: Vec::new(),
                imported_tags: BTreeSet::new(),
            },
            view: View::near(view),
            status: "replacement".to_owned(),
        }
    }

    impl Editor {
        /// Completes the MCP open commit with a handle-only preview. The rest of
        /// the path is `commit_prepared_preview` in MCP mode (`locked = None`).
        fn finish_mcp_open_with_preview(
            &mut self,
            prepared: PreparedTrack,
            catalogue_token: &str,
            command: &OpenTrackCommand,
            request: &UiCommand,
            preview: Arc<Preview>,
        ) -> Result<serde_json::Value> {
            let mut result = self.commit_prepared_preview(
                prepared,
                preview,
                None,
                Some(&command.target),
                Some(&|| request.is_cancelled()),
                None,
            )?;
            insert_catalogue_token(&mut result, catalogue_token);
            Ok(result)
        }
    }

    fn history_context(editor: &Editor) -> (Option<u64>, bool, bool) {
        let active = editor.document.lock().expect("editor state");
        let context = Document::context(active.as_ref());
        (context.revision, context.can_undo, context.can_redo)
    }

    #[test]
    fn history_transitions_clear_drafts_and_report_flags_for_local_and_remote_changes() {
        let mut document = crate::textures::test_support::document(Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let mut editor = test_editor(document);

        fill_history_drafts(&mut editor);
        assert!(editor.apply_history(HistoryAction::Undo));
        assert_history_drafts_cleared(&editor);
        assert_eq!(history_context(&editor), (Some(2), false, true));

        fill_history_drafts(&mut editor);
        assert!(editor.apply_history(HistoryAction::Redo));
        assert_history_drafts_cleared(&editor);
        assert_eq!(history_context(&editor), (Some(3), true, false));

        let (document_id, revision) = {
            let active = editor.document.lock().expect("editor state");
            let document = active.as_ref().unwrap();
            (
                Document::context(Some(document)).document_id.unwrap(),
                document.revision(),
            )
        };
        {
            let mut active = editor.document.lock().expect("editor state");
            let document = active.as_mut().unwrap();
            document.check_revision(&document_id, revision).unwrap();
            document
                .edit_object(0, ObjectEdit::Move([7.0, 8.0, 9.0]))
                .unwrap();
        }
        fill_history_drafts(&mut editor);
        assert!(editor.apply_history(HistoryAction::Undo));
        assert_history_drafts_cleared(&editor);
        assert_eq!(history_context(&editor), (Some(5), true, true));

        fill_history_drafts(&mut editor);
        assert!(editor.apply_history(HistoryAction::Redo));
        assert_history_drafts_cleared(&editor);
        assert_eq!(history_context(&editor), (Some(6), true, false));
    }

    #[test]
    fn history_boundary_preserves_drafts_and_revision() {
        let document = crate::textures::test_support::document(Path::new(""));
        let mut editor = test_editor(document);
        fill_history_drafts(&mut editor);

        assert!(!editor.apply_history(HistoryAction::Undo));
        assert!(editor.draft.is_some());
        assert!(editor.edge_draft.is_some());
        assert!(editor.object_draft.is_some());
        assert!(editor.object_drag.is_some());
        assert_eq!(editor.delete_request, Some(0));
        assert_eq!(history_context(&editor), (Some(0), false, false));

        assert!(!editor.apply_history(HistoryAction::Redo));
        assert!(editor.draft.is_some());
        assert_eq!(history_context(&editor), (Some(0), false, false));
    }

    #[test]
    fn topology_remap_drives_the_ui_edge_selection_and_refreshes_inspector_drafts() {
        let mut document = crate::textures::test_support::document(Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 1.0), (0x30, 2.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        let mut editor = test_editor(document);
        let mut document = editor
            .document
            .lock()
            .expect("editor state")
            .take()
            .unwrap();

        editor.select_edge(&mut document, 1);
        assert_eq!(document.selected_edge, Some(1));
        let ctx = egui::Context::default();
        let palette = Palette::of(ctx.theme());
        let inspect = |editor: &mut Editor, document: &mut Document| {
            let _ = ctx.run_ui(Default::default(), |ui| {
                editor.edge_inspector(ui, document, palette);
            });
        };
        inspect(&mut editor, &mut document);
        let draft = editor.edge_draft.as_mut().unwrap();
        assert_eq!(draft.id, 1);
        draft.fields[0][0] = "999".into();

        // Deleting A remaps the selected B to ID 0. The list, viewport and
        // inspector all read that authoritative document selection, and the
        // stale draft is rebuilt for the remapped record.
        document.delete_edges(&[0]).unwrap();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().get(0).unwrap().p1[0], 1.0);
        inspect(&mut editor, &mut document);
        let draft = editor.edge_draft.as_ref().unwrap();
        assert_eq!(draft.id, 0);
        assert_eq!(draft.fields[0][0], "1");

        // Deleting the selected edge clears the same UI-facing selection and
        // discards its draft.
        document.delete_edges(&[0]).unwrap();
        assert_eq!(document.selected_edge, None);
        inspect(&mut editor, &mut document);
        assert!(editor.edge_draft.is_none());
        *editor.document.lock().expect("editor state") = Some(document);
    }

    #[test]
    fn edge_text_undo_cannot_restore_stale_coordinates_after_a_remap() {
        let mut document = crate::textures::test_support::document(Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 5.0), (0x30, 9.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        let mut editor = test_editor(document);
        let mut document = editor
            .document
            .lock()
            .expect("editor state")
            .take()
            .unwrap();
        editor.select_edge(&mut document, 1);

        let ctx = egui::Context::default();
        let palette = Palette::of(ctx.theme());
        let inspect = |editor: &mut Editor, document: &mut Document, input: egui::RawInput| {
            let mut layout = None;
            let _ = ctx.run_ui(input, |ui| {
                layout = editor.edge_inspector(ui, document, palette);
            });
            layout.expect("the edge inspector rendered the selected edge")
        };

        let first = inspect(&mut editor, &mut document, Default::default());
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");

        // Address the TextEdit that was actually rendered. Reconstructing a
        // scoped ID would focus a widget the production code never created.
        ctx.memory_mut(|memory| memory.request_focus(first.endpoints[0][0]));
        let typed = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                events: vec![egui::Event::Text("0".into())],
                ..Default::default()
            },
        );
        // "50" stays inside the 100-unit extent of the remapped edge, so Apply
        // would accept it if the stale draft text reached the button.
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "50");
        // Stay stable long enough for TextEdit to record the typed text as an
        // undo point, and verify ordinary typing keeps one draft identity.
        let stable = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                ..Default::default()
            },
        );
        assert_eq!(stable.endpoints[0][0], typed.endpoints[0][0]);

        // Compacting A away remaps the selected B to ID 0 and rebuilds the
        // draft from the survivor's coordinates.
        document.delete_edges(&[0]).unwrap();
        assert_eq!(document.selected_edge, Some(0));
        assert_eq!(document.edges.as_ref().unwrap().get(0).unwrap().p1[0], 5.0);
        let remapped = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                ..Default::default()
            },
        );
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");

        // Ctrl+Z after focusing the refreshed edge must not pull the previous
        // draft's "50" out of the TextEdit undo history.
        ctx.memory_mut(|memory| memory.request_focus(remapped.endpoints[0][0]));
        let after_undo = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                events: vec![egui::Event::Key {
                    key: egui::Key::Z,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            },
        );
        let field_after_undo = editor.edge_draft.as_ref().unwrap().fields[0][0].clone();

        // Press the actual Apply edge button. A stale restored "50" would
        // remap the survivor's X to 50; the refreshed "5" is a no-op.
        let revision = document.revision();
        let press = |time: f64, pressed: bool| egui::RawInput {
            time: Some(time),
            events: vec![
                egui::Event::PointerMoved(after_undo.apply.center()),
                egui::Event::PointerButton {
                    pos: after_undo.apply.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let _ = inspect(&mut editor, &mut document, press(2.1, true));
        let _ = inspect(&mut editor, &mut document, press(2.2, false));

        assert_eq!(
            document.edges.as_ref().unwrap().get(0).unwrap().p1[0],
            5.0,
            "Apply submitted {field_after_undo:?} to the remapped edge"
        );
        assert_eq!(
            document.revision(),
            revision,
            "Apply must not commit stale draft text"
        );
        assert!(editor.edge_draft.is_none(), "the Apply button did not run");
        assert_eq!(
            field_after_undo, "5",
            "Ctrl+Z restored stale text into the remapped draft"
        );
        *editor.document.lock().expect("editor state") = Some(document);
    }

    #[test]
    fn edge_draft_generations_isolate_widget_undo_state_across_visits_and_tracks() {
        let mut document = crate::textures::test_support::document(Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 5.0), (0x30, 9.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, -0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        let mut editor = test_editor(document);
        let mut document = editor
            .document
            .lock()
            .expect("editor state")
            .take()
            .unwrap();
        editor.select_edge(&mut document, 1);

        let ctx = egui::Context::default();
        let palette = Palette::of(ctx.theme());
        let inspect = |editor: &mut Editor, document: &mut Document, input: egui::RawInput| {
            let mut layout = None;
            let _ = ctx.run_ui(input, |ui| {
                layout = editor.edge_inspector(ui, document, palette);
            });
            layout.expect("the edge inspector rendered the selected edge")
        };
        let undo = |time: f64| egui::RawInput {
            time: Some(time),
            events: vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };

        let first = inspect(&mut editor, &mut document, Default::default());
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");
        ctx.memory_mut(|memory| memory.request_focus(first.endpoints[0][0]));
        inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                events: vec![egui::Event::Text("0".into())],
                ..Default::default()
            },
        );
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "50");
        let stable = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                ..Default::default()
            },
        );
        assert_eq!(
            stable.endpoints[0][0], first.endpoints[0][0],
            "typing within one draft must keep the same widget identity"
        );

        // Leave edge 1 and return within the same document revision. The old
        // scope (revision, edge ID) is identical, so the rebuilt draft must
        // still receive a fresh generation and fresh TextEdit state.
        editor.select_edge(&mut document, 0);
        inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                ..Default::default()
            },
        );
        editor.select_edge(&mut document, 1);
        let revisited = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(2.0),
                ..Default::default()
            },
        );
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");
        assert_ne!(
            revisited.endpoints[0][0], first.endpoints[0][0],
            "a rebuilt draft must not reuse the previous draft's widget ID"
        );
        ctx.memory_mut(|memory| memory.request_focus(revisited.endpoints[0][0]));
        inspect(&mut editor, &mut document, undo(2.0));
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");

        // Opening another track clears the draft while the document revision
        // and selected edge can both still be the same values.
        let generation = editor.edge_draft.as_ref().unwrap().generation;
        editor.reset_after_track_open();
        let reopened = inspect(
            &mut editor,
            &mut document,
            egui::RawInput {
                time: Some(3.0),
                ..Default::default()
            },
        );
        assert!(
            editor.edge_draft.as_ref().unwrap().generation > generation,
            "a track switch must allocate a new draft generation"
        );
        assert_ne!(
            reopened.endpoints[0][0], revisited.endpoints[0][0],
            "track switches must not inherit widget undo state"
        );
        ctx.memory_mut(|memory| memory.request_focus(reopened.endpoints[0][0]));
        inspect(&mut editor, &mut document, undo(3.0));
        assert_eq!(editor.edge_draft.as_ref().unwrap().fields[0][0], "5");
        *editor.document.lock().expect("editor state") = Some(document);
    }

    #[test]
    fn rendering_the_edge_list_reads_cached_edg_state_without_reserializing() {
        use crate::collision_edges::{
            effective_computation_count, reset_effective_computation_count,
        };

        let mut document = crate::textures::test_support::document(Path::new(""));
        let mut edg = 29087u32.to_le_bytes().to_vec();
        for (tag, x) in [(0x10u32, 0.0f32), (0x20, 5.0)] {
            edg.extend(tag.to_le_bytes());
            edg.extend(crate::crp_export::floats([x, 0.0, 0.0, x, 0.0, 5.0]));
        }
        document.edges = Some(CollisionEdges::parse(edg).unwrap());
        let mut editor = test_editor(document);
        let mut document = editor
            .document
            .lock()
            .expect("editor state")
            .take()
            .unwrap();
        assert!(
            document
                .edit_edge(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]], None)
                .unwrap()
        );

        reset_effective_computation_count();
        let ctx = egui::Context::default();
        let palette = Palette::of(ctx.theme());
        for _ in 0..5 {
            let _ = ctx.run_ui(Default::default(), |ui| {
                editor.edge_list(ui, &mut document, palette);
            });
        }
        assert_eq!(
            effective_computation_count(),
            0,
            "edge-list rendering must only read the cached bytes and dirty state"
        );
        assert!(document.has_edge_changes());
        *editor.document.lock().expect("editor state") = Some(document);
    }

    #[test]
    fn logic_drains_history_requests_while_the_ui_is_hidden() {
        use crate::mcp::history_command_for_test;

        let mut document = crate::textures::test_support::document(Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let mut editor = test_editor(document);
        fill_history_drafts(&mut editor);
        let (document_id, revision) = {
            let active = editor.document.lock().expect("editor state");
            let document = active.as_ref().unwrap();
            (
                Document::context(Some(document)).document_id.unwrap(),
                document.revision(),
            )
        };
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (command, mut receive) = history_command_for_test(
            HistoryAction::Undo,
            document_id,
            revision,
            Arc::new(|| false),
        );
        endpoint.queue_history_for_test(command);
        editor.mcp = Some(endpoint);

        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(&mut editor, &context, &mut frame);

        let result = receive.try_recv().unwrap().unwrap();
        assert_eq!(result.revision, 2);
        assert!(result.changed);
        assert!(!result.can_undo);
        assert!(result.can_redo);
        assert_history_drafts_cleared(&editor);
        assert_eq!(history_context(&editor), (Some(2), false, true));
        assert!(!editor.mcp.as_ref().unwrap().has_pending_history());
    }

    #[test]
    fn logic_discards_a_disconnected_viewport_request() {
        use crate::mcp::viewport_request_for_test;

        let document = crate::textures::test_support::document(Path::new(""));
        let (document_id, revision) = document_context(&document);
        let mut editor = test_editor(document);
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (request, receive) =
            viewport_request_for_test(Some(document_id), Some(revision), 1280, Arc::new(|| false));
        drop(receive);
        endpoint.queue_viewport_for_test(request);
        editor.mcp = Some(endpoint);

        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(&mut editor, &context, &mut frame);

        assert!(editor.pending_viewport.is_none());
        assert!(!editor.mcp.as_ref().unwrap().has_pending_viewport());
    }

    #[test]
    fn logic_reports_a_viewport_capture_without_a_renderer() {
        use crate::mcp::viewport_request_for_test;

        let document = crate::textures::test_support::document(Path::new(""));
        let (document_id, revision) = document_context(&document);
        let mut editor = test_editor(document);
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (request, mut receive) =
            viewport_request_for_test(Some(document_id), Some(revision), 1280, Arc::new(|| false));
        endpoint.queue_viewport_for_test(request);
        editor.mcp = Some(endpoint);

        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(&mut editor, &context, &mut frame);

        let failure = receive.try_recv().unwrap().unwrap_err();
        assert!(
            matches!(&failure, CaptureFailure::Unavailable(message) if message.contains("renderer")),
            "{failure:?}"
        );
        assert!(editor.pending_viewport.is_none());
        assert!(!editor.mcp.as_ref().unwrap().has_pending_viewport());
    }

    #[test]
    fn viewport_capture_refuses_dialogs_inspector_and_overlays() {
        let document = crate::textures::test_support::document(Path::new(""));
        let mut editor = test_editor(document);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
        assert!(editor.viewport_obstruction().is_none());
        assert!(!editor.viewport_paint_blocker(rect, None));
        assert!(editor.viewport_paint_blocker(rect, Some(rect.shrink(10.0))));

        editor.compact_inspector_open = true;
        assert_eq!(
            editor.viewport_obstruction(),
            Some("Close the inspector before capturing the viewport")
        );
        assert!(editor.viewport_paint_blocker(rect, None));
        editor.compact_inspector_open = false;

        editor.glb_import.open_fixture();
        assert!(editor.viewport_is_covered());
        assert_eq!(
            editor.viewport_obstruction(),
            Some("Close panels and dialogs before capturing the viewport")
        );
        assert!(editor.viewport_paint_blocker(rect, None));

        editor.glb_import = GlbImportDialog::default();
        assert!(editor.viewport_paint_blocker(egui::Rect::ZERO, None));
    }

    #[test]
    fn queueing_a_second_viewport_capture_reports_editor_busy() {
        use crate::mcp::viewport_request_for_test;

        let document = crate::textures::test_support::document(Path::new(""));
        let (document_id, revision) = document_context(&document);
        let mut editor = test_editor(document);
        let (first, _first_receive) = viewport_request_for_test(
            Some(document_id.clone()),
            Some(revision),
            1280,
            Arc::new(|| false),
        );
        editor.pending_viewport = Some(first.bind(&editor.document).expect("active document"));
        let (second, mut receive) =
            viewport_request_for_test(Some(document_id), Some(revision), 1280, Arc::new(|| false));
        editor.queue_viewport(second);
        let failure = receive.try_recv().expect("busy reply").unwrap_err();
        assert!(
            matches!(&failure, CaptureFailure::Busy(message) if message.contains("pending")),
            "{failure:?}"
        );
        assert!(editor.pending_viewport.is_some());
    }

    #[test]
    fn viewport_failure_preserves_editor_state() {
        use crate::mcp::viewport_request_for_test;

        let mut document = crate::textures::test_support::document(Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        document.selected_object_id = Some(0);
        let (document_id, revision) = document_context(&document);
        let mut editor = test_editor(document);
        editor.view = View::near([9.0, 8.0, 7.0]);
        fill_history_drafts(&mut editor);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
        let matrix = editor.view.matrix(rect).to_cols_array();
        let history = history_context(&editor);
        let selected = editor
            .document
            .lock()
            .expect("editor state")
            .as_ref()
            .and_then(|document| document.selected_object_id);
        let dirty = editor
            .document
            .lock()
            .expect("editor state")
            .as_ref()
            .is_some_and(Document::has_unsaved_changes);

        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (request, mut receive) =
            viewport_request_for_test(Some(document_id), Some(revision), 1280, Arc::new(|| false));
        endpoint.queue_viewport_for_test(request);
        editor.mcp = Some(endpoint);

        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(&mut editor, &context, &mut frame);

        let failure = receive.try_recv().unwrap().unwrap_err();
        assert!(
            matches!(&failure, CaptureFailure::Unavailable(message) if message.contains("renderer")),
            "{failure:?}"
        );
        assert_eq!(editor.view.matrix(rect).to_cols_array(), matrix);
        assert_eq!(history_context(&editor), history);
        assert_eq!(
            editor
                .document
                .lock()
                .expect("editor state")
                .as_ref()
                .and_then(|document| document.selected_object_id),
            selected
        );
        assert_eq!(
            editor
                .document
                .lock()
                .expect("editor state")
                .as_ref()
                .is_some_and(Document::has_unsaved_changes),
            dirty
        );
        assert!(editor.draft.is_some());
        assert!(editor.edge_draft.is_some());
        assert!(editor.object_draft.is_some());
        assert!(editor.object_drag.is_some());
        assert_eq!(editor.delete_request, Some(0));
    }

    fn document_context(document: &Document) -> (String, u64) {
        (
            Document::context(Some(document)).document_id.unwrap(),
            document.revision(),
        )
    }

    #[test]
    fn logic_discards_a_cancelled_history_request_and_preserves_drafts() {
        use crate::mcp::history_command_for_test;
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut document = crate::textures::test_support::document(Path::new(""));
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let mut editor = test_editor(document);
        fill_history_drafts(&mut editor);
        let (document_id, revision) = {
            let active = editor.document.lock().expect("editor state");
            let document = active.as_ref().unwrap();
            (
                Document::context(Some(document)).document_id.unwrap(),
                document.revision(),
            )
        };
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let cancelled = Arc::new(AtomicBool::new(true));
        let (command, mut receive) =
            history_command_for_test(HistoryAction::Undo, document_id, revision, {
                let cancelled = cancelled.clone();
                Arc::new(move || cancelled.load(Ordering::SeqCst))
            });
        endpoint.queue_history_for_test(command);
        editor.mcp = Some(endpoint);

        let context = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::logic(&mut editor, &context, &mut frame);

        let error = receive.try_recv().unwrap().unwrap_err();
        assert!(error.is::<crate::mcp::HistoryCancelled>(), "{error:#}");
        assert!(editor.draft.is_some());
        assert!(editor.edge_draft.is_some());
        assert!(editor.object_draft.is_some());
        assert!(editor.object_drag.is_some());
        assert_eq!(editor.delete_request, Some(0));
        assert_eq!(history_context(&editor), (Some(1), true, false));
        assert!(!editor.mcp.as_ref().unwrap().has_pending_history());
    }

    #[test]
    fn list_tracks_bridge_returns_both_discovery_schemas_and_preserves_context() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let token = installation.catalogue().token.to_string();
        let document = crate::textures::test_support::document(source.path());
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);
        editor.installation = Some(installation);

        let list = run_ui(&mut editor, UiCommandKind::ListTracks, Arc::new(|| false)).unwrap();
        assert_eq!(list["catalogue_token"], token);
        assert_eq!(list["active_track_id"], "coastal");
        assert_eq!(list["document_id"], json!(document_id));
        assert_eq!(list["revision"], 0);
        let tracks = list["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0]["id"], "coastal");
        assert_eq!(tracks[0]["name"], "Coastal");
        assert_eq!(tracks[0]["origin"], "stock");
        assert_eq!(tracks[1]["id"], "harbor");
        assert_eq!(tracks[1]["name"], "Harbor Loop");
        assert_eq!(tracks[1]["origin"], "track_loader");
        assert_eq!(history_context(&editor), (Some(0), false, false));
    }

    #[test]
    fn list_tracks_without_an_installation_does_not_search_or_change_state() {
        let document = crate::textures::test_support::document(Path::new(""));
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);

        let error = run_ui(&mut editor, UiCommandKind::ListTracks, Arc::new(|| false)).unwrap_err();
        assert_eq!(ui_failure_code(error), "no_installation");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, document_id);
        assert_eq!(active.as_ref().unwrap().revision(), 0);
    }

    #[test]
    fn open_track_rejects_a_stale_catalogue_token_and_preserves_the_document() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let document = crate::textures::test_support::document(source.path());
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);
        editor.installation = Some(installation);

        let command = open_track_command(&editor, "harbor", "stale-token".to_owned());
        let error = run_ui(
            &mut editor,
            UiCommandKind::OpenTrack(command),
            Arc::new(|| false),
        )
        .unwrap_err();
        assert_eq!(ui_failure_code(error), "stale_catalogue");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, document_id);
        assert_eq!(active.as_ref().unwrap().revision(), 0);
        assert_eq!(active.as_ref().unwrap().track_id(), "coastal");
    }

    #[test]
    fn open_track_rejects_a_stale_document_target_and_preserves_history() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let document = crate::textures::test_support::document(source.path());
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);
        editor.installation = Some(installation);
        let catalog = catalogue_token(&editor);

        let command = OpenTrackCommand {
            track_id: "harbor".to_owned(),
            catalogue_token: catalog,
            target: OpenTrackTarget::Current {
                document_id: document_id.clone().unwrap(),
                expected_revision: 99,
            },
        };
        let error = run_ui(
            &mut editor,
            UiCommandKind::OpenTrack(command),
            Arc::new(|| false),
        )
        .unwrap_err();
        assert_eq!(ui_failure_code(error), "conflict");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, document_id);
        assert_eq!(active.as_ref().unwrap().revision(), 0);
        assert!(!active.as_ref().unwrap().can_undo());
    }

    #[test]
    fn open_track_refuses_dirty_documents_without_touching_history() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let mut document = crate::textures::test_support::document(source.path());
        let original = document.object(0).unwrap().transform;
        document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);
        editor.installation = Some(installation);
        let command = open_track_command(&editor, "harbor", catalogue_token(&editor));

        let error = run_ui(
            &mut editor,
            UiCommandKind::OpenTrack(command),
            Arc::new(|| false),
        )
        .unwrap_err();
        assert_eq!(ui_failure_code(error), "dirty_document");
        let active = editor.document.lock().unwrap();
        let document = active.as_ref().unwrap();
        assert_eq!(Document::context(Some(document)).document_id, document_id);
        assert_eq!(document.revision(), 1);
        assert!(document.has_unsaved_changes());
        assert!(document.can_undo());
        assert!(!document.can_redo());
        let mut expected = original;
        expected.position = [4.0, 5.0, 6.0];
        assert_eq!(document.object(0).unwrap().transform, expected);
    }

    #[test]
    fn open_track_reports_pending_recovery_without_running_the_writer() {
        let source = tempfile::tempdir().unwrap();
        stock_track(source.path(), "Coastal");
        let track_dir = source.path().join("GameData/Track");
        let staging = track_dir.join(".track-editor-save-test");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("backup-0"), b"previous complete").unwrap();
        let journal = staging.join("journal.json");
        std::fs::write(
            &journal,
            serde_json::to_vec(&json!({
                "version": 1,
                "entries": [{
                    "target": "GameData/Track/Coastal.CRP",
                    "backup": "backup-0"
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let installation = Installation::discover(source.path()).unwrap();
        let catalog = installation.catalogue().token.to_string();
        let mut editor = test_editor(crate::textures::test_support::document(source.path()));
        *editor.document.lock().unwrap() = None;
        editor.installation = Some(installation);
        let command = OpenTrackCommand {
            track_id: "coastal".to_owned(),
            catalogue_token: catalog,
            target: OpenTrackTarget::Empty,
        };

        let error = run_ui(
            &mut editor,
            UiCommandKind::OpenTrack(command),
            Arc::new(|| false),
        )
        .unwrap_err();
        assert_eq!(ui_failure_code(error), "recovery_pending");
        assert!(journal.is_file());
        assert!(staging.join("backup-0").is_file());
        assert!(editor.document.lock().unwrap().is_none());
    }

    #[test]
    fn open_track_reports_a_busy_editor_for_a_pending_history_change() {
        use crate::mcp::history_command_for_test;

        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let document = crate::textures::test_support::document(source.path());
        let (document_id, revision) = {
            let context = Document::context(Some(&document));
            (context.document_id.unwrap(), document.revision())
        };
        let mut editor = test_editor(document);
        editor.installation = Some(installation);
        let endpoint = Endpoint::start(editor.document.clone(), Default::default(), None).unwrap();
        let (history, _receive) = history_command_for_test(
            HistoryAction::Undo,
            document_id,
            revision,
            Arc::new(|| false),
        );
        endpoint.queue_history_for_test(history);
        editor.mcp = Some(endpoint);
        let (request, _receive) = crate::mcp::ui_command_for_test(
            UiCommandKind::OpenTrack(open_track_command(
                &editor,
                "harbor",
                catalogue_token(&editor),
            )),
            Arc::new(|| false),
        );

        let error = editor
            .handle_ui_request(&request, None)
            .expect_err("a queued history change must make the editor busy");
        assert_eq!(ui_failure_code(error), "editor_busy");
        assert!(editor.mcp.as_ref().unwrap().has_unfinished_history());
        assert_eq!(history_context(&editor), (Some(0), false, false));
    }

    #[test]
    fn open_track_only_blocks_pending_object_edits_not_selection() {
        let source = tempfile::tempdir().unwrap();
        let document = crate::textures::test_support::document(source.path());
        let mut editor = test_editor(document);
        editor.installation = Some(catalogue_fixture(source.path()));
        let mut draft = ObjectDraft::new(0, Transform::new([1.0, 2.0, 3.0]));

        // The inspector creates a draft just by displaying the selected object.
        editor.object_draft = Some(ObjectDraft::new(0, Transform::new([1.0, 2.0, 3.0])));
        let check = |editor: &mut Editor| {
            let command = open_track_command(editor, "harbor", "stale-token".to_owned());
            ui_failure_code(
                run_ui(
                    editor,
                    UiCommandKind::OpenTrack(command),
                    Arc::new(|| false),
                )
                .expect_err("the deliberately stale token prevents any track replacement"),
            )
        };
        assert_eq!(check(&mut editor), "stale_catalogue");

        draft.position[0] = "9".to_owned();
        editor.object_draft = Some(draft);
        assert_eq!(check(&mut editor), "editor_busy");
        assert_eq!(history_context(&editor), (Some(0), false, false));
    }

    #[test]
    fn track_switch_blocks_edited_fields_but_allows_untouched_selections() {
        let mut editor = test_editor(crate::textures::test_support::document(Path::new("old")));
        fill_history_drafts(&mut editor);
        editor.object_drag = None;
        editor.delete_request = None;
        editor.edge_draft.as_mut().unwrap().material = None;
        assert!(!editor.has_pending_editor_input());
        editor.object_draft.as_mut().unwrap().position[0].clear();
        assert!(editor.has_pending_editor_input());
        editor.object_draft = None;
        editor.draft.as_mut().unwrap().fields[0].clear();
        assert!(editor.has_pending_editor_input());
        editor.draft = None;
        editor.edge_draft.as_mut().unwrap().material = Some(0);
        assert!(editor.has_pending_editor_input());
        let edge = editor.edge_draft.as_mut().unwrap();
        edge.material = None;
        edge.fields[1][0].clear();
        assert!(editor.has_pending_editor_input());
    }

    #[test]
    fn open_track_reports_a_busy_editor_for_a_pending_dialog() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let document = crate::textures::test_support::document(source.path());
        let mut editor = test_editor(document);
        editor.installation = Some(installation);
        editor.glb_import.request_open();
        let (request, _receive) = crate::mcp::ui_command_for_test(
            UiCommandKind::OpenTrack(open_track_command(
                &editor,
                "harbor",
                catalogue_token(&editor),
            )),
            Arc::new(|| false),
        );

        let error = editor
            .handle_ui_request(&request, None)
            .expect_err("an open import dialog must make the editor busy");
        assert_eq!(ui_failure_code(error), "editor_busy");
        assert_eq!(history_context(&editor), (Some(0), false, false));
    }

    #[test]
    fn cancelled_open_requests_do_not_load_or_replace_the_document() {
        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let document = crate::textures::test_support::document(source.path());
        let document_id = Document::context(Some(&document)).document_id;
        let mut editor = test_editor(document);
        editor.installation = Some(installation);
        let command = open_track_command(&editor, "harbor", catalogue_token(&editor));

        let error = run_ui(
            &mut editor,
            UiCommandKind::OpenTrack(command),
            Arc::new(|| true),
        )
        .unwrap_err();
        assert_eq!(ui_failure_code(error), "cancelled");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, document_id);
        assert_eq!(active.as_ref().unwrap().track_id(), "coastal");
        assert_eq!(active.as_ref().unwrap().revision(), 0);
    }

    #[test]
    fn cancellation_after_preview_preparation_destroys_the_unused_preview() {
        let old = crate::textures::test_support::document(Path::new("old"));
        let old_id = Document::context(Some(&old)).document_id;
        let mut editor = test_editor(old);
        let preview = Arc::new(Preview::stub());

        // The preview is already built when the commit observes cancellation,
        // so it must take the same destroy path as a failed target check.
        let error = editor
            .commit_prepared_preview(
                prepared_track(
                    crate::textures::test_support::document(Path::new("new")),
                    [1.0, 2.0, 3.0],
                ),
                preview.clone(),
                None,
                None,
                Some(&|| true),
                None,
            )
            .unwrap_err();
        assert_eq!(ui_failure_code(error), "cancelled");
        assert!(
            preview.is_destroyed(),
            "a cancelled commit must destroy the prepared viewport"
        );
        assert!(editor.preview.is_none());
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, old_id);
        assert_eq!(active.as_ref().unwrap().revision(), 0);
    }

    #[test]
    fn failed_gl_preparation_leaves_the_document_and_editor_drafts_intact() {
        let old = crate::textures::test_support::document(Path::new("old"));
        let old_id = Document::context(Some(&old)).document_id;
        let replacement = crate::textures::test_support::document(Path::new("new"));
        let mut editor = test_editor(old);
        fill_history_drafts(&mut editor);
        let prepared = PreparedTrack {
            document: replacement,
            render_track: RenderTrack {
                geometry: TrackGeometry::default(),
                materials: Vec::new(),
                textures: Vec::new(),
                imported_tags: BTreeSet::new(),
            },
            view: View::near([9.0, 8.0, 7.0]),
            status: "replacement".to_owned(),
        };

        let error = editor
            .commit_prepared_track(prepared, None, None, None, None)
            .unwrap_err();
        assert!(format!("{error:#}").contains("OpenGL"), "{error:#}");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, old_id);
        assert_eq!(active.as_ref().unwrap().revision(), 0);
        assert!(editor.preview.is_none());
        assert!(editor.render_track.is_none());
        assert!(editor.draft.is_some());
        assert!(editor.edge_draft.is_some());
        assert!(editor.object_draft.is_some());
        assert!(editor.object_drag.is_some());
        assert_eq!(editor.delete_request, Some(0));
    }

    #[test]
    fn mcp_open_commits_a_fresh_document_and_retires_the_previous_context() {
        use crate::document::HistoryAction;
        use crate::mcp::{history_command_for_test, object_edit_for_test};

        // Catalogue scanning, stale tokens, dirty documents, busy editors,
        // cancellation and read-only failures are covered above. This test
        // fills the success path: the MCP commit runs with `locked = None` and
        // a handle-only preview so the document, viewport and reset behaviour
        // can be checked without an OpenGL context.

        let source = tempfile::tempdir().unwrap();
        let installation = catalogue_fixture(source.path());
        let token = installation.catalogue().token.to_string();
        assert_eq!(token.len(), 16);
        assert!(token.chars().all(|digit| digit.is_ascii_hexdigit()));
        assert_eq!(
            Installation::discover(source.path())
                .unwrap()
                .catalogue()
                .token
                .to_string(),
            token,
            "the catalogue token is a deterministic source hash"
        );
        let mut old_document = crate::textures::test_support::document(source.path());
        old_document
            .edit_object(0, ObjectEdit::Move([4.0, 5.0, 6.0]))
            .unwrap();
        old_document.undo();
        let old_id = Document::context(Some(&old_document)).document_id.unwrap();
        let old_revision = old_document.revision();
        assert_eq!(old_revision, 2);
        assert!(!old_document.has_unsaved_changes());
        assert!(!old_document.can_undo());
        assert!(old_document.can_redo());

        let mut editor = test_editor(old_document);
        editor.installation = Some(installation);
        let previous_preview = Arc::new(Preview::stub());
        editor.preview = Some(previous_preview.clone());
        editor.view = View::near([9.0, 8.0, 7.0]);
        fill_history_drafts(&mut editor);
        editor
            .document
            .lock()
            .expect("editor state")
            .as_mut()
            .unwrap()
            .selected_edge = Some(1);
        editor.edge_diagnostics_only = true;
        editor.edge_filter = "edge".to_owned();
        editor.texture_previews.select(Some(0));
        editor.texture_previews.open = Some("preview".to_owned());
        editor.create_object_draft = Some(CreateObjectDraft::new(Transform::new([1.0, 2.0, 3.0])));
        editor.enhanced_export = Some(EnhancedExportDraft::new("coastal".to_owned(), None));
        editor.object_filter = "object".to_owned();
        editor.reveal_selection = true;

        let listing = editor.catalogue().unwrap();
        assert_eq!(listing["catalogue_token"], token);
        assert_eq!(listing["active_track_id"], "coastal");
        assert_eq!(listing["document_id"], json!(old_id.clone()));
        assert_eq!(listing["revision"], old_revision);

        let command = OpenTrackCommand {
            track_id: "harbor".to_owned(),
            catalogue_token: token.clone(),
            target: OpenTrackTarget::Current {
                document_id: old_id.clone(),
                expected_revision: old_revision,
            },
        };
        let (request, _receive) = crate::mcp::ui_command_for_test(
            UiCommandKind::OpenTrack(command.clone()),
            Arc::new(|| false),
        );
        let new_preview = Arc::new(Preview::stub());
        let response = editor
            .finish_mcp_open_with_preview(
                prepared_track(track_document(source.path(), "harbor"), [1.0, 2.0, 3.0]),
                &token,
                &command,
                &request,
                new_preview.clone(),
            )
            .unwrap();

        let new_id = response["document_id"].as_str().unwrap().to_owned();
        assert_ne!(new_id, old_id);
        assert_eq!(response["track_id"], "harbor");
        assert_eq!(response["revision"], 0);
        assert_eq!(response["can_undo"], json!(false));
        assert_eq!(response["can_redo"], json!(false));
        assert_eq!(response["selected_camera"], serde_json::Value::Null);
        assert_eq!(response["catalogue_token"], token);

        // The commit acquired the shared document itself and swapped the
        // document, viewport and selection together.
        {
            let active = editor.document.lock().unwrap();
            let document = active.as_ref().unwrap();
            let context = json!(Document::context(Some(document)));
            assert_eq!(context["document_id"], response["document_id"]);
            assert_eq!(context["track_id"], "harbor");
            assert_eq!(context["revision"], 0);
            assert_eq!(context["can_undo"], json!(false));
            assert_eq!(context["can_redo"], json!(false));
            assert_eq!(document.revision(), 0);
            assert!(!document.has_unsaved_changes());
            assert!(!document.can_undo());
            assert!(!document.can_redo());
        }
        assert!(previous_preview.is_destroyed());
        assert!(Arc::ptr_eq(editor.preview.as_ref().unwrap(), &new_preview));
        assert!(
            editor
                .render_track
                .as_ref()
                .unwrap()
                .geometry
                .world
                .is_empty()
        );
        assert_eq!(
            editor.view.target(0.0),
            View::near([1.0, 2.0, 3.0]).target(0.0)
        );

        // Every editor-only draft and panel selection was reset.
        assert_history_drafts_cleared(&editor);
        assert_eq!(
            editor
                .document
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .selected_edge,
            None
        );
        assert_eq!(editor.status, "replacement");
        assert!(!editor.edge_diagnostics_only);
        assert!(editor.edge_filter.is_empty());
        assert_eq!(editor.texture_previews.object, None);
        assert_eq!(editor.texture_previews.open, None);
        assert!(editor.create_object_draft.is_none());
        assert!(editor.enhanced_export.is_none());
        assert!(editor.object_filter.is_empty());
        assert!(!editor.reveal_selection);

        // History and object edits addressed to the previous document UUID are
        // rejected, while the fresh context addresses an empty history.
        let (old_undo, _old_undo_receive) = history_command_for_test(
            HistoryAction::Undo,
            old_id.clone(),
            old_revision,
            Arc::new(|| false),
        );
        let old_undo_error = old_undo.execute(&editor.document).unwrap_err();
        assert!(
            old_undo_error.is::<crate::document::EditConflict>(),
            "{old_undo_error:#}"
        );
        let old_edit =
            object_edit_for_test(&editor.document, &old_id, old_revision, 0, [4.0, 5.0, 6.0]);
        assert_eq!(
            old_edit.structured_content.as_ref().unwrap()["code"],
            "conflict"
        );
        let (new_undo, _new_undo_receive) =
            history_command_for_test(HistoryAction::Undo, new_id.clone(), 0, Arc::new(|| false));
        let new_undo_result = new_undo.execute(&editor.document).unwrap();
        assert_eq!(new_undo_result.document_id, new_id);
        assert_eq!(new_undo_result.revision, 0);
        assert!(!new_undo_result.changed);
        assert!(!new_undo_result.can_undo);
        assert!(!new_undo_result.can_redo);

        // Confirming through list_tracks sees the new identity and the same
        // catalogue hash; retrying the old target is a conflict.
        let confirmed = editor.catalogue().unwrap();
        assert_eq!(confirmed["catalogue_token"], token);
        assert_eq!(confirmed["active_track_id"], "harbor");
        assert_eq!(confirmed["document_id"], response["document_id"]);
        assert_eq!(confirmed["revision"], 0);
        let stale_command = OpenTrackCommand {
            track_id: "coastal".to_owned(),
            catalogue_token: token.clone(),
            target: OpenTrackTarget::Current {
                document_id: old_id,
                expected_revision: old_revision,
            },
        };
        let (stale_request, _receive) = crate::mcp::ui_command_for_test(
            UiCommandKind::OpenTrack(stale_command),
            Arc::new(|| false),
        );
        let stale_error = editor.handle_ui_request(&stale_request, None).unwrap_err();
        assert_eq!(ui_failure_code(stale_error), "conflict");
        let active = editor.document.lock().unwrap();
        assert_eq!(Document::context(active.as_ref()).document_id, Some(new_id));
    }

    #[test]
    fn a_new_enhanced_export_draft_enables_acceleration() {
        let draft = EnhancedExportDraft::new("test_oval".to_owned(), None);
        assert_eq!(draft.id, "test_oval");
        assert_eq!(draft.accelerate_rendering, Some(true));
        assert!(!draft.preserve_texture_addressing);
        assert_eq!(
            draft.track_type,
            Some(crate::enhanced_export::TrackType::Circuit)
        );

        let metadata = crate::enhanced_export::Metadata::for_id("test_oval");
        let installed = EnhancedExportDraft::new("test_oval".to_owned(), Some(metadata));
        assert_eq!(installed.accelerate_rendering, None);
        assert!(!installed.preserve_texture_addressing);
        assert_eq!(installed.track_type, None);
    }

    #[test]
    fn selection_tint_follows_the_placement_id_in_objects_mode() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        let first = document.object(0).unwrap();
        let MeshKey::Scn(tag) = first.source else {
            panic!("expected a scene placement");
        };
        let second = document
            .create_object(tag, [4.0, 5.0, 6.0], [0.0; 3])
            .unwrap()
            .object
            .unwrap()
            .id;
        document
            .edit_object(second, ObjectEdit::Move([7.0, 8.0, 9.0]))
            .unwrap();
        document.undo();
        let history = |document: &Document| {
            (
                document.revision(),
                document.has_unsaved_changes(),
                document.can_undo(),
                document.can_redo(),
            )
        };
        let initial_history = history(&document);
        assert_eq!(initial_history, (3, true, true, true));

        document.selected_object_id = Some(0);
        assert!(scene_instances(&document, None)[0].selected);
        document.selected_object_id = Some(second);
        for (tab, expected) in [
            (SceneTab::Objects, [false, true]),
            (SceneTab::Cameras, [false, false]),
            (SceneTab::Edges, [false, false]),
            (SceneTab::Objects, [false, true]),
        ] {
            document.set_objects_mode(tab == SceneTab::Objects);
            let instances = scene_instances(&document, None);
            assert_eq!(instances.len(), 2);
            assert_eq!(instances[0].mesh, instances[1].mesh);
            assert_ne!(instances[0].model, instances[1].model);
            for (instance, selected) in instances.into_iter().zip(expected) {
                assert_eq!(instance.selected, selected);
                assert!(!DrawInstance::unselected(instance.mesh, instance.model).selected);
            }
        }
        assert_eq!(history(&document), initial_history);

        document.edit_object(second, ObjectEdit::Delete).unwrap();
        let instances = scene_instances(&document, None);
        assert_eq!(instances.len(), 1);
        assert!(!instances[0].selected);
    }

    #[test]
    fn selection_tint_follows_group_drag_without_tinting_siblings() {
        let mut document = crate::textures::test_support::document(std::path::Path::new(""));
        let start = Transform::new([1.0, 2.0, 3.0]);
        let objects = [1, 2]
            .into_iter()
            .enumerate()
            .map(|(id, tag)| {
                let mut object = crate::objects::Object::scene_placement(
                    id,
                    format!("Part {id}"),
                    format!("Part {id}"),
                    tag,
                    start,
                );
                object.model_group = Some(0);
                object
            })
            .collect();
        document.load_objects(objects, None, Vec::new());
        document.selected_object_id = Some(1);

        for edit in [
            ObjectEdit::Move([4.0, 5.0, 6.0]),
            ObjectEdit::Rotate([0.0, 90.0, 0.0]),
        ] {
            let revision = document.revision();
            let before = scene_instances(&document, None);
            let mut end = start;
            let mode = match edit {
                ObjectEdit::Move(position) => {
                    end.position = position;
                    GizmoMode::Move
                }
                ObjectEdit::Rotate(rotation) => {
                    end.rotation_degrees = rotation;
                    GizmoMode::Rotate
                }
                ObjectEdit::Delete => unreachable!(),
            };
            let drag = ObjectDrag {
                id: 1,
                revision,
                mode,
                axis: GizmoAxis::Y,
                start_pointer: egui::Pos2::ZERO,
                viewport: egui::Rect::ZERO,
                start_transform: start,
                preview: end,
                active: true,
                last_angle: 0.0,
                angle_delta: 0.0,
            };
            let preview = scene_instances(&document, Some(&drag));
            let cancelled = scene_instances(&document, None);
            assert_eq!(document.revision(), revision);
            assert_eq!(document.selected_object().unwrap().transform, start);

            assert!(document.edit_object(1, edit).unwrap().changed);
            let committed = scene_instances(&document, None);
            assert_eq!(document.revision(), revision + 1);
            assert_eq!(document.selected_object().unwrap().transform, end);
            document.undo();

            for id in 0..2 {
                assert_ne!(preview[id].model, before[id].model);
                assert_eq!(cancelled[id].model, before[id].model);
                assert_eq!(committed[id].model, preview[id].model);
                for instances in [&before, &preview, &cancelled, &committed] {
                    assert_eq!(instances[id].selected, id == 1);
                }
            }
        }
    }

    #[test]
    fn scene_panel_width_is_stable_when_a_track_is_opened() {
        let root = tempfile::tempdir().unwrap();
        for (window_width, panel_width) in [
            (1250.0, SCENE_PANEL_WIDTH),
            (750.0, COMPACT_SCENE_PANEL_WIDTH),
        ] {
            for theme in [egui::Theme::Dark, egui::Theme::Light] {
                let camera = "CAMERA_ELEMENT 4\n1 2 3\n1 0 0 0 1 0 0 0 1\nLong camera name";
                let mut document = Document::new(
                    root.path().to_owned(),
                    crate::document::track_fixture(),
                    camera.as_bytes().to_vec(),
                    &nfs_formats::scn::Scene::parse(camera).unwrap(),
                )
                .unwrap();
                let mut edg = 29087u32.to_le_bytes().to_vec();
                edg.extend(0x10u32.to_le_bytes());
                edg.extend(crate::crp_export::floats([0.0, 0.0, 0.0, 0.0, 0.0, 5.0]));
                document.edges = Some(CollisionEdges::parse(edg).unwrap());
                let name = "CNK0000L (28 GREYCLIFF_NORM3_SECONDARY)".repeat(4);
                let objects = vec![crate::objects::Object::scene_placement(
                    0,
                    name.clone(),
                    name,
                    1213419078,
                    Transform::new([0.0; 3]),
                )];
                document.load_objects(objects, None, Vec::new());
                let mut editor = test_editor(document);
                let document = editor.document.lock().unwrap().take().unwrap();
                let ctx = egui::Context::default();
                crate::theme::install(&ctx);
                ctx.set_theme(theme);
                let input = || egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(window_width, 800.0),
                    )),
                    ..Default::default()
                };
                let layout = |editor: &mut Editor| {
                    let mut measurement = (0.0, 0.0);
                    let output = ctx.run_ui(input(), |ui| {
                        let start = ui.cursor().min.x;
                        let palette = Palette::of(theme);
                        let panel = egui::Panel::left("scene")
                            .exact_size(panel_width)
                            .resizable(false)
                            .frame(workspace_frame(palette, Chrome::Panel))
                            .show_inside(ui, |ui| editor.scene_panel(ui, palette));
                        measurement = (panel.response.rect.width(), ui.cursor().min.x - start);
                    });
                    if editor.scene_tab == SceneTab::Objects
                        && editor.document.lock().unwrap().is_some()
                    {
                        let mut button_rows = Vec::new();
                        for label in ["Add object…", "Add knockable", "Import GLB…"] {
                            let row = output.shapes.iter().find_map(|shape| {
                                let egui::Shape::Text(text) = &shape.shape else {
                                    return None;
                                };
                                (text.galley.text() == label
                                    && shape
                                        .clip_rect
                                        .expand(1.0)
                                        .contains_rect(text.visual_bounding_rect()))
                                .then_some(text.visual_bounding_rect().center().y)
                            });
                            button_rows.push(row.unwrap_or_else(|| {
                                panic!("control {label} is clipped at {panel_width}")
                            }));
                        }
                        if panel_width == SCENE_PANEL_WIDTH {
                            assert!(
                                button_rows
                                    .iter()
                                    .all(|y| (*y - button_rows[0]).abs() <= 1.0),
                                "all three actions must share a row: {button_rows:?}"
                            );
                        }
                    }
                    measurement
                };
                let empty = layout(&mut editor);
                assert!((empty.0 - panel_width).abs() <= 1.0, "empty: {empty:?}");
                *editor.document.lock().unwrap() = Some(document);
                for tab in [SceneTab::Objects, SceneTab::Cameras, SceneTab::Edges] {
                    editor.scene_tab = tab;
                    for _ in 0..2 {
                        let loaded = layout(&mut editor);
                        assert!(
                            (loaded.0 - empty.0).abs() <= 1.0 && (loaded.1 - empty.1).abs() <= 1.0,
                            "window {window_width}, theme {theme:?}, empty {empty:?}, loaded {loaded:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn texture_preview_cache_follows_replacement_dimensions() {
        use crate::textures::test_support::{document, encode_png};

        let mut document = document(std::path::Path::new(""));
        let ctx = egui::Context::default();
        let mut previews = TexturePreviews::default();
        let mut check_preview = |document: &Document, size| {
            let preview = document.texture_preview("base").unwrap();
            previews.image(&ctx, &preview);
            assert_eq!(previews.images["base"].handle.size(), [size, size]);
        };

        check_preview(&document, 2);
        document
            .replace_texture("base", &encode_png(4, 4, [20, 40, 80, 120]))
            .unwrap();
        check_preview(&document, 4);
        document.undo();
        check_preview(&document, 2);
        document.redo();
        check_preview(&document, 4);
    }

    #[test]
    fn create_draft_starts_from_the_context_transform() {
        let draft = CreateObjectDraft::new(Transform {
            position: [1.0, 2.0, 3.0],
            rotation_degrees: [15.0, 0.0, -30.0],
        });
        assert_eq!(draft.position, ["1", "2", "3"]);
        assert_eq!(draft.rotation, ["15", "0", "-30"]);
        assert_eq!(draft.selected, None);
    }

    #[test]
    fn rotation_delta_follows_the_visible_ring_direction() {
        assert!(world_rotation_delta(0.25, false) > 0.0);
        assert!(world_rotation_delta(0.25, true) < 0.0);
    }

    #[test]
    fn gizmo_hit_testing_uses_explicit_handles() {
        let gizmo = GizmoScreen {
            pivot: egui::pos2(100.0, 100.0),
            axes: [
                (GizmoAxis::X, Some(egui::pos2(182.0, 100.0))),
                (GizmoAxis::Y, None),
                (GizmoAxis::Z, None),
            ],
            rings: [
                (GizmoAxis::X, Vec::new()),
                (GizmoAxis::Y, Vec::new()),
                (GizmoAxis::Z, Vec::new()),
            ],
            delete: egui::pos2(100.0, -8.0),
        };
        assert_eq!(
            hit_gizmo(&gizmo, egui::pos2(150.0, 101.0), GizmoMode::Move),
            Some(GizmoHandle::Move(GizmoAxis::X))
        );
        assert_eq!(
            hit_gizmo(&gizmo, egui::pos2(104.0, 100.0), GizmoMode::Move),
            None
        );
        assert_eq!(
            hit_gizmo(&gizmo, egui::pos2(100.0, -8.0), GizmoMode::Move),
            Some(GizmoHandle::Delete)
        );
    }

    #[test]
    fn segment_distance_clamps_to_the_endpoints() {
        let start = egui::pos2(0.0, 0.0);
        let end = egui::pos2(10.0, 0.0);
        assert!((distance_to_segment(egui::pos2(5.0, 3.0), start, end) - 3.0).abs() < 1e-5);
        assert!((distance_to_segment(egui::pos2(-4.0, 0.0), start, end) - 4.0).abs() < 1e-5);
    }

    #[test]
    fn move_preview_changes_only_the_active_axis() {
        let view = View::near([0.0; 3]);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let matrix = view.matrix(rect);
        let start = viewport::project_unclipped([0.0; 3], matrix, rect).unwrap();
        let axis_length = GIZMO_AXIS_PIXELS * view.units_per_pixel([0.0; 3], rect);
        let end = viewport::project_unclipped([axis_length, 0.0, 0.0], matrix, rect).unwrap();
        let direction = (end - start).normalized();
        let original = Transform::new([0.0; 3]);
        let mut drag = ObjectDrag {
            id: 0,
            revision: 0,
            mode: GizmoMode::Move,
            axis: GizmoAxis::X,
            start_pointer: start,
            viewport: rect,
            start_transform: original,
            preview: original,
            active: true,
            last_angle: 0.0,
            angle_delta: 0.0,
        };
        update_move_preview(&mut drag, &view, matrix, rect, start + direction * 40.0);
        assert!(drag.preview.position[0] > 0.0);
        assert_eq!(drag.preview.position[1], 0.0);
        assert_eq!(drag.preview.position[2], 0.0);
    }

    #[test]
    fn rotate_preview_changes_only_the_active_axis() {
        let view = View::near([0.0; 3]);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let matrix = view.matrix(rect);
        let center = viewport::project_unclipped([0.0; 3], matrix, rect).unwrap();
        let original = Transform::new([0.0; 3]);
        let mut drag = ObjectDrag {
            id: 0,
            revision: 0,
            mode: GizmoMode::Rotate,
            axis: GizmoAxis::Y,
            start_pointer: center + egui::vec2(80.0, 0.0),
            viewport: rect,
            start_transform: original,
            preview: original,
            active: true,
            last_angle: 0.0,
            angle_delta: 0.0,
        };
        update_rotate_preview(
            &mut drag,
            &view,
            matrix,
            rect,
            center + egui::vec2(0.0, 80.0),
        );
        assert!(drag.preview.rotation_degrees[1].abs() > 1.0);
        assert_eq!(drag.preview.rotation_degrees[0], 0.0);
        assert_eq!(drag.preview.rotation_degrees[2], 0.0);
    }
}
