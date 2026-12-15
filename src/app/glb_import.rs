use super::{Editor, coordinate_fields, parse_fields};
use crate::{
    document::Document,
    object_import::{self, Bindings, Prepared},
    objects::{MeshKey, Transform},
    theme::Palette,
    viewport::{DrawInstance, Preview},
};
use anyhow::{Context as _, Result};
use eframe::{
    egui::{self, RichText},
    glow,
};
use glam::Mat3;
use std::{f32::consts::TAU, sync::Arc};

#[derive(Default)]
pub(super) struct GlbImportDialog {
    requested: bool,
    draft: Option<ImportDraft>,
    retired_preview: Option<Arc<Preview>>,
}

impl GlbImportDialog {
    pub(super) fn request_open(&mut self) {
        self.requested = true;
    }

    pub(super) fn is_open(&self) -> bool {
        self.requested || self.draft.is_some()
    }

    #[cfg(test)]
    pub(super) fn open_fixture(&mut self) {
        let prepared = Arc::new(
            object_import::Prepared::new(&object_import::tests::fixture(|_, _| {}))
                .expect("test GLB"),
        );
        self.draft = Some(ImportDraft {
            document_id: "test".into(),
            revision: 0,
            summary: prepared.model.summary(),
            plan: prepared
                .model
                .split_plan(&Bindings::default(), Default::default()),
            prepared,
            bindings: Bindings::default(),
            position: ["0".into(), "0".into(), "0".into()],
            rotation: ["0".into(), "0".into(), "0".into()],
            preview: None,
            preview_dirty: false,
            preview_error: None,
            error: None,
        });
    }

    pub(super) fn clear_draft(&mut self, gl: &glow::Context) {
        if let Some(preview) = self.draft.take().and_then(|draft| draft.preview) {
            preview.destroy(gl);
        }
    }

    pub(super) fn destroy_retired_preview(&mut self, gl: &glow::Context) {
        if let Some(preview) = self.retired_preview.take() {
            preview.destroy(gl);
        }
    }

    pub(super) fn destroy_previews(&self, gl: &glow::Context) {
        for preview in self
            .retired_preview
            .iter()
            .chain(self.draft.iter().filter_map(|draft| draft.preview.as_ref()))
        {
            preview.destroy(gl);
        }
    }
}

const IMPORT_PREVIEW_TAG: u32 = u32::from_le_bytes(*b"PRVW");

struct ImportDraft {
    document_id: String,
    revision: u64,
    prepared: Arc<Prepared>,
    summary: object_import::ImportSummary,
    plan: Result<object_import::SplitPlan>,
    bindings: Bindings,
    position: [String; 3],
    rotation: [String; 3],
    preview: Option<Arc<Preview>>,
    preview_dirty: bool,
    preview_error: Option<String>,
    error: Option<String>,
}

impl Editor {
    pub(super) fn import_object_dialog(
        &mut self,
        ctx: &egui::Context,
        gl: Option<&glow::Context>,
        palette: Palette,
    ) {
        let Some(gl) = gl else { return };
        if std::mem::take(&mut self.glb_import.requested)
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("glTF binary", &["glb"])
                .pick_file()
        {
            let outcome = (|| {
                let prepared = Arc::new(Prepared::from_path(&path)?);
                let guard = self.document.lock().expect("editor state");
                let document = guard.as_ref().context("Open a track first")?;
                let document_id = Document::context(Some(document)).document_id.unwrap();
                let transform = document.selected_object().map_or_else(
                    || Transform::new(self.view.target(70.0)),
                    |object| object.transform,
                );
                Ok(ImportDraft {
                    document_id,
                    revision: document.revision(),
                    summary: prepared.model.summary(),
                    plan: prepared
                        .model
                        .split_plan(&Bindings::new(), Default::default()),
                    prepared,
                    bindings: Bindings::new(),
                    position: transform.position.map(|axis| axis.to_string()),
                    rotation: transform.rotation_degrees.map(|axis| axis.to_string()),
                    preview: None,
                    preview_dirty: true,
                    preview_error: None,
                    error: None,
                })
            })();
            match outcome {
                Ok(draft) => self.glb_import.draft = Some(draft),
                Err(error) => self.report(Err(error)),
            }
        }
        let Some(mut draft) = self.glb_import.draft.take() else {
            return;
        };
        let mut diagnostics = Vec::new();
        let bindings = {
            let guard = self.document.lock().expect("editor state");
            let result = (|| {
                let document = guard.as_ref().context("Open a track first")?;
                document.check_revision(&draft.document_id, draft.revision)?;
                if draft.preview_dirty {
                    if let Some(previous) = draft.preview.take() {
                        previous.destroy(gl);
                    }
                    let candidate =
                        document.preview_import(&draft.prepared, &draft.bindings, *b"PRVW")?;
                    let preview = self
                        .render_track
                        .as_ref()
                        .context("Track viewport is unavailable")?
                        .preview(gl, document.imports(), Some(&candidate), None, &[], None)?;
                    if let Err(error) = preview.sync_textures(gl, document.replacements()) {
                        preview.destroy(gl);
                        return Err(error);
                    }
                    draft.preview = Some(Arc::new(preview));
                }
                Ok::<_, anyhow::Error>(
                    [document.import_bindings(), document.mask_import_bindings()]
                        .map(|names| names.into_iter().map(str::to_owned).collect::<Vec<_>>()),
                )
            })();
            if draft.preview_dirty {
                draft.preview_error = result.as_ref().err().map(|error| format!("{error:#}"));
                draft.preview_dirty = false;
            }
            match result {
                Ok(bindings) => bindings,
                Err(error) => {
                    if draft.preview_error.is_none() {
                        diagnostics.push(format!("{error:#}"));
                    }
                    [Vec::new(), Vec::new()]
                }
            }
        };
        diagnostics.extend(draft.preview_error.iter().cloned());
        if let Err(error) = &draft.plan {
            diagnostics.push(error.to_string());
        }
        let mut commit = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("import-static-object")).show(ctx, |ui| {
            ui.set_width(500.0);
            ui.heading("Import static object");
            egui::ScrollArea::vertical()
                .id_salt("import-object-content")
                .max_height((ctx.content_rect().height() - 105.0).max(160.0))
                .show(ui, |ui| {
                    ui.label(&draft.prepared.model.name);
                    let extent = draft.prepared.model.max - draft.prepared.model.min;
                    ui.label(format!(
                        "{:.2} × {:.2} × {:.2} m · Pivot [0, 0, 0]",
                        extent.x, extent.y, extent.z
                    ));
                    let summary = &draft.summary;
                    ui.label(summary.coordinate_conversion);
                    ui.label("Node transforms baked");
                    if draft.prepared.image_windows > 0 {
                        ui.label(format!("{:.1} MiB of image mips in {} decode window(s)",
                            draft.prepared.mip_bytes as f64 / 1048576.0, draft.prepared.image_windows));
                    }
                    ui.label(format!("Bounds {:?} to {:?}", summary.bounds.min, summary.bounds.max));
                    ui.label(format!("{} vertices · {} triangles · {} parts · {} materials",
                        summary.vertex_count, summary.triangle_count, summary.part_count,
                        draft.prepared.model.materials.len()));
                    if let Ok(plan) = &draft.plan
                        && plan.groups.len() > 1
                    {
                        ui.collapsing(format!("{} assets · {}", plan.groups.len(), plan.reasons.join(", ")), |ui| {
                            for (index, group) in plan.groups.iter().enumerate() {
                                ui.label(format!("Asset {} · Bounds {:?} to {:?} · {} vertices · {} triangles · {} parts · Materials {:?} · {} textures",
                                    index + 1, group.bounds.min, group.bounds.max, group.vertex_count, group.triangle_count,
                                    group.part_count, group.materials, group.texture_count()));
                            }
                        });
                    }
                    let (response, painter) =
                        ui.allocate_painter(egui::vec2(500.0, 150.0), egui::Sense::hover());
                    painter.rect_filled(response.rect, 4.0, palette.recessed);
                    if let Some(preview) = &draft.preview {
                        let spin = (ui.input(|input| input.time) as f32 * 0.65) % TAU;
                        let key = MeshKey::Scn(IMPORT_PREVIEW_TAG);
                        if let Some((matrix, model)) =
                            preview.frame(key, response.rect, Mat3::from_rotation_y(spin))
                        {
                            preview.paint(
                                &painter,
                                response.rect,
                                matrix,
                                vec![DrawInstance::unselected(key, model)],
                                palette.accent,
                            );
                            ui.ctx().request_repaint();
                        }
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("import-materials")
                        .max_height(150.0)
                        .show(ui, |ui| {
                            for (&slot, material) in &draft.prepared.model.materials {
                                ui.horizontal(|ui| {
                                    let mode = match material.alpha_mode {
                                        object_import::AlphaMode::Opaque => "OPAQUE",
                                        object_import::AlphaMode::Mask => "MASK",
                                        object_import::AlphaMode::Blend => "BLEND",
                                    };
                                    ui.label(format!("{} · {mode}", material.name));
                                    let bindings = &bindings[usize::from(material.alpha_mode != object_import::AlphaMode::Opaque)];
                                    let default = if material.image.is_some() {
                                        "Embedded image"
                                    } else {
                                        "Base color"
                                    };
                                    let can_bind = !material.requires_baked_factor() && draft
                                        .prepared
                                        .model
                                        .parts
                                        .iter()
                                        .filter(|p| p.material == slot)
                                        .all(|p| p.has_uv);
                                    ui.add_enabled_ui(can_bind && !bindings.is_empty(), |ui| {
                                        let mut chosen = draft.bindings.get(&slot).cloned();
                                        egui::ComboBox::from_id_salt(("import-material", slot))
                                            .selected_text(chosen.as_deref().unwrap_or(default))
                                            .show_ui(ui, |ui| {
                                                ui.selectable_value(&mut chosen, None, default);
                                                for name in bindings {
                                                    ui.selectable_value(
                                                        &mut chosen,
                                                        Some(name.clone()),
                                                        name,
                                                    );
                                                }
                                            });
                                        if chosen.as_ref() != draft.bindings.get(&slot) {
                                            if let Some(name) = chosen {
                                                draft.bindings.insert(slot, name);
                                            } else {
                                                draft.bindings.remove(&slot);
                                            }
                                            draft.plan = draft.prepared.model.split_plan(&draft.bindings, Default::default());
                                            draft.preview_dirty = true;
                                            draft.error = None;
                                            ui.ctx().request_repaint();
                                        }
                                    });
                                });
                            }
                            for diagnostic in &draft.prepared.model.diagnostics {
                                ui.label(RichText::new(&diagnostic.message).color(palette.warning));
                            }
                        });
                    ui.label("Position · Game-space XYZ");
                    coordinate_fields(ui, "import-object-position", &mut draft.position);
                    ui.label("Rotation · World axes in degrees");
                    coordinate_fields(ui, "import-object-rotation", &mut draft.rotation);
                    for error in diagnostics.iter().chain(draft.error.iter()) {
                        ui.label(RichText::new(error).color(palette.danger));
                    }
                });
            ui.horizontal(|ui| {
                commit = ui
                    .add_enabled(
                        diagnostics.is_empty() && draft.preview.is_some() && !draft.preview_dirty,
                        egui::Button::new("Import and place"),
                    )
                    .clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        cancel |= modal.should_close();
        if commit {
            let result: Result<()> = (|| {
                let position = parse_fields(&draft.position)?;
                let rotation = parse_fields(&draft.rotation)?;
                let shared = self.document.clone();
                let mut guard = shared.lock().expect("editor state");
                let document = guard.as_mut().context("Open a track first")?;
                let (_, ids, _) = document.import_object_groups(
                    (&draft.document_id, draft.revision),
                    &draft.prepared,
                    &draft.bindings,
                    Default::default(),
                    Transform {
                        position,
                        rotation_degrees: rotation,
                    },
                    &|| Ok(()),
                )?;
                self.select_object(document, Some(ids[0]));
                Ok(())
            })();
            match result {
                Ok(()) => {
                    self.object_filter.clear();
                    self.reveal_selection = true;
                    self.report(Ok("Object imported · Use Stage track to export".into()));
                    cancel = true;
                    ctx.request_repaint();
                }
                Err(error) => draft.error = Some(format!("{error:#}")),
            }
        }
        if cancel {
            self.glb_import.retired_preview = draft.preview;
        } else {
            self.glb_import.draft = Some(draft);
        }
    }
}
