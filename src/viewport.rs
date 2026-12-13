use crate::{
    import::{SurfaceMaterial, SurfaceTexture},
    object_import::AlphaMode,
    objects::MeshKey,
    textures::{Replacements, TexturePixels},
};
use anyhow::{Result, anyhow, ensure};
use bytemuck::{Pod, Zeroable};
use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};
use glam::{Mat3, Mat4, Vec3, camera::rh};
use nfs_assets::{texture::TextureImage, track::ArticleMeshes};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    mem::{offset_of, size_of},
    sync::{Arc, Mutex},
};

pub mod mcp_image;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
    uv: [f32; 2],
}

struct Batch {
    surface: Option<SurfaceTexture>,
    blend_center: Option<Vec3>,
    count: i32,
    offset: i32,
}

#[derive(Default)]
struct Geometry {
    vertices: Vec<Vertex>,
    indices: BTreeMap<Option<SurfaceTexture>, Vec<u32>>,
    transparent: Vec<(SurfaceTexture, Vec<u32>, Vec3)>,
    missing: BTreeSet<String>,
}

pub struct DrawInstance {
    pub mesh: MeshKey,
    pub model: Mat4,
    pub selected: bool,
}

impl DrawInstance {
    pub fn unselected(mesh: MeshKey, model: Mat4) -> Self {
        Self {
            mesh,
            model,
            selected: false,
        }
    }
}

// OpenGL NDC grows with distance. Stable ordering preserves equal-depth
// source runs, including adjacent duplicate materials and split assets.
fn sort_transparent<T, U>(draws: &mut [(f32, T, U)]) {
    draws.sort_by(|a, b| b.0.total_cmp(&a.0));
}

fn accent_array(accent: egui::Color32) -> [f32; 3] {
    let [red, green, blue, _] = accent.to_array();
    [red, green, blue].map(|channel| f32::from(channel) / 255.0)
}

/// Frames `triangles` from a repeatable three-quarter view inside `rect`.
///
/// The returned model matrix applies `rotation`, so callers can spin a dialog
/// preview without moving the camera.
fn frame_triangles(
    triangles: &[[Vec3; 3]],
    rect: egui::Rect,
    rotation: Mat3,
) -> Option<(Mat4, Mat4)> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for triangle in triangles {
        for point in triangle {
            if !point.is_finite() {
                return None;
            }
            let point = rotation * *point;
            min = min.min(point);
            max = max.max(point);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    let center = (min + max) * 0.5;
    let radius = ((max - min).length() * 0.5).max(0.1);
    let fov = 40_f32.to_radians();
    let distance = radius / (fov * 0.5).tan() * 1.35;
    let eye = center + Vec3::new(0.7, 0.45, 0.9).normalize() * distance;
    let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
    let view_projection = rh::proj::opengl::perspective(
        fov,
        aspect,
        (radius * 0.02).max(0.01),
        distance + radius * 20.0,
    ) * rh::view::look_to_mat4(eye, (center - eye).normalize(), Vec3::Y);
    Some((view_projection, Mat4::from_mat3(rotation)))
}

pub struct Preview {
    program: glow::Program,
    vao: glow::VertexArray,
    vertices: glow::Buffer,
    indices: glow::Buffer,
    meshes: HashMap<MeshKey, Vec<Batch>>,
    triangles: HashMap<MeshKey, Vec<[Vec3; 3]>>,
    textures: HashMap<usize, (glow::Texture, bool, usize)>,
    replacements: Mutex<HashMap<usize, (Arc<TexturePixels>, glow::Texture)>>,
    view_projection: glow::UniformLocation,
    model: glow::UniformLocation,
    normal_transform: glow::UniformLocation,
    texture_mode: glow::UniformLocation,
    selection_accent: glow::UniformLocation,
    selected_instance: glow::UniformLocation,
    pub missing_textures: BTreeSet<String>,
    #[cfg(test)]
    destroyed: std::sync::atomic::AtomicBool,
}

impl Preview {
    pub fn from_articles<'a>(
        gl: &glow::Context,
        articles: impl Iterator<Item = (MeshKey, &'a ArticleMeshes, bool)>,
        materials: &[SurfaceMaterial],
        texture: impl Fn(usize) -> &'a TextureImage,
    ) -> Result<Self> {
        let mut geometry = Geometry::default();
        let mut indices = Vec::new();
        let mut meshes = HashMap::new();
        let mut triangles = HashMap::new();
        for (key, article, vertex_tint) in articles {
            if meshes.contains_key(&key) {
                continue;
            }
            geometry.append(article, materials, vertex_tint)?;
            let mut batches = Vec::new();
            let mut picked = Vec::new();
            let solid = std::mem::take(&mut geometry.indices)
                .into_iter()
                .map(|(surface, indices)| (surface, indices, None));
            let transparent = std::mem::take(&mut geometry.transparent)
                .into_iter()
                .map(|(surface, indices, center)| (Some(surface), indices, Some(center)));
            for (surface, batch_indices, blend_center) in solid.chain(transparent) {
                for triangle in batch_indices.as_chunks::<3>().0 {
                    let vertex =
                        |index: u32| Vec3::from(geometry.vertices[index as usize].position);
                    picked.push([
                        vertex(triangle[0]),
                        vertex(triangle[1]),
                        vertex(triangle[2]),
                    ]);
                }
                batches.push(Batch {
                    surface,
                    blend_center,
                    count: i32::try_from(batch_indices.len())?,
                    offset: i32::try_from(indices.len() * size_of::<u32>())?,
                });
                indices.extend(batch_indices);
            }
            if !picked.is_empty() {
                triangles.insert(key, picked);
            }
            if !batches.is_empty() {
                meshes.insert(key, batches);
            }
        }
        ensure!(!indices.is_empty(), "The track has no drawable triangles");
        // This runs on the UI thread with the eframe OpenGL context current.
        let mut pending = PendingUpload::new(gl);
        unsafe {
            let program = create_program(gl)?;
            pending.program = Some(program);
            let view_projection = gl
                .get_uniform_location(program, "view_projection")
                .ok_or_else(|| anyhow!("Missing view projection uniform"))?;
            let texture_mode = gl
                .get_uniform_location(program, "texture_mode")
                .ok_or_else(|| anyhow!("Missing texture mode uniform"))?;
            let model = gl
                .get_uniform_location(program, "model")
                .ok_or_else(|| anyhow!("Missing model uniform"))?;
            let normal_transform = gl
                .get_uniform_location(program, "normal_transform")
                .ok_or_else(|| anyhow!("Missing normal transform uniform"))?;
            let selection_accent = gl
                .get_uniform_location(program, "selection_accent")
                .ok_or_else(|| anyhow!("Missing selection accent uniform"))?;
            let selected_instance = gl
                .get_uniform_location(program, "selected_instance")
                .ok_or_else(|| anyhow!("Missing selected instance uniform"))?;
            let vao = gl.create_vertex_array().map_err(|error| anyhow!(error))?;
            pending.vao = Some(vao);
            let vertex_buffer = gl.create_buffer().map_err(|error| anyhow!(error))?;
            pending.buffers[0] = Some(vertex_buffer);
            let index_buffer = gl.create_buffer().map_err(|error| anyhow!(error))?;
            pending.buffers[1] = Some(index_buffer);
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertex_buffer));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(&geometry.vertices),
                glow::STATIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index_buffer));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&indices),
                glow::STATIC_DRAW,
            );
            for (location, components, offset) in [
                (0, 3, offset_of!(Vertex, position)),
                (1, 3, offset_of!(Vertex, normal)),
                (2, 3, offset_of!(Vertex, color)),
                (3, 2, offset_of!(Vertex, uv)),
            ] {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(
                    location,
                    components,
                    glow::FLOAT,
                    false,
                    size_of::<Vertex>() as i32,
                    offset as i32,
                );
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let buffer_error = gl.get_error();
            ensure!(
                buffer_error == glow::NO_ERROR,
                "Cannot upload track geometry (OpenGL error {buffer_error:#x})"
            );

            for image in meshes
                .values()
                .flatten()
                .filter_map(|batch| batch.surface.map(|surface| surface.image))
            {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    pending.textures.entry(image)
                {
                    let original = texture(image);
                    entry.insert(upload_texture(
                        gl,
                        &original.name,
                        original.width,
                        original.height,
                        &original.mips,
                    )?);
                }
            }
            pending.program = None;
            pending.vao = None;
            pending.buffers = [None; 2];
            Ok(Self {
                program,
                vao,
                vertices: vertex_buffer,
                indices: index_buffer,
                meshes,
                triangles,
                textures: std::mem::take(&mut pending.textures)
                    .into_iter()
                    .map(|(index, handle)| {
                        let original = texture(index);
                        (index, (handle, original.has_alpha, original.mips.len()))
                    })
                    .collect(),
                replacements: Mutex::default(),
                view_projection,
                model,
                normal_transform,
                texture_mode,
                selection_accent,
                selected_instance,
                missing_textures: geometry.missing,
                #[cfg(test)]
                destroyed: std::sync::atomic::AtomicBool::new(false),
            })
        }
    }

    pub fn sync_textures(&self, gl: &glow::Context, edits: &Replacements) -> Result<()> {
        let mut uploaded = self.replacements.lock().expect("viewport textures");
        uploaded.retain(|index, (_, texture)| {
            let keep = edits.contains_key(index);
            if !keep {
                unsafe { gl.delete_texture(*texture) };
            }
            keep
        });
        for (&index, image) in edits {
            if uploaded
                .get(&index)
                .is_some_and(|(previous, _)| Arc::ptr_eq(previous, image))
            {
                continue;
            }
            let Some(&(_, _, levels)) = self.textures.get(&index) else {
                continue;
            };
            let handle = upload_texture(
                gl,
                &format!("FSH entry {index}"),
                image.width,
                image.height,
                &image.mips[..levels],
            )?;
            if let Some((_, previous)) = uploaded.insert(index, (image.clone(), handle)) {
                unsafe { gl.delete_texture(previous) };
            }
        }
        Ok(())
    }

    pub fn paint(
        self: &Arc<Self>,
        painter: &egui::Painter,
        rect: egui::Rect,
        view_projection: Mat4,
        instances: Vec<DrawInstance>,
        accent: egui::Color32,
    ) {
        let preview = self.clone();
        let accent = accent_array(accent);
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, painter| {
                let gl = painter.gl();
                preview.draw_instances(gl, view_projection, &instances, accent);
            })),
        });
    }

    /// Draws instances with the already-selected program, vertex array and
    /// framebuffer. The caller owns the viewport and color clear.
    fn draw_instances(
        &self,
        gl: &glow::Context,
        view_projection: Mat4,
        instances: &[DrawInstance],
        accent: [f32; 3],
    ) {
        let replacements = self.replacements.lock().expect("viewport textures");
        // egui_glow configures the viewport and clip, then restores its render state.
        unsafe {
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
            gl.depth_func(glow::LEQUAL);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(
                Some(&self.view_projection),
                false,
                &view_projection.to_cols_array(),
            );
            gl.uniform_3_f32_slice(Some(&self.selection_accent), &accent);
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            let bind_instance = |instance: &DrawInstance| {
                let model = instance.model;
                gl.uniform_1_i32(Some(&self.selected_instance), i32::from(instance.selected));
                gl.uniform_matrix_4_f32_slice(Some(&self.model), false, &model.to_cols_array());
                gl.uniform_matrix_4_f32_slice(
                    Some(&self.normal_transform),
                    false,
                    &model.inverse().transpose().to_cols_array(),
                );
            };
            let draw = |batch: &Batch| {
                let mode = if let Some(surface) = batch.surface {
                    let (texture, alpha) = replacements.get(&surface.image).map_or_else(
                        || {
                            let (handle, alpha, _) = self.textures[&surface.image];
                            (handle, alpha)
                        },
                        |(image, handle)| (*handle, image.has_alpha),
                    );
                    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                    for (axis, address) in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T]
                        .into_iter()
                        .zip(surface.address)
                    {
                        let wrap = match address {
                            0 => glow::CLAMP_TO_EDGE,
                            2 => glow::MIRRORED_REPEAT,
                            _ => glow::REPEAT,
                        };
                        gl.tex_parameter_i32(glow::TEXTURE_2D, axis, wrap as i32);
                    }
                    match surface.alpha_mode {
                        AlphaMode::Blend => 3,
                        AlphaMode::Mask if alpha => 2,
                        _ => 1,
                    }
                } else {
                    0
                };
                gl.uniform_1_i32(Some(&self.texture_mode), mode);
                gl.draw_elements(
                    glow::TRIANGLES,
                    batch.count,
                    glow::UNSIGNED_INT,
                    batch.offset,
                );
            };
            let mut transparent = Vec::new();
            for instance in instances {
                let Some(batches) = self.meshes.get(&instance.mesh) else {
                    continue;
                };
                bind_instance(instance);
                for batch in batches {
                    if let Some(center) = batch.blend_center {
                        let depth = (view_projection * instance.model).project_point3(center).z;
                        transparent.push((depth, instance, batch));
                    } else {
                        draw(batch);
                    }
                }
            }
            if !transparent.is_empty() {
                sort_transparent(&mut transparent);
                // Restore the blend parameters and face state too: the same
                // draw path is used by egui and isolated MCP framebuffers.
                let saved = [
                    glow::BLEND_SRC_RGB,
                    glow::BLEND_DST_RGB,
                    glow::BLEND_SRC_ALPHA,
                    glow::BLEND_DST_ALPHA,
                    glow::BLEND_EQUATION_RGB,
                    glow::BLEND_EQUATION_ALPHA,
                    glow::FRONT_FACE,
                    glow::CULL_FACE_MODE,
                ]
                .map(|name| gl.get_parameter_i32(name) as u32);
                let was_culling = glow::HasContext::is_enabled(gl, glow::CULL_FACE);
                gl.enable(glow::BLEND);
                gl.blend_equation(glow::FUNC_ADD);
                gl.blend_func_separate(
                    glow::SRC_ALPHA,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                );
                gl.depth_mask(false);
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::BACK);
                // article_parts has already converted CRP clockwise triangles
                // to CCW. Cull the reversed side of each double-sided pair.
                for (_, instance, batch) in transparent {
                    gl.front_face(if instance.model.determinant() < 0.0 {
                        glow::CW
                    } else {
                        glow::CCW
                    });
                    bind_instance(instance);
                    draw(batch);
                }
                gl.front_face(saved[6]);
                gl.cull_face(saved[7]);
                if !was_culling {
                    gl.disable(glow::CULL_FACE);
                }
                gl.blend_func_separate(saved[0], saved[1], saved[2], saved[3]);
                gl.blend_equation_separate(saved[4], saved[5]);
                gl.disable(glow::BLEND);
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_vertex_array(None);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
        }
    }

    pub fn frame(&self, key: MeshKey, rect: egui::Rect, rotation: Mat3) -> Option<(Mat4, Mat4)> {
        let triangles = self.triangles.get(&key)?;
        frame_triangles(triangles, rect, rotation)
    }

    /// Computes the repeatable isolated framing for one drawable mesh.
    pub fn frame_isolated(&self, key: MeshKey, size: u32) -> Option<(Mat4, Mat4)> {
        let triangles = self.triangles.get(&key)?;
        let rect =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size as f32, size as f32));
        frame_triangles(triangles, rect, Mat3::IDENTITY)
    }

    pub fn pick(
        &self,
        objects: impl IntoIterator<Item = (usize, MeshKey, Mat4)>,
        origin: Vec3,
        direction: Vec3,
    ) -> Option<usize> {
        let mut nearest: Option<(usize, f32)> = None;
        for (id, key, model) in objects {
            let Some(mesh) = self.triangles.get(&key) else {
                continue;
            };
            let Some(distance) = ray_mesh_distance(mesh, model, origin, direction) else {
                continue;
            };
            if nearest.is_none_or(|(_, best)| distance < best) {
                nearest = Some((id, distance));
            }
        }
        nearest.map(|(id, _)| id)
    }

    pub fn destroy(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vertices);
            gl.delete_buffer(self.indices);
            gl.delete_program(self.program);
            for &(texture, _, _) in self.textures.values() {
                gl.delete_texture(texture);
            }
            for (_, (_, texture)) in self.replacements.lock().expect("viewport textures").drain() {
                gl.delete_texture(texture);
            }
        }
    }

    /// Renders one drawable mesh alone into a neutral square framebuffer.
    ///
    /// The viewport, framebuffer, texture bindings and fixed-function state are
    /// restored before returning, including after an error.
    pub fn render_isolated(
        &self,
        gl: &glow::Context,
        key: MeshKey,
        size: u32,
    ) -> Result<CapturedFrame, IsolatedPreviewFailure> {
        let unavailable = |message: String| IsolatedPreviewFailure::Unavailable(message);
        mcp_image::checked_rgba_len(size, size)
            .map_err(|error| unavailable(format!("{error:#}")))?;
        if self.meshes.get(&key).is_none_or(Vec::is_empty) {
            return Err(IsolatedPreviewFailure::Undrawable);
        }
        let Some((view_projection, model)) = self.frame_isolated(key, size) else {
            return Err(IsolatedPreviewFailure::Undrawable);
        };
        let state = GlState::capture(gl);
        let result = self.render_isolated_frame(gl, key, model, view_projection, size);
        state.restore(gl);
        result
    }

    fn render_isolated_frame(
        &self,
        gl: &glow::Context,
        key: MeshKey,
        model: Mat4,
        view_projection: Mat4,
        size: u32,
    ) -> Result<CapturedFrame, IsolatedPreviewFailure> {
        let unavailable = |message: String| IsolatedPreviewFailure::Unavailable(message);
        let size_i32 = i32::try_from(size).map_err(|error| unavailable(error.to_string()))?;
        let mut framebuffer = None;
        let mut texture = None;
        let mut renderbuffer = None;
        let result = (|| {
            unsafe {
                let created = gl.create_framebuffer().map_err(|error| {
                    unavailable(format!("Cannot create an isolated framebuffer: {error}"))
                })?;
                framebuffer = Some(created);
                let created_texture = gl.create_texture().map_err(|error| {
                    unavailable(format!("Cannot create an isolated color texture: {error}"))
                })?;
                texture = Some(created_texture);
                let created_renderbuffer = gl.create_renderbuffer().map_err(|error| {
                    unavailable(format!("Cannot create an isolated depth buffer: {error}"))
                })?;
                renderbuffer = Some(created_renderbuffer);

                gl.bind_texture(glow::TEXTURE_2D, texture);
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    size_i32,
                    size_i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                for (parameter, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
                }
                gl.bind_renderbuffer(glow::RENDERBUFFER, renderbuffer);
                gl.renderbuffer_storage(
                    glow::RENDERBUFFER,
                    glow::DEPTH_COMPONENT24,
                    size_i32,
                    size_i32,
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer);
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    texture,
                    0,
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    renderbuffer,
                );
                let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
                if status != glow::FRAMEBUFFER_COMPLETE {
                    return Err(unavailable(format!(
                        "Isolated framebuffer is incomplete (status {status:#x})"
                    )));
                }
                gl.viewport(0, 0, size_i32, size_i32);
                gl.disable(glow::SCISSOR_TEST);
                gl.depth_mask(true);
                gl.clear_color(0.12, 0.13, 0.14, 1.0);
                gl.clear_depth(1.0);
                gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
                self.draw_instances(
                    gl,
                    view_projection,
                    &[DrawInstance::unselected(key, model)],
                    [0.45, 0.62, 0.72],
                );
            }

            let length = mcp_image::checked_rgba_len(size, size)
                .map_err(|error| unavailable(format!("{error:#}")))?;
            let mut pixels = vec![0; length];
            let alignment = unsafe { gl.get_parameter_i32(glow::PACK_ALIGNMENT) };
            let pack = unsafe { gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING) };
            let read = read_pixels_checked(
                || unsafe { gl.get_error() },
                || unsafe {
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
                    gl.read_pixels(
                        0,
                        0,
                        size_i32,
                        size_i32,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut pixels)),
                    );
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
                    if let Some(buffer) =
                        u32::try_from(pack).ok().and_then(std::num::NonZeroU32::new)
                    {
                        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(glow::NativeBuffer(buffer)));
                    }
                },
            );
            read.map_err(|failure| match failure {
                CaptureFailure::Unavailable(message) => {
                    IsolatedPreviewFailure::Unavailable(message)
                }
                CaptureFailure::Stale => IsolatedPreviewFailure::Stale,
                CaptureFailure::Busy(message) => IsolatedPreviewFailure::Busy(message),
            })?;
            Ok(CapturedFrame {
                width: size,
                height: size,
                pixels,
                row_order: mcp_image::RowOrder::BottomUp,
            })
        })();

        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            gl.bind_texture(glow::TEXTURE_2D, None);
            if let Some(renderbuffer) = renderbuffer {
                gl.delete_renderbuffer(renderbuffer);
            }
            if let Some(texture) = texture {
                gl.delete_texture(texture);
            }
            if let Some(framebuffer) = framebuffer {
                gl.delete_framebuffer(framebuffer);
            }
        }
        result
    }
}

/// Why an isolated model frame could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsolatedPreviewFailure {
    Stale,
    Busy(String),
    Undrawable,
    Unavailable(String),
}

impl std::fmt::Display for IsolatedPreviewFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale => formatter.write_str("The document changed before the model was framed"),
            Self::Busy(message) => formatter.write_str(message),
            Self::Undrawable => formatter.write_str("The mesh has no drawable triangles"),
            Self::Unavailable(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for IsolatedPreviewFailure {}

/// One state mutation used to put OpenGL back the way the isolated preview
/// found it.
#[derive(Clone, Debug, PartialEq)]
enum GlStateOp {
    BindFramebuffer {
        target: u32,
        framebuffer: Option<u32>,
    },
    BindRenderbuffer(Option<u32>),
    Viewport([i32; 4]),
    Scissor([i32; 4]),
    Enable(u32),
    Disable(u32),
    DepthMask(bool),
    DepthFunc(u32),
    ClearColor([f32; 4]),
    ClearDepth(f32),
    UseProgram(Option<u32>),
    BindVertexArray(Option<u32>),
    ActiveTexture(u32),
    BindTexture {
        target: u32,
        texture: Option<u32>,
    },
    PixelStore {
        parameter: u32,
        value: i32,
    },
    BindPixelPackBuffer(Option<u32>),
}

/// Minimal read/write surface needed to save and restore GL state. The real
/// implementation forwards to `glow`; tests use a recording fake.
trait GlStateBackend {
    fn get_i32(&self, parameter: u32) -> i32;
    fn get_i32_slice(&self, parameter: u32, values: &mut [i32]);
    fn get_f32(&self, parameter: u32) -> f32;
    fn get_f32_slice(&self, parameter: u32, values: &mut [f32]);
    fn is_enabled(&self, capability: u32) -> bool;
    fn apply(&self, operation: GlStateOp);
}

impl GlStateBackend for glow::Context {
    fn get_i32(&self, parameter: u32) -> i32 {
        unsafe { glow::HasContext::get_parameter_i32(self, parameter) }
    }

    fn get_i32_slice(&self, parameter: u32, values: &mut [i32]) {
        unsafe { glow::HasContext::get_parameter_i32_slice(self, parameter, values) }
    }

    fn get_f32(&self, parameter: u32) -> f32 {
        unsafe { glow::HasContext::get_parameter_f32(self, parameter) }
    }

    fn get_f32_slice(&self, parameter: u32, values: &mut [f32]) {
        unsafe { glow::HasContext::get_parameter_f32_slice(self, parameter, values) }
    }

    fn is_enabled(&self, capability: u32) -> bool {
        unsafe { glow::HasContext::is_enabled(self, capability) }
    }

    fn apply(&self, operation: GlStateOp) {
        let native_framebuffer =
            |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeFramebuffer);
        let native_renderbuffer =
            |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeRenderbuffer);
        let native_program = |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeProgram);
        let native_vertex_array =
            |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeVertexArray);
        let native_texture = |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeTexture);
        let native_buffer = |value: u32| std::num::NonZeroU32::new(value).map(glow::NativeBuffer);
        unsafe {
            match operation {
                GlStateOp::BindFramebuffer {
                    target,
                    framebuffer,
                } => {
                    glow::HasContext::bind_framebuffer(
                        self,
                        target,
                        framebuffer.and_then(native_framebuffer),
                    );
                }
                GlStateOp::BindRenderbuffer(renderbuffer) => glow::HasContext::bind_renderbuffer(
                    self,
                    glow::RENDERBUFFER,
                    renderbuffer.and_then(native_renderbuffer),
                ),
                GlStateOp::Viewport([x, y, width, height]) => {
                    glow::HasContext::viewport(self, x, y, width, height);
                }
                GlStateOp::Scissor([x, y, width, height]) => {
                    glow::HasContext::scissor(self, x, y, width, height);
                }
                GlStateOp::Enable(capability) => glow::HasContext::enable(self, capability),
                GlStateOp::Disable(capability) => glow::HasContext::disable(self, capability),
                GlStateOp::DepthMask(enabled) => glow::HasContext::depth_mask(self, enabled),
                GlStateOp::DepthFunc(function) => glow::HasContext::depth_func(self, function),
                GlStateOp::ClearColor(color) => {
                    glow::HasContext::clear_color(self, color[0], color[1], color[2], color[3]);
                }
                GlStateOp::ClearDepth(depth) => {
                    glow::HasContext::clear_depth_f64(self, f64::from(depth))
                }
                GlStateOp::UseProgram(program) => {
                    glow::HasContext::use_program(self, program.and_then(native_program));
                }
                GlStateOp::BindVertexArray(vertex_array) => glow::HasContext::bind_vertex_array(
                    self,
                    vertex_array.and_then(native_vertex_array),
                ),
                GlStateOp::ActiveTexture(unit) => glow::HasContext::active_texture(self, unit),
                GlStateOp::BindTexture { target, texture } => {
                    glow::HasContext::bind_texture(self, target, texture.and_then(native_texture));
                }
                GlStateOp::PixelStore { parameter, value } => {
                    glow::HasContext::pixel_store_i32(self, parameter, value);
                }
                GlStateOp::BindPixelPackBuffer(buffer) => {
                    glow::HasContext::bind_buffer(
                        self,
                        glow::PIXEL_PACK_BUFFER,
                        buffer.and_then(native_buffer),
                    );
                }
            }
        }
    }
}

/// Graphics and framebuffer state captured before an isolated preview.
struct GlState {
    draw_framebuffer: i32,
    read_framebuffer: i32,
    renderbuffer: i32,
    viewport: [i32; 4],
    scissor_test: bool,
    scissor_box: [i32; 4],
    depth_test: bool,
    depth_mask: bool,
    depth_func: i32,
    blend: bool,
    current_program: i32,
    vertex_array: i32,
    active_texture: i32,
    texture_2d: i32,
    pack_alignment: i32,
    pixel_pack_buffer: i32,
    clear_color: [f32; 4],
    clear_depth: f32,
}

impl GlState {
    fn capture(gl: &impl GlStateBackend) -> Self {
        let mut viewport = [0; 4];
        gl.get_i32_slice(glow::VIEWPORT, &mut viewport);
        let mut scissor_box = [0; 4];
        gl.get_i32_slice(glow::SCISSOR_BOX, &mut scissor_box);
        let mut clear_color = [0.0; 4];
        gl.get_f32_slice(glow::COLOR_CLEAR_VALUE, &mut clear_color);
        Self {
            draw_framebuffer: gl.get_i32(glow::DRAW_FRAMEBUFFER_BINDING),
            read_framebuffer: gl.get_i32(glow::READ_FRAMEBUFFER_BINDING),
            renderbuffer: gl.get_i32(glow::RENDERBUFFER_BINDING),
            viewport,
            scissor_test: gl.is_enabled(glow::SCISSOR_TEST),
            scissor_box,
            depth_test: gl.is_enabled(glow::DEPTH_TEST),
            depth_mask: gl.get_i32(glow::DEPTH_WRITEMASK) != 0,
            depth_func: gl.get_i32(glow::DEPTH_FUNC),
            blend: gl.is_enabled(glow::BLEND),
            current_program: gl.get_i32(glow::CURRENT_PROGRAM),
            vertex_array: gl.get_i32(glow::VERTEX_ARRAY_BINDING),
            active_texture: gl.get_i32(glow::ACTIVE_TEXTURE),
            texture_2d: gl.get_i32(glow::TEXTURE_BINDING_2D),
            pack_alignment: gl.get_i32(glow::PACK_ALIGNMENT),
            pixel_pack_buffer: gl.get_i32(glow::PIXEL_PACK_BUFFER_BINDING),
            clear_color,
            clear_depth: gl.get_f32(glow::DEPTH_CLEAR_VALUE),
        }
    }

    fn restore(&self, gl: &impl GlStateBackend) {
        gl.apply(GlStateOp::BindFramebuffer {
            target: glow::DRAW_FRAMEBUFFER,
            framebuffer: u32::try_from(self.draw_framebuffer).ok(),
        });
        gl.apply(GlStateOp::BindFramebuffer {
            target: glow::READ_FRAMEBUFFER,
            framebuffer: u32::try_from(self.read_framebuffer).ok(),
        });
        gl.apply(GlStateOp::BindRenderbuffer(
            u32::try_from(self.renderbuffer).ok(),
        ));
        gl.apply(GlStateOp::Viewport(self.viewport));
        gl.apply(GlStateOp::Scissor(self.scissor_box));
        gl.apply(if self.scissor_test {
            GlStateOp::Enable(glow::SCISSOR_TEST)
        } else {
            GlStateOp::Disable(glow::SCISSOR_TEST)
        });
        gl.apply(if self.depth_test {
            GlStateOp::Enable(glow::DEPTH_TEST)
        } else {
            GlStateOp::Disable(glow::DEPTH_TEST)
        });
        gl.apply(GlStateOp::DepthMask(self.depth_mask));
        gl.apply(GlStateOp::DepthFunc(
            u32::try_from(self.depth_func).unwrap_or(glow::LESS),
        ));
        gl.apply(if self.blend {
            GlStateOp::Enable(glow::BLEND)
        } else {
            GlStateOp::Disable(glow::BLEND)
        });
        gl.apply(GlStateOp::UseProgram(
            u32::try_from(self.current_program).ok(),
        ));
        gl.apply(GlStateOp::BindVertexArray(
            u32::try_from(self.vertex_array).ok(),
        ));
        gl.apply(GlStateOp::ActiveTexture(
            u32::try_from(self.active_texture).unwrap_or(glow::TEXTURE0),
        ));
        gl.apply(GlStateOp::BindTexture {
            target: glow::TEXTURE_2D,
            texture: u32::try_from(self.texture_2d).ok(),
        });
        gl.apply(GlStateOp::PixelStore {
            parameter: glow::PACK_ALIGNMENT,
            value: self.pack_alignment,
        });
        gl.apply(GlStateOp::BindPixelPackBuffer(
            u32::try_from(self.pixel_pack_buffer).ok(),
        ));
        gl.apply(GlStateOp::ClearColor(self.clear_color));
        gl.apply(GlStateOp::ClearDepth(self.clear_depth));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureFailure {
    Stale,
    Busy(String),
    Unavailable(String),
}

#[derive(Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub row_order: mcp_image::RowOrder,
}

/// Adds the final viewport paint callback so a capture includes the 3D scene and its overlays.
///
/// The callback runs during rendering, after the shapes already added to the painter.
pub fn paint_capture(
    painter: &egui::Painter,
    rect: egui::Rect,
    is_current: impl Fn() -> bool + Send + Sync + 'static,
    deliver: impl FnOnce(Result<CapturedFrame, CaptureFailure>) + Send + 'static,
) {
    let deliver = Mutex::new(Some(deliver));
    painter.add(egui::PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let Some(deliver) = deliver.lock().expect("viewport capture").take() else {
                return;
            };
            if !is_current() {
                deliver(Err(CaptureFailure::Stale));
                return;
            }
            let result = read_viewport(painter.gl(), &info);
            deliver(result);
        })),
    });
}

fn read_pixels_checked(
    mut get_error: impl FnMut() -> u32,
    read: impl FnOnce(),
) -> Result<(), CaptureFailure> {
    // Rendering before the capture can leave an error flag set. Drain those
    // errors so the check below attributes only readback failures to the frame.
    for _ in 0..64 {
        if get_error() == glow::NO_ERROR {
            break;
        }
    }
    read();
    let error = get_error();
    if error == glow::NO_ERROR {
        Ok(())
    } else {
        Err(CaptureFailure::Unavailable(format!(
            "Cannot read the viewport pixels (OpenGL error {error:#x})"
        )))
    }
}

fn read_viewport(
    gl: &glow::Context,
    info: &egui::PaintCallbackInfo,
) -> Result<CapturedFrame, CaptureFailure> {
    let unavailable = |message: String| CaptureFailure::Unavailable(message);
    let Some((left, top, width, height)) = capture_bounds(info) else {
        return Err(unavailable(
            "The viewport has no visible pixels to capture".to_owned(),
        ));
    };
    let length = mcp_image::checked_rgba_len(width, height)
        .map_err(|error| unavailable(format!("{error:#}")))?;
    let width_i32 = i32::try_from(width).map_err(|error| unavailable(error.to_string()))?;
    let height_i32 = i32::try_from(height).map_err(|error| unavailable(error.to_string()))?;
    let screen_height =
        i32::try_from(info.screen_size_px[1]).map_err(|error| unavailable(error.to_string()))?;
    let bottom = screen_height - top - height_i32;
    let mut pixels = vec![0; length];
    // The viewport and clip bounds are already screen-clamped, so this read stays
    // inside the active scissor rectangle. Restore the pack state for egui.
    unsafe {
        let alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
        let pack = gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING);
        read_pixels_checked(
            || gl.get_error(),
            || {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
                gl.read_pixels(
                    left,
                    bottom,
                    width_i32,
                    height_i32,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixels)),
                );
                gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
                if let Some(buffer) = u32::try_from(pack).ok().and_then(std::num::NonZeroU32::new) {
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(glow::NativeBuffer(buffer)));
                }
            },
        )?;
    }
    Ok(CapturedFrame {
        width,
        height,
        pixels,
        row_order: mcp_image::RowOrder::BottomUp,
    })
}

fn capture_bounds(info: &egui::PaintCallbackInfo) -> Option<(i32, i32, u32, u32)> {
    let viewport = info.viewport_in_pixels();
    let clip = info.clip_rect_in_pixels();
    let left = viewport.left_px.max(clip.left_px);
    let top = viewport.top_px.max(clip.top_px);
    let right = (viewport.left_px + viewport.width_px).min(clip.left_px + clip.width_px);
    let bottom = (viewport.top_px + viewport.height_px).min(clip.top_px + clip.height_px);
    if right <= left || bottom <= top {
        return None;
    }
    Some((
        left,
        top,
        u32::try_from(right - left).ok()?,
        u32::try_from(bottom - top).ok()?,
    ))
}

#[cfg(test)]
impl Preview {
    /// Builds a handle-only preview for tests that commit editor state without
    /// creating an OpenGL context.
    pub(crate) fn stub() -> Self {
        let handle = || std::num::NonZeroU32::new(1).expect("non-zero test handle");
        Self {
            program: glow::NativeProgram(handle()),
            vao: glow::NativeVertexArray(handle()),
            vertices: glow::NativeBuffer(handle()),
            indices: glow::NativeBuffer(handle()),
            meshes: HashMap::new(),
            triangles: HashMap::new(),
            textures: HashMap::new(),
            replacements: Mutex::default(),
            view_projection: glow::NativeUniformLocation(0),
            model: glow::NativeUniformLocation(0),
            normal_transform: glow::NativeUniformLocation(0),
            texture_mode: glow::NativeUniformLocation(0),
            selection_accent: glow::NativeUniformLocation(0),
            selected_instance: glow::NativeUniformLocation(0),
            missing_textures: BTreeSet::new(),
            destroyed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Records replacement without touching OpenGL, so the commit path can be
    /// checked on a machine without a rendering context.
    pub(crate) fn mark_destroyed(&self) {
        self.destroyed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn is_destroyed(&self) -> bool {
        self.destroyed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Geometry {
    fn append(
        &mut self,
        article: &ArticleMeshes,
        materials: &[SurfaceMaterial],
        vertex_tint: bool,
    ) -> Result<()> {
        let palette = [
            [0.45, 0.49, 0.48],
            [0.58, 0.57, 0.51],
            [0.44, 0.51, 0.47],
            [0.52, 0.55, 0.54],
        ];
        for part in article.meshes() {
            if part.mesh.indices.is_empty() {
                continue;
            }
            let base = u32::try_from(self.vertices.len())?;
            let material = usize::from(part.material);
            let surface = match materials.get(material) {
                Some(SurfaceMaterial::Textured(surface)) => Some(*surface),
                Some(SurfaceMaterial::MissingTexture(name)) => {
                    self.missing.insert(name.clone());
                    None
                }
                _ => None,
            };
            let color = surface.map_or(palette[material % palette.len()], |_| [1.0; 3]);
            u32::try_from(self.vertices.len() + part.mesh.vertices.len())?;
            self.vertices
                .extend(part.mesh.vertices.iter().map(|vertex| Vertex {
                    position: vertex.position,
                    normal: vertex.normal,
                    color: if vertex_tint {
                        [vertex.color[0], vertex.color[1], vertex.color[2]]
                    } else {
                        color
                    },
                    uv: vertex.uv,
                }));
            let indices = part.mesh.indices.iter().map(|index| base + index);
            if let Some(texture) = surface.filter(|s| s.alpha_mode == AlphaMode::Blend) {
                // Keep one range per transparent part, in input order. A global
                // material bucket would silently permute intersecting surfaces.
                self.transparent
                    .push((texture, indices.collect(), Vec3::from(part.centre)));
            } else {
                self.indices.entry(surface).or_default().extend(indices);
            }
        }
        Ok(())
    }
}

struct PendingUpload<'a> {
    gl: &'a glow::Context,
    program: Option<glow::Program>,
    vao: Option<glow::VertexArray>,
    buffers: [Option<glow::Buffer>; 2],
    textures: HashMap<usize, glow::Texture>,
}

impl<'a> PendingUpload<'a> {
    fn new(gl: &'a glow::Context) -> Self {
        Self {
            gl,
            program: None,
            vao: None,
            buffers: [None; 2],
            textures: HashMap::new(),
        }
    }
}

impl Drop for PendingUpload<'_> {
    fn drop(&mut self) {
        unsafe {
            if let Some(vao) = self.vao {
                self.gl.delete_vertex_array(vao);
            }
            for buffer in self.buffers.into_iter().flatten() {
                self.gl.delete_buffer(buffer);
            }
            if let Some(program) = self.program {
                self.gl.delete_program(program);
            }
            for &texture in self.textures.values() {
                self.gl.delete_texture(texture);
            }
        }
    }
}

fn upload_texture(
    gl: &glow::Context,
    name: &str,
    width: u32,
    height: u32,
    mips: &[Vec<u8>],
) -> Result<glow::Texture> {
    ensure!(!mips.is_empty(), "Texture {name} has no pixels");
    let width = i32::try_from(width)?;
    let height = i32::try_from(height)?;
    let levels = i32::try_from(mips.len())?;
    ensure!(
        width > 0 && height > 0,
        "Texture {name} has invalid dimensions"
    );
    for (level, rgba) in mips.iter().enumerate() {
        let mip_width = width.checked_shr(level as u32).unwrap_or(0).max(1) as u64;
        let mip_height = height.checked_shr(level as u32).unwrap_or(0).max(1) as u64;
        ensure!(
            rgba.len() as u64 == mip_width * mip_height * 4,
            "Texture {name} has invalid mip level {level}"
        );
    }
    unsafe {
        let texture = gl.create_texture().map_err(|error| anyhow!(error))?;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, levels - 1);
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR_MIPMAP_LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        let (mut width, mut height) = (width, height);
        for (level, rgba) in mips.iter().enumerate() {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                level as i32,
                glow::RGBA8 as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(rgba)),
            );
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
        gl.bind_texture(glow::TEXTURE_2D, None);
        let error = gl.get_error();
        if error != glow::NO_ERROR {
            gl.delete_texture(texture);
            return Err(anyhow!(
                "Cannot upload track texture {name} (OpenGL error {error:#x})"
            ));
        }
        Ok(texture)
    }
}

unsafe fn create_program(gl: &glow::Context) -> Result<glow::Program> {
    let version = if gl.version().is_embedded {
        "#version 300 es\nprecision highp float;\n"
    } else {
        "#version 330 core\n"
    };
    let sources = [
        (
            glow::VERTEX_SHADER,
            r#"
            layout(location = 0) in vec3 position;
            layout(location = 1) in vec3 normal;
            layout(location = 2) in vec3 color;
            layout(location = 3) in vec2 uv;
            uniform mat4 view_projection;
            uniform mat4 model;
            uniform mat4 normal_transform;
            out vec3 shade;
            out vec2 surface_uv;
            void main() {
                vec3 world_normal = mat3(normal_transform) * normal;
                float magnitude = length(world_normal);
                if (magnitude > 0.0) world_normal /= magnitude;
                float light = max(0.0, dot(world_normal, normalize(vec3(0.45, 0.85, 0.25))));
                shade = color * (0.52 + 0.48 * light);
                surface_uv = uv;
                gl_Position = view_projection * model * vec4(position, 1.0);
            }
        "#,
        ),
        (
            glow::FRAGMENT_SHADER,
            r#"
            in vec3 shade;
            in vec2 surface_uv;
            uniform sampler2D surface_texture;
            uniform int texture_mode;
            uniform vec3 selection_accent;
            uniform bool selected_instance;
            out vec4 pixel;
            void main() {
                vec4 texel = vec4(1.0);
                if (texture_mode != 0) {
                    texel = texture(surface_texture, surface_uv);
                    if (texture_mode == 2 && texel.a < 0.5) discard;
                }
                vec3 rgb = shade * texel.rgb;
                if (selected_instance) rgb = mix(rgb, selection_accent, 0.35);
                pixel = vec4(rgb, texture_mode == 3 ? texel.a : 1.0);
            }
        "#,
        ),
    ];
    unsafe {
        let program = gl.create_program().map_err(|error| anyhow!(error))?;
        for (kind, source) in sources {
            let shader = match gl.create_shader(kind) {
                Ok(shader) => shader,
                Err(error) => {
                    gl.delete_program(program);
                    return Err(anyhow!(error));
                }
            };
            gl.shader_source(shader, &format!("{version}{source}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let error = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(anyhow!("Cannot compile the preview shader: {error}"));
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let error = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(anyhow!("Cannot link the preview shader: {error}"));
        }
        Ok(program)
    }
}

pub fn ray_mesh_distance(
    triangles: &[[Vec3; 3]],
    model: Mat4,
    origin: Vec3,
    direction: Vec3,
) -> Option<f32> {
    let determinant = model.determinant();
    if !determinant.is_finite() || determinant.abs() < 1e-8 {
        return None;
    }
    let inverse = model.inverse();
    let local_origin = inverse.transform_point3(origin);
    let local_direction = inverse.transform_vector3(direction);
    if local_direction.length_squared() < 1e-12 {
        return None;
    }
    triangles
        .iter()
        .filter_map(|triangle| {
            ray_triangle(
                local_origin,
                local_direction,
                triangle[0],
                triangle[1],
                triangle[2],
            )
        })
        .min_by(f32::total_cmp)
}

pub fn ray_triangle(origin: Vec3, direction: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let edge1 = b - a;
    let edge2 = c - a;
    let h = direction.cross(edge2);
    let determinant = edge1.dot(h);
    if determinant.abs() < 1e-8 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let offset = origin - a;
    let u = offset.dot(h) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = offset.cross(edge1);
    let v = direction.dot(q) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let distance = edge2.dot(q) * inverse;
    (distance >= 0.0).then_some(distance)
}

pub struct View {
    eye: Vec3,
    yaw: f32,
    pitch: f32,
}

impl View {
    pub fn near(position: [f32; 3]) -> Self {
        let mut view = Self {
            eye: Vec3::from(position),
            yaw: 0.75,
            pitch: 0.62,
        };
        view.eye -= view.forward() * 160.0;
        view
    }

    pub fn focus(&mut self, position: [f32; 3]) {
        self.eye = Vec3::from(position) - self.forward() * 70.0;
    }

    pub fn target(&self, distance: f32) -> [f32; 3] {
        (self.eye + self.forward() * distance).to_array()
    }

    pub fn navigate(&mut self, response: &egui::Response) {
        let ctx = &response.ctx;
        if !ctx.input(|input| input.focused) {
            return;
        }
        let looking = response.dragged_by(egui::PointerButton::Secondary);
        if looking {
            const LOOK_SENSITIVITY: f32 = 0.004;
            let pointer_delta = ctx.input(|input| input.pointer.delta());
            self.yaw -= pointer_delta.x * LOOK_SENSITIVITY;
            self.pitch = (self.pitch + pointer_delta.y * LOOK_SENSITIVITY).clamp(-1.45, 1.45);
        }

        if (response.hovered() || looking) && !ctx.text_edit_focused() {
            let (strafe, advance, dt) = ctx.input(|input| {
                let active = |key| input.key_down(key) || input.key_pressed(key);
                let axis = |positive, negative| {
                    f32::from(i8::from(active(positive)) - i8::from(active(negative)))
                };
                (
                    axis(egui::Key::D, egui::Key::A),
                    axis(egui::Key::W, egui::Key::S),
                    input.stable_dt.min(0.1),
                )
            });
            if strafe != 0.0 || advance != 0.0 {
                const MOVE_SPEED: f32 = 160.0;
                let forward = self.forward();
                let right = forward.cross(Vec3::Y).normalize();
                let direction = (forward * advance + right * strafe).normalize();
                self.eye += direction * MOVE_SPEED * dt;
                ctx.request_repaint();
            }
        }
    }

    fn forward(&self) -> Vec3 {
        -Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        )
    }

    pub fn matrix(&self, rect: egui::Rect) -> Mat4 {
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        rh::proj::opengl::perspective(50_f32.to_radians(), aspect, 0.5, 35_000.0)
            * rh::view::look_to_mat4(self.eye, self.forward(), Vec3::Y)
    }

    pub fn ray(&self, rect: egui::Rect, pointer: egui::Pos2) -> Option<(Vec3, Vec3)> {
        let inverse = self.matrix(rect).inverse();
        if inverse
            .to_cols_array()
            .iter()
            .any(|component| !component.is_finite())
        {
            return None;
        }
        let x = (pointer.x - rect.center().x) / (rect.width() * 0.5).max(1.0);
        let y = -(pointer.y - rect.center().y) / (rect.height() * 0.5).max(1.0);
        let unproject = |depth| inverse.project_point3(Vec3::new(x, y, depth));
        let origin = unproject(-1.0);
        let direction = (unproject(1.0) - origin).normalize_or_zero();
        (direction.length_squared() > 0.5).then_some((origin, direction))
    }

    pub fn units_per_pixel(&self, position: [f32; 3], rect: egui::Rect) -> f32 {
        let distance = (Vec3::from(position) - self.eye()).length();
        2.0 * distance * (25_f32.to_radians()).tan() / rect.height().max(1.0)
    }

    pub fn eye(&self) -> Vec3 {
        self.eye
    }
}

pub fn project(position: [f32; 3], matrix: Mat4, rect: egui::Rect) -> Option<egui::Pos2> {
    let projected = matrix * Vec3::from(position).extend(1.0);
    if projected.w <= 0.0 {
        return None;
    }
    let ndc = projected.truncate() / projected.w;
    if !ndc.is_finite() || ndc.abs().max_element() > 1.0 {
        return None;
    }
    Some(egui::pos2(
        rect.center().x + ndc.x * rect.width() * 0.5,
        rect.center().y - ndc.y * rect.height() * 0.5,
    ))
}

pub fn project_segment(
    endpoints: [[f32; 3]; 2],
    matrix: Mat4,
    rect: egui::Rect,
) -> Option<([egui::Pos2; 2], [f32; 2])> {
    let [a, b] = endpoints.map(|point| matrix * Vec3::from(point).extend(1.0));
    if !a.is_finite() || !b.is_finite() {
        return None;
    }
    // Clip against the homogeneous OpenGL frustum before dividing by W.
    let (mut start, mut end) = (0.0_f32, 1.0_f32);
    for axis in 0..3 {
        for sign in [-1.0, 1.0] {
            let (at_a, at_b) = (a.w + sign * a[axis], b.w + sign * b[axis]);
            match (at_a < 0.0, at_b < 0.0) {
                (true, true) => return None,
                (true, false) => start = start.max(at_a / (at_a - at_b)),
                (false, true) => end = end.min(at_a / (at_a - at_b)),
                _ => {}
            }
        }
    }
    if start > end {
        return None;
    }
    let clipped = [a.lerp(b, start), a.lerp(b, end)];
    if clipped.iter().any(|point| point.w <= 0.0) {
        return None;
    }
    let ndc = clipped.map(|point| point.truncate() / point.w);
    Some((
        ndc.map(|point| {
            rect.center() + egui::vec2(point.x * rect.width(), -point.y * rect.height()) * 0.5
        }),
        ndc.map(|point| point.z),
    ))
}

pub fn project_unclipped(position: [f32; 3], matrix: Mat4, rect: egui::Rect) -> Option<egui::Pos2> {
    let projected = matrix * Vec3::from(position).extend(1.0);
    if projected.w <= 0.0 {
        return None;
    }
    let ndc = projected.truncate() / projected.w;
    if !ndc.is_finite() {
        return None;
    }
    Some(egui::pos2(
        rect.center().x + ndc.x * rect.width() * 0.5,
        rect.center().y - ndc.y * rect.height() * 0.5,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_alpha_preview_keeps_transparent_runs_out_of_solid_buckets() {
        use crate::object_import::{Bindings, Prepared, tests::fixture};
        use serde_json::json;
        use std::sync::Arc;
        let bytes = fixture(|doc, _| {
            doc["materials"] =
                json!([{},{"alphaMode":"MASK"},{"alphaMode":"BLEND"},{"alphaMode":"BLEND"}]);
            doc["meshes"][0]["primitives"] = json!(
                [0, 2, 1, 3, 2]
                    .into_iter()
                    .map(|slot| json!({
                        "attributes":{"POSITION":0},"material":slot
                    }))
                    .collect::<Vec<_>>()
            );
        });
        let prepared = Arc::new(Prepared::new(&bytes).unwrap());
        let asset = prepared
            .assign(*b"runs", &Bindings::new(), &mut Default::default())
            .unwrap();
        let article = asset.article(|i| (i - 1) as u16);
        let materials = asset
            .materials
            .iter()
            .map(|(slot, m)| {
                SurfaceMaterial::Textured(SurfaceTexture {
                    image: *slot,
                    address: m.address,
                    alpha_mode: m.alpha_mode,
                })
            })
            .collect::<Vec<_>>();
        let mut geometry = Geometry::default();
        geometry.append(&article, &materials, true).unwrap();
        assert_eq!(geometry.indices.len(), 2);
        assert!(
            geometry
                .indices
                .keys()
                .all(|s| s.unwrap().alpha_mode != AlphaMode::Blend)
        );
        assert_eq!(
            geometry
                .transparent
                .iter()
                .map(|(surface, _, _)| surface.image)
                .collect::<Vec<_>>(),
            [3, 4, 3, 3, 4, 3]
        );
    }

    #[test]
    fn transparent_pass_sorts_far_to_near_with_stable_ties() {
        let mut draws = [
            (0.2, "A", 0),
            (0.8, "B", 1),
            (0.8, "A", 2),
            (0.8, "B", 3),
            (-0.4, "B", 4),
        ];
        sort_transparent(&mut draws);
        assert_eq!(draws.map(|(_, _, i)| i), [1, 2, 3, 0, 4]);
    }

    #[test]
    fn isolated_framing_fits_the_complete_model_and_is_repeatable() {
        let triangles = cube_triangles();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512.0, 512.0));
        let (view_projection, model) =
            frame_triangles(&triangles, rect, Mat3::IDENTITY).expect("frame");
        assert_eq!(model, Mat4::IDENTITY);
        assert_eq!(
            frame_triangles(&triangles, rect, Mat3::IDENTITY),
            Some((view_projection, model))
        );

        let mut extent: f32 = 0.0;
        for triangle in &triangles {
            for point in triangle {
                let clip = view_projection * point.extend(1.0);
                assert!(clip.w > 0.0, "vertex behind the camera");
                let ndc = clip.truncate() / clip.w;
                assert!(
                    ndc.x.abs() <= 1.0 && ndc.y.abs() <= 1.0,
                    "framed vertex outside the square: {ndc:?}"
                );
                extent = extent.max(ndc.x.abs()).max(ndc.y.abs());
            }
        }
        assert!(
            (0.6..=0.95).contains(&extent),
            "the model should fill most of the square, got {extent}"
        );
        let center = view_projection * glam::Vec3::ZERO.extend(1.0);
        let center = center.truncate() / center.w;
        assert!(center.x.abs() < 1e-5 && center.y.abs() < 1e-5);
    }

    #[test]
    fn isolated_framing_rejects_empty_and_non_finite_meshes() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 128.0));
        assert_eq!(frame_triangles(&[], rect, Mat3::IDENTITY), None);
        let invalid = [[Vec3::NAN, Vec3::ZERO, Vec3::ONE]];
        assert_eq!(frame_triangles(&invalid, rect, Mat3::IDENTITY), None);
    }

    #[test]
    fn isolated_render_restores_graphics_and_framebuffer_state() {
        use std::cell::RefCell;

        #[derive(Clone, Debug, PartialEq)]
        struct FakeState {
            draw_framebuffer: i32,
            read_framebuffer: i32,
            renderbuffer_binding: i32,
            viewport: [i32; 4],
            scissor_test: bool,
            scissor_box: [i32; 4],
            depth_test: bool,
            depth_mask: bool,
            depth_func: u32,
            blend: bool,
            current_program: i32,
            vertex_array: i32,
            active_texture: u32,
            texture_2d: i32,
            pack_alignment: i32,
            pixel_pack_buffer: i32,
            clear_color: [f32; 4],
            clear_depth: f32,
        }

        struct FakeGl {
            state: RefCell<FakeState>,
            operations: RefCell<Vec<String>>,
        }

        impl GlStateBackend for FakeGl {
            fn get_i32(&self, parameter: u32) -> i32 {
                let state = self.state.borrow();
                match parameter {
                    glow::DRAW_FRAMEBUFFER_BINDING => state.draw_framebuffer,
                    glow::READ_FRAMEBUFFER_BINDING => state.read_framebuffer,
                    glow::RENDERBUFFER_BINDING => state.renderbuffer_binding,
                    glow::DEPTH_WRITEMASK => i32::from(state.depth_mask),
                    glow::DEPTH_FUNC => i32::try_from(state.depth_func).unwrap(),
                    glow::CURRENT_PROGRAM => state.current_program,
                    glow::VERTEX_ARRAY_BINDING => state.vertex_array,
                    glow::ACTIVE_TEXTURE => i32::try_from(state.active_texture).unwrap(),
                    glow::TEXTURE_BINDING_2D => state.texture_2d,
                    glow::PACK_ALIGNMENT => state.pack_alignment,
                    glow::PIXEL_PACK_BUFFER_BINDING => state.pixel_pack_buffer,
                    other => panic!("unexpected parameter {other:#x}"),
                }
            }

            fn get_i32_slice(&self, parameter: u32, values: &mut [i32]) {
                let state = self.state.borrow();
                let source = match parameter {
                    glow::VIEWPORT => state.viewport,
                    glow::SCISSOR_BOX => state.scissor_box,
                    other => panic!("unexpected parameter {other:#x}"),
                };
                values.copy_from_slice(&source);
            }

            fn get_f32(&self, parameter: u32) -> f32 {
                let state = self.state.borrow();
                match parameter {
                    glow::DEPTH_CLEAR_VALUE => state.clear_depth,
                    other => panic!("unexpected parameter {other:#x}"),
                }
            }

            fn get_f32_slice(&self, parameter: u32, values: &mut [f32]) {
                let state = self.state.borrow();
                match parameter {
                    glow::COLOR_CLEAR_VALUE => values.copy_from_slice(&state.clear_color),
                    other => panic!("unexpected parameter {other:#x}"),
                }
            }

            fn is_enabled(&self, capability: u32) -> bool {
                let state = self.state.borrow();
                match capability {
                    glow::SCISSOR_TEST => state.scissor_test,
                    glow::DEPTH_TEST => state.depth_test,
                    glow::BLEND => state.blend,
                    other => panic!("unexpected capability {other:#x}"),
                }
            }

            fn apply(&self, operation: GlStateOp) {
                self.operations.borrow_mut().push(format!("{operation:?}"));
                let mut state = self.state.borrow_mut();
                match operation {
                    GlStateOp::BindFramebuffer {
                        target,
                        framebuffer,
                    } => {
                        let value = framebuffer.map_or(0, |value| i32::try_from(value).unwrap());
                        if target == glow::DRAW_FRAMEBUFFER {
                            state.draw_framebuffer = value;
                        } else {
                            state.read_framebuffer = value;
                        }
                    }
                    GlStateOp::BindRenderbuffer(renderbuffer) => {
                        state.renderbuffer_binding =
                            renderbuffer.map_or(0, |value| i32::try_from(value).unwrap());
                    }
                    GlStateOp::Viewport(viewport) => state.viewport = viewport,
                    GlStateOp::Scissor(box_) => state.scissor_box = box_,
                    GlStateOp::Enable(capability) => match capability {
                        glow::SCISSOR_TEST => state.scissor_test = true,
                        glow::DEPTH_TEST => state.depth_test = true,
                        glow::BLEND => state.blend = true,
                        other => panic!("unexpected capability {other:#x}"),
                    },
                    GlStateOp::Disable(capability) => match capability {
                        glow::SCISSOR_TEST => state.scissor_test = false,
                        glow::DEPTH_TEST => state.depth_test = false,
                        glow::BLEND => state.blend = false,
                        other => panic!("unexpected capability {other:#x}"),
                    },
                    GlStateOp::DepthMask(enabled) => state.depth_mask = enabled,
                    GlStateOp::DepthFunc(function) => state.depth_func = function,
                    GlStateOp::ClearColor(color) => state.clear_color = color,
                    GlStateOp::ClearDepth(depth) => state.clear_depth = depth,
                    GlStateOp::UseProgram(program) => {
                        state.current_program =
                            program.map_or(0, |value| i32::try_from(value).unwrap());
                    }
                    GlStateOp::BindVertexArray(vertex_array) => {
                        state.vertex_array =
                            vertex_array.map_or(0, |value| i32::try_from(value).unwrap());
                    }
                    GlStateOp::ActiveTexture(unit) => state.active_texture = unit,
                    GlStateOp::BindTexture { target, texture } => {
                        assert_eq!(target, glow::TEXTURE_2D);
                        state.texture_2d = texture.map_or(0, |value| i32::try_from(value).unwrap());
                    }
                    GlStateOp::PixelStore { parameter, value } => {
                        assert_eq!(parameter, glow::PACK_ALIGNMENT);
                        state.pack_alignment = value;
                    }
                    GlStateOp::BindPixelPackBuffer(buffer) => {
                        state.pixel_pack_buffer =
                            buffer.map_or(0, |value| i32::try_from(value).unwrap());
                    }
                }
            }
        }

        let original = FakeState {
            draw_framebuffer: 7,
            read_framebuffer: 8,
            renderbuffer_binding: 15,
            viewport: [1, 2, 300, 400],
            scissor_test: true,
            scissor_box: [5, 6, 7, 8],
            depth_test: true,
            depth_mask: true,
            depth_func: glow::LEQUAL,
            blend: true,
            current_program: 11,
            vertex_array: 12,
            active_texture: glow::TEXTURE3,
            texture_2d: 13,
            pack_alignment: 8,
            pixel_pack_buffer: 14,
            clear_color: [0.1, 0.2, 0.3, 1.0],
            clear_depth: 0.9,
        };
        let fake = FakeGl {
            state: RefCell::new(original.clone()),
            operations: RefCell::new(Vec::new()),
        };
        let saved = GlState::capture(&fake);
        {
            let mut state = fake.state.borrow_mut();
            state.draw_framebuffer = 0;
            state.read_framebuffer = 0;
            state.renderbuffer_binding = 0;
            state.viewport = [0, 0, 64, 64];
            state.scissor_test = false;
            state.scissor_box = [0, 0, 64, 64];
            state.depth_test = false;
            state.depth_mask = false;
            state.depth_func = glow::ALWAYS;
            state.blend = false;
            state.current_program = 0;
            state.vertex_array = 0;
            state.active_texture = glow::TEXTURE0;
            state.texture_2d = 0;
            state.pack_alignment = 1;
            state.pixel_pack_buffer = 0;
            state.clear_color = [0.0; 4];
            state.clear_depth = 0.0;
        }
        saved.restore(&fake);
        assert_eq!(*fake.state.borrow(), original);
        let operations = fake.operations.borrow();
        assert!(operations.iter().any(|op| op.contains("BindFramebuffer")));
        assert!(operations.iter().any(|op| op.contains("BindRenderbuffer")));
        assert!(operations.iter().any(|op| op.contains("Viewport")));
        assert!(operations.iter().any(|op| op.contains("Scissor")));
        assert!(operations.iter().any(|op| op.contains("UseProgram")));
        assert!(operations.iter().any(|op| op.contains("BindTexture")));
    }

    fn cube_triangles() -> Vec<[Vec3; 3]> {
        let corners = [
            Vec3::new(-1.0, -1.0, -1.0),
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(1.0, 1.0, -1.0),
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(-1.0, -1.0, 1.0),
            Vec3::new(1.0, -1.0, 1.0),
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(-1.0, 1.0, 1.0),
        ];
        let faces = [
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 1, 5],
            [0, 5, 4],
            [1, 2, 6],
            [1, 6, 5],
            [2, 3, 7],
            [2, 7, 6],
            [3, 0, 4],
            [3, 4, 7],
        ];
        faces
            .into_iter()
            .map(|face| face.map(|index| corners[index]))
            .collect()
    }

    #[test]
    fn screen_ray_passes_through_the_view_target() {
        let view = View::near([4.0, 3.0, -2.0]);
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let (origin, direction) = view.ray(rect, rect.center()).unwrap();
        let expected = (Vec3::new(4.0, 3.0, -2.0) - origin).normalize();
        assert!((direction - expected).length() < 1e-4);
    }

    #[test]
    fn capture_bounds_intersect_the_viewport_with_the_visible_clip() {
        let info = egui::PaintCallbackInfo {
            viewport: egui::Rect::from_min_max(egui::pos2(-10.0, 20.0), egui::pos2(90.0, 80.0)),
            clip_rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(50.0, 100.0)),
            pixels_per_point: 2.0,
            screen_size_px: [100, 100],
        };
        assert_eq!(capture_bounds(&info), Some((0, 40, 100, 60)));
    }

    #[test]
    fn capture_bounds_reject_an_empty_visible_area() {
        let info = egui::PaintCallbackInfo {
            viewport: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(10.0, 10.0)),
            clip_rect: egui::Rect::from_min_max(egui::pos2(20.0, 20.0), egui::pos2(30.0, 30.0)),
            pixels_per_point: 1.0,
            screen_size_px: [100, 100],
        };
        assert_eq!(capture_bounds(&info), None);
    }

    #[test]
    fn capture_bounds_scale_fractional_dpi_and_keep_portrait_orientation() {
        let info = egui::PaintCallbackInfo {
            viewport: egui::Rect::from_min_max(egui::pos2(10.4, 8.8), egui::pos2(90.4, 208.8)),
            clip_rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(200.0, 400.0)),
            pixels_per_point: 1.5,
            screen_size_px: [200, 400],
        };
        // Both edges round to physical pixels; the tall viewport stays portrait.
        assert_eq!(capture_bounds(&info), Some((16, 13, 120, 300)));
    }

    #[test]
    fn capture_callback_is_added_after_existing_viewport_shapes() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ui| {
                let painter = ui.painter();
                painter.circle_filled(egui::pos2(20.0, 20.0), 6.0, egui::Color32::RED);
                painter.circle_filled(egui::pos2(40.0, 20.0), 6.0, egui::Color32::GREEN);
                paint_capture(painter, rect, || true, |_| {});
            },
        );
        let callback = output
            .shapes
            .iter()
            .position(|clipped| matches!(clipped.shape, egui::Shape::Callback(_)))
            .expect("capture callback shape");
        let circles = output.shapes[..callback]
            .iter()
            .filter(|clipped| matches!(clipped.shape, egui::Shape::Circle(_)))
            .count();
        assert_eq!(circles, 2, "viewport overlays must precede the capture");
    }

    #[test]
    fn stale_gl_errors_do_not_fail_the_viewport_readback() {
        let mut errors = std::collections::VecDeque::from([0x0502, 0x0500, glow::NO_ERROR]);
        let mut read = false;
        assert!(
            read_pixels_checked(
                || errors.pop_front().unwrap_or(glow::NO_ERROR),
                || read = true
            )
            .is_ok()
        );
        assert!(read);
        assert!(errors.is_empty());
    }

    #[test]
    fn readback_gl_errors_remain_structured_failures() {
        let mut errors = std::collections::VecDeque::from([glow::NO_ERROR, 0x0505]);
        let failure = read_pixels_checked(|| errors.pop_front().unwrap_or(glow::NO_ERROR), || {})
            .expect_err("readback error");
        assert!(
            matches!(&failure, CaptureFailure::Unavailable(message) if message.contains("0x505")),
            "{failure:?}"
        );
    }

    #[test]
    fn viewport_navigation_moves_with_held_keys_and_turns_in_place() {
        let ctx = egui::Context::default();
        let mut view = View::near([0.0; 3]);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut frame = |events| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_response(rect.size(), egui::Sense::click_and_drag());
                    view.navigate(&response);
                },
            );
            (view.eye(), view.forward())
        };
        let key = |key, pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let button = |button, pressed, pos| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let center = rect.center();
        let (start, forward) = frame(vec![egui::Event::PointerMoved(center)]);
        let (eye, _) = frame(vec![key(egui::Key::W, true)]);
        let step = eye - start;
        assert!(step.dot(forward) > 0.0);
        assert!((step.normalize() - forward).length() < 1e-5);

        let (held_eye, _) = frame(vec![]);
        assert!((held_eye - eye - step).length() < 1e-4);
        let (diagonal_eye, _) = frame(vec![key(egui::Key::D, true)]);
        let diagonal = diagonal_eye - held_eye;
        assert!((diagonal.length() - step.length()).abs() < 1e-4);
        assert!(diagonal.dot(forward.cross(Vec3::Y)) > 0.0);
        let (stopped_eye, _) = frame(vec![key(egui::Key::W, false), key(egui::Key::D, false)]);
        assert_eq!(stopped_eye, diagonal_eye);
        let (stopped_eye, _) = frame(vec![key(egui::Key::S, true), key(egui::Key::S, false)]);
        assert!((stopped_eye - diagonal_eye + step).length() < 1e-4);

        frame(vec![button(egui::PointerButton::Middle, true, center)]);
        let drag_end = center + egui::vec2(60.0, 25.0);
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(drag_end)]),
            (stopped_eye, forward)
        );
        frame(vec![button(egui::PointerButton::Middle, false, drag_end)]);
        assert_eq!(
            frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 100.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            }]),
            (stopped_eye, forward)
        );

        frame(vec![button(egui::PointerButton::Secondary, true, drag_end)]);
        let (turned_eye, turned_forward) = frame(vec![egui::Event::PointerMoved(
            drag_end + egui::vec2(60.0, 25.0),
        )]);
        assert_eq!(turned_eye, stopped_eye);
        assert!(turned_forward.dot(forward.cross(Vec3::Y)) > 0.0);
        assert!(turned_forward.y < forward.y);
        view.focus([0.0; 3]);
        assert!((view.eye() + turned_forward * 70.0).length() < 1e-5);
    }

    #[test]
    fn mesh_ray_reports_hits_misses_and_the_nearest_triangle() {
        let triangle = [
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ];
        let origin = Vec3::new(0.2, 0.2, 5.0);
        let direction = Vec3::new(0.0, 0.0, -1.0);
        let near = ray_mesh_distance(&[triangle], Mat4::IDENTITY, origin, direction).unwrap();
        assert!((near - 5.0).abs() < 1e-5);
        assert!(
            ray_mesh_distance(
                &[triangle],
                Mat4::IDENTITY,
                Vec3::new(2.0, 2.0, 5.0),
                direction
            )
            .is_none()
        );
        let far = ray_mesh_distance(
            &[triangle],
            Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0)),
            origin,
            direction,
        )
        .unwrap();
        assert!(near < far);
    }
}
