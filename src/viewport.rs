use anyhow::{Result, anyhow, ensure};
use bytemuck::{Pod, Zeroable};
use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};
use glam::{Mat4, Vec3, camera::rh};
use nfs_assets::track::{ArticleMeshes, TrackGeometry};
use std::{collections::HashMap, sync::Arc};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
}

pub struct Preview {
    program: glow::Program,
    vao: glow::VertexArray,
    vertices: glow::Buffer,
    indices: glow::Buffer,
    index_count: i32,
    view_projection: glow::UniformLocation,
}

impl Preview {
    pub fn new(gl: &glow::Context, geometry: &TrackGeometry) -> Result<Self> {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for article in &geometry.world {
            append_article(article, article.transform, &mut vertices, &mut indices);
        }
        let mut library = HashMap::new();
        for article in &geometry.library {
            if !article.meshes().is_empty() {
                library.entry(article.tag).or_insert(article);
            }
        }
        for instance in &geometry.instances {
            if let Some(article) = library.get(&instance.tag) {
                append_article(
                    article,
                    instance.transform * article.transform,
                    &mut vertices,
                    &mut indices,
                );
            }
        }
        ensure!(!indices.is_empty(), "Alps has no drawable triangles");
        let index_count = i32::try_from(indices.len())?;
        // This runs on the UI thread with the eframe OpenGL context current.
        unsafe {
            let program = create_program(gl)?;
            let view_projection = gl
                .get_uniform_location(program, "view_projection")
                .ok_or_else(|| anyhow!("Missing view projection uniform"))?;
            let vao = gl.create_vertex_array().map_err(|error| anyhow!(error))?;
            let vertex_buffer = gl.create_buffer().map_err(|error| anyhow!(error))?;
            let index_buffer = gl.create_buffer().map_err(|error| anyhow!(error))?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertex_buffer));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(&vertices),
                glow::STATIC_DRAW,
            );
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index_buffer));
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&indices),
                glow::STATIC_DRAW,
            );
            for (location, offset) in [(0, 0), (1, 12), (2, 24)] {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, 3, glow::FLOAT, false, 36, offset);
            }
            gl.bind_vertex_array(None);
            Ok(Self {
                program,
                vao,
                vertices: vertex_buffer,
                indices: index_buffer,
                index_count,
                view_projection,
            })
        }
    }

    pub fn paint(
        self: &Arc<Self>,
        painter: &egui::Painter,
        rect: egui::Rect,
        view_projection: Mat4,
    ) {
        let preview = self.clone();
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, painter| {
                let gl = painter.gl();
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
                    gl.bind_vertex_array(Some(preview.vao));
                    gl.draw_elements(glow::TRIANGLES, preview.index_count, glow::UNSIGNED_INT, 0);
                    gl.bind_vertex_array(None);
                    gl.disable(glow::DEPTH_TEST);
                    gl.depth_mask(false);
                }
            })),
        });
    }

    pub fn destroy(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vertices);
            gl.delete_buffer(self.indices);
            gl.delete_program(self.program);
        }
    }
}

fn append_article(
    article: &ArticleMeshes,
    transform: Mat4,
    vertices: &mut Vec<Vertex>,
    indices: &mut Vec<u32>,
) {
    let normal_transform = transform.inverse().transpose();
    let palette = [
        [0.45, 0.49, 0.48],
        [0.58, 0.57, 0.51],
        [0.44, 0.51, 0.47],
        [0.52, 0.55, 0.54],
    ];
    for part in article.meshes() {
        let base = vertices.len() as u32;
        let color = palette[usize::from(part.material) % palette.len()];
        vertices.extend(part.mesh.vertices.iter().map(|vertex| {
            Vertex {
                position: transform
                    .transform_point3(Vec3::from(vertex.position))
                    .to_array(),
                normal: normal_transform
                    .transform_vector3(Vec3::from(vertex.normal))
                    .normalize_or_zero()
                    .to_array(),
                color,
            }
        }));
        indices.extend(part.mesh.indices.iter().map(|index| base + index));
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
            uniform mat4 view_projection;
            out vec3 shade;
            void main() {
                float light = max(0.0, dot(normal, normalize(vec3(0.45, 0.85, 0.25))));
                shade = color * (0.52 + 0.48 * light);
                gl_Position = view_projection * vec4(position, 1.0);
            }
        "#,
        ),
        (
            glow::FRAGMENT_SHADER,
            r#"
            in vec3 shade;
            out vec4 pixel;
            void main() { pixel = vec4(shade, 1.0); }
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

pub struct View {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl View {
    pub fn near(position: [f32; 3]) -> Self {
        Self {
            target: Vec3::from(position),
            yaw: 0.75,
            pitch: 0.62,
            distance: 160.0,
        }
    }

    pub fn focus(&mut self, position: [f32; 3]) {
        self.target = Vec3::from(position);
        self.distance = 70.0;
    }

    pub fn navigate(&mut self, response: &egui::Response) {
        let (pointer_delta, scroll) = response
            .ctx
            .input(|input| (input.pointer.delta(), input.smooth_scroll_delta.y));
        if response.dragged_by(egui::PointerButton::Secondary) {
            self.yaw -= pointer_delta.x * 0.008;
            self.pitch = (self.pitch + pointer_delta.y * 0.008).clamp(-1.45, 1.45);
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            let direction = self.offset().normalize();
            let right = Vec3::Y.cross(direction).normalize();
            let up = direction.cross(right);
            self.target += (up * pointer_delta.y - right * pointer_delta.x) * self.distance * 0.002;
        }
        if response.hovered() && scroll != 0.0 {
            self.distance = (self.distance * (-scroll * 0.004).exp()).clamp(2.0, 18_000.0);
        }
    }

    fn offset(&self) -> Vec3 {
        Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        ) * self.distance
    }

    pub fn matrix(&self, rect: egui::Rect) -> Mat4 {
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        rh::proj::opengl::perspective(50_f32.to_radians(), aspect, 0.5, 35_000.0)
            * rh::view::look_at_mat4(self.target + self.offset(), self.target, Vec3::Y)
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
