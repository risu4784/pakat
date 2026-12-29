//! Kawase backdrop rendered between the workspace and source-selection controls.
use std::sync::{Arc, Mutex};

use eframe::{egui, egui_glow, glow};
use glow::HasContext as _;

const STRENGTH: f32 = 0.25;

#[derive(Default)]
pub struct Backdrop {
    renderer: Arc<Mutex<Option<Result<Renderer, String>>>>,
}

impl Backdrop {
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let renderer = self.renderer.clone();
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let mut state = renderer.lock().unwrap_or_else(|e| e.into_inner());
                // SAFETY: egui invokes this callback with its GL context current.
                unsafe {
                    let renderer = state.get_or_insert_with(|| Renderer::new(painter.gl()));
                    if let Ok(renderer) = renderer {
                        renderer.paint(painter, info.screen_size_px, info.pixels_per_point);
                    }
                }
            })),
        });
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        let state = self
            .renderer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(Ok(renderer)) = state {
            // SAFETY: called by eframe's on_exit while the context is current.
            unsafe { renderer.destroy(gl) };
        }
    }
}

struct Renderer {
    program: glow::Program,
    vao: glow::VertexArray,
    textures: Vec<glow::Texture>,
    fbo: glow::Framebuffer,
    size: [i32; 2],
}

impl Renderer {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        // SAFETY: all resources belong to the current context. Partial initialization
        // is cleaned up through the same resource owner on allocation/shader failure.
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = Vec::new();
            let result = (|| {
                for (kind, source) in [
                    (
                        glow::VERTEX_SHADER,
                        "#version 330 core
out vec2 uv;
void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}",
                    ),
                    (
                        glow::FRAGMENT_SHADER,
                        "#version 330 core
in vec2 uv;
out vec4 color;
uniform sampler2D source;
uniform vec2 offset;
void main() {
    color = (texture(source, uv + vec2(-offset.x, -offset.y))
           + texture(source, uv + vec2( offset.x, -offset.y))
           + texture(source, uv + vec2(-offset.x,  offset.y))
           + texture(source, uv + vec2( offset.x,  offset.y))) * 0.25;
}",
                    ),
                ] {
                    let shader = gl.create_shader(kind)?;
                    shaders.push(shader);
                    gl.shader_source(shader, source);
                    gl.compile_shader(shader);
                    if !gl.get_shader_compile_status(shader) {
                        return Err(gl.get_shader_info_log(shader));
                    }
                    gl.attach_shader(program, shader);
                }
                gl.link_program(program);
                if !gl.get_program_link_status(program) {
                    return Err(gl.get_program_info_log(program));
                }
                Ok(())
            })();
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if let Err(error) = result {
                gl.delete_program(program);
                eprintln!("Startup blur unavailable: {error}");
                return Err(error);
            }
            let vao = match gl.create_vertex_array() {
                Ok(vao) => vao,
                Err(error) => {
                    gl.delete_program(program);
                    return Err(error);
                }
            };
            let fbo = match gl.create_framebuffer() {
                Ok(fbo) => fbo,
                Err(error) => {
                    gl.delete_vertex_array(vao);
                    gl.delete_program(program);
                    return Err(error);
                }
            };
            let mut renderer = Self {
                program,
                vao,
                fbo,
                textures: Vec::new(),
                size: [0, 0],
            };
            for _ in 0..3 {
                match gl.create_texture() {
                    Ok(texture) => renderer.textures.push(texture),
                    Err(error) => {
                        renderer.destroy(gl);
                        return Err(error);
                    }
                }
            }
            Ok(renderer)
        }
    }

    unsafe fn paint(&mut self, painter: &egui_glow::Painter, size: [u32; 2], scale: f32) {
        unsafe {
            let gl = painter.gl();
            let [w, h] = size.map(|s| s as i32);
            if w <= 0 || h <= 0 {
                return;
            }
            let half = [(w / 2).max(1), (h / 2).max(1)];
            gl.active_texture(glow::TEXTURE0);
            if self.size != [w, h] {
                self.size = [w, h];
                for (i, texture) in self.textures.iter().enumerate() {
                    let [tw, th] = if i == 0 { [w, h] } else { half };
                    gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                    for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::LINEAR as i32);
                    }
                    for parameter in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                        gl.tex_parameter_i32(
                            glow::TEXTURE_2D,
                            parameter,
                            glow::CLAMP_TO_EDGE as i32,
                        );
                    }
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        tw,
                        th,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(None),
                    );
                }
            }
            // Capture only earlier paint commands, so the controls stay sharp.
            gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[0]));
            gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, w, h);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.program));
            gl.bind_vertex_array(Some(self.vao));
            gl.uniform_1_i32(gl.get_uniform_location(self.program, "source").as_ref(), 0);
            let offset = gl.get_uniform_location(self.program, "offset");
            let mut source = 0;
            for pass in 0..3 {
                let target = 1 + pass % 2;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(self.textures[target]),
                    0,
                );
                if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
                    return;
                }
                gl.viewport(0, 0, half[0], half[1]);
                let source_size = if source == 0 { [w, h] } else { half };
                let radius = (pass as f32 + 0.5) * STRENGTH * 4.0 * scale;
                gl.uniform_2_f32(
                    offset.as_ref(),
                    radius / source_size[0] as f32,
                    radius / source_size[1] as f32,
                );
                gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[source]));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                source = target;
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            gl.viewport(0, 0, w, h);
            gl.uniform_2_f32(offset.as_ref(), 0.0, 0.0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[source]));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            // egui restores viewport, program, VAO, blending and scissor after callbacks.
        }
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            for texture in self.textures {
                gl.delete_texture(texture);
            }
            gl.delete_framebuffer(self.fbo);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.program);
        }
    }
}
