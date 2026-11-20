use crate::{
    document::{Document, ObjectEdit, Position},
    import::Alps,
    mcp::{Endpoint, SharedDocument},
    objects::{MeshKey, Transform},
    viewport::{self, Preview, View},
};
use anyhow::{Context as _, Result};
use eframe::{
    egui::{self, Color32, RichText},
    glow,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const ACCENT: Color32 = Color32::from_rgb(110, 224, 205);
const MUTED: Color32 = Color32::from_rgb(151, 165, 174);

pub fn run(installation: Option<PathBuf>) -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1250.0, 800.0])
            .with_min_inner_size([750.0, 480.0]),
        depth_buffer: 24,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Porsche Track Editor",
        options,
        Box::new(move |creation| {
            let mut editor = Editor::new(creation);
            if let Some(path) = installation {
                editor.open(&path, creation.gl.as_deref());
            }
            Ok(Box::new(editor))
        }),
    )
    .map_err(|error| anyhow::anyhow!("Cannot open the desktop editor: {error}"))
}

struct Draft {
    revision: u64,
    position: Position,
    fields: [String; 3],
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

struct Editor {
    document: SharedDocument,
    preview: Option<Arc<Preview>>,
    view: View,
    draft: Option<Draft>,
    objects_tab: bool,
    selected_object: Option<usize>,
    object_draft: Option<ObjectDraft>,
    object_filter: String,
    mcp: Option<Endpoint>,
    status: String,
    error: bool,
}

impl Editor {
    fn new(creation: &eframe::CreationContext<'_>) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::from_rgb(22, 28, 34);
        visuals.window_fill = visuals.panel_fill;
        visuals.extreme_bg_color = Color32::from_rgb(15, 20, 25);
        visuals.selection.bg_fill = Color32::from_rgb(31, 72, 71);
        visuals.hyperlink_color = ACCENT;
        creation.egui_ctx.set_visuals(visuals);
        Self {
            document: Default::default(),
            preview: None,
            view: View::near([0.0; 3]),
            draft: None,
            objects_tab: false,
            selected_object: None,
            object_draft: None,
            object_filter: String::new(),
            mcp: None,
            status: String::new(),
            error: false,
        }
    }

    fn report(&mut self, result: Result<String>) {
        self.error = result.is_err();
        self.status = result.unwrap_or_else(|error| format!("{error:#}"));
    }

    fn open(&mut self, path: &Path, gl: Option<&glow::Context>) {
        let outcome = (|| {
            let gl = gl.context("OpenGL is required for the track viewport")?;
            let track = Alps::load(path)?;
            let mut document = Document::new(track.root, track.camera_bytes, &track.scene)?;
            document.load_objects(track.objects, track.object_scene, track.track_geometry);
            let preview = Arc::new(Preview::new(
                gl,
                &track.geometry,
                &track.materials,
                &track.textures,
            )?);
            self.view = View::near(document.cameras[0].position);
            let count = document.cameras.len();
            let objects = document.objects().count();
            if let Some(previous) = self.preview.replace(preview) {
                previous.destroy(gl);
            }
            *self.document.lock().expect("editor state") = Some(document);
            self.draft = None;
            self.selected_object = None;
            self.object_draft = None;
            self.object_filter.clear();
            Ok(format!("Opened Alps · {count} cameras · {objects} objects"))
        })();
        self.report(outcome);
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Porsche Track Editor").size(20.0).strong());
            ui.add_space(12.0);
            if ui.button("Open installation…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Select the game installation")
                    .pick_folder()
            {
                self.open(&path, frame.gl().map(Arc::as_ref));
            }
            let (open, undo, redo) = self
                .document
                .lock()
                .expect("editor state")
                .as_ref()
                .map_or((false, false, false), |document| {
                    (true, document.can_undo(), document.can_redo())
                });
            let undo_clicked = ui.add_enabled(undo, egui::Button::new("Undo")).clicked();
            let redo_clicked = ui.add_enabled(redo, egui::Button::new("Redo")).clicked();
            if undo_clicked || redo_clicked {
                let mut document = self.document.lock().expect("editor state");
                if let Some(document) = document.as_mut() {
                    if undo_clicked {
                        document.undo();
                    } else {
                        document.redo();
                    }
                }
                self.draft = None;
                self.object_draft = None;
            }
            let mut export: Option<fn(&Document, &Path) -> Result<PathBuf>> = None;
            let has_object_scene = self
                .document
                .lock()
                .expect("editor state")
                .as_ref()
                .is_some_and(Document::has_object_scene);
            ui.add_enabled_ui(open, |ui| {
                ui.menu_button("Export…", |ui| {
                    for (label, available, action) in [
                        (
                            "Camera scene (.scn)",
                            true,
                            Document::export as fn(&Document, &Path) -> Result<PathBuf>,
                        ),
                        (
                            "Object scene (.scn)",
                            has_object_scene,
                            Document::export_object_scene,
                        ),
                        (
                            "Track geometry (.crp)",
                            true,
                            Document::export_track_geometry,
                        ),
                    ] {
                        if ui
                            .add_enabled(available, egui::Button::new(label))
                            .clicked()
                        {
                            export = Some(action);
                            ui.close();
                        }
                    }
                });
            });
            if let Some(export) = export
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Select the export staging folder")
                    .pick_folder()
            {
                let result = self
                    .document
                    .lock()
                    .expect("editor state")
                    .as_ref()
                    .context("Open a track first")
                    .and_then(|document| export(document, &path))
                    .map(|path| format!("Exported {}", path.display()));
                self.report(result);
            }
        });
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let document = self.document.clone();
        let mut state = document.lock().expect("editor state");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.objects_tab, false, "Cameras");
            ui.selectable_value(&mut self.objects_tab, true, "Objects");
        });
        ui.add_space(8.0);
        if let Some(document) = state.as_mut() {
            if self.objects_tab {
                self.object_inspector(ui, document);
            } else {
                self.camera_inspector(ui, document);
            }
        } else {
            ui.label(RichText::new("Open an installation to load Alps.").color(MUTED));
        }
        drop(state);
        ui.add_space(14.0);
        ui.separator();
        ui.add_space(10.0);
        ui.heading("MCP");
        if self.mcp.is_some() {
            if ui.button("Disable server").clicked() {
                self.mcp = None;
            }
        } else if ui.button("Enable server").clicked() {
            match Endpoint::start(self.document.clone(), ui.ctx().clone()) {
                Ok(endpoint) => self.mcp = Some(endpoint),
                Err(error) => self.report(Err(error)),
            }
        }
        if let Some(endpoint) = &self.mcp {
            ui.label(RichText::new(&endpoint.url).monospace().color(ACCENT));
            if ui.button("Copy endpoint").clicked() {
                ui.ctx().copy_text(endpoint.url.clone());
            }
            if ui.button("Copy bearer token").clicked() {
                ui.ctx().copy_text(endpoint.token.clone());
            }
        }
    }

    fn select_object(&mut self, id: usize) {
        if self.selected_object != Some(id) {
            self.selected_object = Some(id);
            self.object_draft = None;
        }
    }

    fn object_inspector(&mut self, ui: &mut egui::Ui, document: &mut Document) {
        ui.add(
            egui::TextEdit::singleline(&mut self.object_filter).hint_text("Filter by name or ID"),
        );
        let filter = self.object_filter.to_lowercase();
        let visible: Vec<_> = document
            .objects()
            .filter(|object| {
                filter.is_empty()
                    || object.name.to_lowercase().contains(&filter)
                    || object.id.to_string().contains(&filter)
            })
            .collect();
        egui::ScrollArea::vertical()
            .id_salt("object-list")
            .max_height(170.0)
            .show_rows(
                ui,
                ui.spacing().interact_size.y,
                visible.len(),
                |ui, rows| {
                    for object in &visible[rows] {
                        let source = match object.source {
                            MeshKey::Scn(_) => "SCN",
                            MeshKey::Crp(_) => "CRP",
                        };
                        let response = ui
                            .add(
                                egui::Button::selectable(
                                    self.selected_object == Some(object.id),
                                    format!("{} · {} · {}", object.id, source, object.name),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&object.name);
                        if response.clicked() {
                            self.select_object(object.id);
                        }
                        if response.double_clicked() {
                            self.view.focus(object.transform.position);
                        }
                    }
                },
            );
        ui.separator();
        let Some(object) = self.selected_object.and_then(|id| document.object(id)) else {
            self.object_draft = None;
            ui.label(
                RichText::new("Select an object in the list or near its pivot in the viewport.")
                    .color(MUTED),
            );
            return;
        };
        let id = object.id;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&object.name).strong());
            if ui.small_button("Focus").clicked() {
                self.view.focus(object.transform.position);
            }
        });
        let revision = document.revision();
        let draft = self
            .object_draft
            .get_or_insert_with(|| ObjectDraft::new(revision, object.transform));
        if draft.revision != revision && draft.pristine() {
            *draft = ObjectDraft::new(revision, object.transform);
        }
        let current = draft.revision == revision;
        ui.label(RichText::new("Position · game coordinates").color(MUTED));
        object_fields(ui, "object-position", &mut draft.position);
        let move_clicked = ui
            .add_enabled(current, egui::Button::new("Apply position"))
            .clicked();
        ui.label(RichText::new("World-axis rotation · degrees from import").color(MUTED));
        object_fields(ui, "object-rotation", &mut draft.rotation);
        let rotate_clicked = ui
            .add_enabled(current, egui::Button::new("Apply rotation"))
            .clicked();
        let delete_clicked = ui
            .add_enabled(current, egui::Button::new("Delete object"))
            .clicked();
        if !current {
            ui.label(
                RichText::new("The scene changed. Refresh the object before applying.")
                    .color(ACCENT),
            );
            if ui.button("Refresh").clicked() {
                self.object_draft = None;
            }
            return;
        }
        let edit = if move_clicked {
            parse_fields(&draft.position).map(ObjectEdit::Move)
        } else if rotate_clicked {
            parse_fields(&draft.rotation).map(ObjectEdit::Rotate)
        } else if delete_clicked {
            Ok(ObjectEdit::Delete)
        } else {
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

    fn camera_inspector(&mut self, ui: &mut egui::Ui, document: &mut Document) {
        egui::ScrollArea::vertical()
            .id_salt("camera-list")
            .max_height(175.0)
            .show(ui, |ui| {
                for camera in &document.cameras {
                    let response = ui.selectable_label(
                        document.selected == Some(camera.id),
                        format!("{:02}    {}", camera.id + 1, camera.name),
                    );
                    if response.clicked() {
                        document.selected = Some(camera.id);
                        self.draft = None;
                    }
                    if response.double_clicked() {
                        self.view.focus(camera.position);
                    }
                }
            });
        ui.separator();
        let Some(camera) = document.selected_camera() else {
            ui.label(RichText::new("Select a camera in the list or viewport.").color(MUTED));
            return;
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(&camera.name).strong());
            if ui.small_button("Focus").clicked() {
                self.view.focus(camera.position);
            }
        });
        ui.label(RichText::new("Position · game coordinates").color(MUTED));
        let revision = document.revision();
        let draft = self.draft.get_or_insert_with(|| Draft {
            revision,
            position: camera.position,
            fields: camera.position.map(|axis| axis.to_string()),
        });
        let is_stale = draft.revision != revision;
        let is_pristine = draft.fields == draft.position.map(|axis| axis.to_string());
        if is_stale && is_pristine {
            draft.revision = revision;
            draft.position = camera.position;
            draft.fields = camera.position.map(|axis| axis.to_string());
        }
        egui::Grid::new("position-fields").show(ui, |ui| {
            for (axis, field) in ["X", "Y", "Z"].into_iter().zip(&mut draft.fields) {
                ui.monospace(axis);
                ui.add_sized(
                    [158.0, 22.0],
                    egui::TextEdit::singleline(field).id_salt(axis),
                );
                ui.end_row();
            }
        });
        let stale_draft = draft.revision != revision;
        if stale_draft {
            ui.label(
                RichText::new("The scene changed. Refresh the coordinates before applying.")
                    .color(ACCENT),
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

    fn viewport(&mut self, ui: &mut egui::Ui) {
        let (response, painter) =
            ui.allocate_painter(ui.available_size(), egui::Sense::click_and_drag());
        let rect = response.rect;
        painter.rect_filled(rect, 4.0, Color32::from_rgb(13, 19, 25));
        let Some(preview) = &self.preview else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Open a game installation to get started",
                egui::FontId::proportional(16.0),
                MUTED,
            );
            return;
        };
        self.view.navigate(&response);
        let matrix = self.view.matrix(rect);
        let shared = self.document.clone();
        let mut document = shared.lock().expect("editor state");
        let Some(document) = document.as_mut() else {
            return;
        };
        preview.paint(
            &painter,
            rect,
            matrix,
            document
                .objects()
                .map(|object| (object.source, object.model()))
                .collect(),
        );
        if self.objects_tab {
            let pointer = response.hover_pos();
            let mut nearest = None;
            let mut distance = 14.0;
            for object in document.objects() {
                let Some(point) = viewport::project(object.transform.position, matrix, rect) else {
                    continue;
                };
                if self.selected_object == Some(object.id) {
                    painter.circle_stroke(point, 8.0, (2.0, ACCENT));
                }
                if let Some(pointer) = pointer {
                    let candidate = point.distance(pointer);
                    if candidate < distance {
                        distance = candidate;
                        nearest = Some((object.id, point, &object.name));
                    }
                }
            }
            if let Some((id, point, name)) = nearest {
                painter.circle_filled(point, 4.0, ACCENT);
                painter.text(
                    point + egui::vec2(10.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    name,
                    egui::FontId::proportional(13.0),
                    Color32::WHITE,
                );
                if response.clicked() {
                    self.select_object(id);
                    ui.ctx().request_repaint();
                }
            }
            return;
        }
        let pointer = response
            .interact_pointer_pos()
            .filter(|_| response.clicked());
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
                    ACCENT
                } else {
                    Color32::from_rgb(111, 180, 211)
                },
            );
            painter.circle_stroke(
                point,
                if selected { 8.0 } else { 5.0 },
                (1.5, Color32::from_rgb(22, 32, 41)),
            );
            if selected {
                let label = egui::Rect::from_min_size(
                    point + egui::vec2(12.0, -12.0),
                    egui::vec2(75.0, 24.0),
                );
                painter.rect_filled(label, 4.0, Color32::from_rgb(22, 31, 38));
                painter.text(
                    label.center(),
                    egui::Align2::CENTER_CENTER,
                    &camera.name,
                    egui::FontId::monospace(12.0),
                    ACCENT,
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
            document.select(id);
            self.draft = None;
            ui.ctx().request_repaint();
        }
        let help = egui::Rect::from_min_size(
            rect.left_bottom() + egui::vec2(12.0, -39.0),
            egui::vec2(317.0, 26.0),
        );
        painter.rect_filled(help, 4.0, Color32::from_rgb(22, 31, 38));
        painter.text(
            help.center(),
            egui::Align2::CENTER_CENTER,
            "Right drag orbit   Middle drag pan   Wheel zoom",
            egui::FontId::proportional(12.0),
            MUTED,
        );
    }
}

fn object_fields(ui: &mut egui::Ui, id: &str, fields: &mut [String; 3]) {
    egui::Grid::new(id).show(ui, |ui| {
        for (axis, field) in ["X", "Y", "Z"].into_iter().zip(fields) {
            ui.monospace(axis);
            ui.add_sized(
                [158.0, 22.0],
                egui::TextEdit::singleline(field).id_salt((id, axis)),
            );
            ui.end_row();
        }
    });
}

impl eframe::App for Editor {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        egui::Panel::top("toolbar").show_inside(ui, |ui| self.toolbar(ui, frame));
        egui::Panel::bottom("status").show_inside(ui, |ui| {
            ui.label(RichText::new(&self.status).color(if self.error {
                Color32::LIGHT_RED
            } else {
                MUTED
            }));
            if let Some(preview) = &self.preview
                && !preview.missing_textures.is_empty()
            {
                ui.label(
                    RichText::new(format!(
                        "Unresolved Alps textures ({}). Affected surfaces use shading.",
                        preview.missing_textures.len()
                    ))
                    .color(Color32::LIGHT_YELLOW),
                )
                .on_hover_ui(|ui| {
                    let names = preview
                        .missing_textures
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>();
                    ui.label(format!("Missing from alps.fsh: {}", names.join(", ")));
                });
            }
        });
        egui::Panel::left("inspector")
            .exact_size(247.0)
            .resizable(false)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.inspector(ui))
            });
        egui::CentralPanel::default().show_inside(ui, |ui| self.viewport(ui));
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        if let (Some(preview), Some(gl)) = (&self.preview, gl) {
            preview.destroy(gl);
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
