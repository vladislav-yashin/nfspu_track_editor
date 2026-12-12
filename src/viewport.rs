use crate::{
    import::{SurfaceMaterial, SurfaceTexture},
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
    count: i32,
    offset: i32,
}

#[derive(Default)]
struct Geometry {
    vertices: Vec<Vertex>,
    indices: BTreeMap<Option<SurfaceTexture>, Vec<u32>>,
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
            for (surface, batch_indices) in std::mem::take(&mut geometry.indices) {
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
        let [red, green, blue, _] = accent.to_array();
        let accent = [red, green, blue].map(|channel| f32::from(channel) / 255.0);
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, painter| {
                let gl = painter.gl();
                let replacements = preview.replacements.lock().expect("viewport textures");
                // egui_glow configures the viewport and clip, then restores its render state.
                unsafe {
                    gl.enable(glow::DEPTH_TEST);
                    gl.depth_mask(true);
                    gl.depth_func(glow::LEQUAL);
                    gl.clear(glow::DEPTH_BUFFER_BIT);
                    gl.disable(glow::BLEND);
                    gl.use_program(Some(preview.program));
                    gl.uniform_matrix_4_f32_slice(
                        Some(&preview.view_projection),
                        false,
                        &view_projection.to_cols_array(),
                    );
                    gl.uniform_3_f32_slice(Some(&preview.selection_accent), &accent);
                    gl.bind_vertex_array(Some(preview.vao));
                    gl.active_texture(glow::TEXTURE0);
                    for instance in &instances {
                        let Some(batches) = preview.meshes.get(&instance.mesh) else {
                            continue;
                        };
                        let model = instance.model;
                        gl.uniform_1_i32(
                            Some(&preview.selected_instance),
                            i32::from(instance.selected),
                        );
                        gl.uniform_matrix_4_f32_slice(
                            Some(&preview.model),
                            false,
                            &model.to_cols_array(),
                        );
                        gl.uniform_matrix_4_f32_slice(
                            Some(&preview.normal_transform),
                            false,
                            &model.inverse().transpose().to_cols_array(),
                        );
                        for batch in batches {
                            let mode = if let Some(surface) = batch.surface {
                                let (texture, alpha) =
                                    replacements.get(&surface.image).map_or_else(
                                        || {
                                            let (handle, alpha, _) =
                                                preview.textures[&surface.image];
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
                                if surface.blend && alpha { 2 } else { 1 }
                            } else {
                                0
                            };
                            gl.uniform_1_i32(Some(&preview.texture_mode), mode);
                            gl.draw_elements(
                                glow::TRIANGLES,
                                batch.count,
                                glow::UNSIGNED_INT,
                                batch.offset,
                            );
                        }
                    }
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    gl.bind_vertex_array(None);
                    gl.disable(glow::DEPTH_TEST);
                    gl.depth_mask(false);
                }
            })),
        });
    }

    pub fn frame(&self, key: MeshKey, rect: egui::Rect, rotation: Mat3) -> Option<(Mat4, Mat4)> {
        let triangles = self.triangles.get(&key)?;
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for triangle in triangles {
            for point in triangle {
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
            self.indices
                .entry(surface)
                .or_default()
                .extend(part.mesh.indices.iter().map(|index| base + index));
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
                pixel = vec4(rgb, 1.0);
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
