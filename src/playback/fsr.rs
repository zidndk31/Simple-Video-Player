use super::gl_shaders::{FSR_EASU_FRAG_SHADER, FSR_RCAS_FRAG_SHADER, FSR_VERT_SHADER};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::num::NonZeroU32;

/// Default AMD FidelityFX RCAS sharpness stop value (`0.0` = max sharpening, `2.0` = minimal).
/// `0.2` is AMD's recommended balanced default (`exp2(-0.2) ≈ 0.8706`).
pub const DEFAULT_RCAS_SHARPNESS_STOPS: f32 = 0.2;

/// Maximum RCAS negative lobe magnitude from AMD FidelityFX FSR 1.0 (`0.25 - 1/16 = 0.1875`).
#[cfg_attr(not(test), allow(dead_code))]
pub const FSR_RCAS_LIMIT: f32 = 0.25 - (1.0 / 16.0);

/// Convert AMD RCAS sharpness stops (`0.0..=2.0`, lower = sharper) into linear shader gain `exp2(-stops)`.
pub fn rcas_sharpness_gain(stops: f32) -> f32 {
    let clamped = if stops.is_finite() {
        stops.clamp(0.0, 2.0)
    } else {
        DEFAULT_RCAS_SHARPNESS_STOPS
    };
    (-clamped).exp2()
}

/// Effective display dimensions of the coded frame after applying clockwise 90-degree rotation quarters.
pub fn rotated_dimensions(coded_w: u32, coded_h: u32, rot_quarters: u8) -> [u32; 2] {
    if rot_quarters % 2 == 1 {
        [coded_h, coded_w]
    } else {
        [coded_w, coded_h]
    }
}

/// Which FSR 1.0 stages are executed for a given `(src -> dst)` size pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsrPlan {
    /// Target is larger than source in at least one dimension: full EASU + RCAS pipeline.
    EasuAndRcas,
    /// Exact 1:1 pixel ratio: skip EASU and apply RCAS directly on the rotated source RGB texture.
    RcasDirect,
    /// Target is strictly smaller than (or equal on one axis and smaller on the other) source:
    /// downsample via hardware bilinear into an intermediate FBO, then apply RCAS.
    DownsampleAndRcas,
}

impl FsrPlan {
    /// Decide the optimal FSR 1.0 execution plan for `src` -> `dst` pixel dimensions.
    pub fn decide(src: [u32; 2], dst: [u32; 2]) -> Self {
        if dst[0] > src[0] || dst[1] > src[1] {
            Self::EasuAndRcas
        } else if dst == src {
            Self::RcasDirect
        } else {
            Self::DownsampleAndRcas
        }
    }
}

/// Live FSR 1.0 pipeline state reported to the GUI (tooltip & Info panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsrStatus {
    Off,
    Ready,
    EasuAndRcas,
    RcasOnly,
    Failed,
}

impl FsrStatus {
    pub fn info_label(self) -> &'static str {
        match self {
            Self::Off => "Off (Bilinear)",
            Self::Ready => "FSR 1.0 (Ready)",
            Self::EasuAndRcas => "FSR 1.0 (EASU + RCAS)",
            Self::RcasOnly => "FSR 1.0 (RCAS)",
            Self::Failed => "Bilinear (FSR unavailable)",
        }
    }
}

struct FboTarget {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    size: [u32; 2],
}

impl FboTarget {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let fbo = gl.create_framebuffer()?;
            let tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            Ok(Self {
                fbo,
                tex,
                size: [0, 0],
            })
        }
    }

    /// Ensure the backing RGBA8 texture has dimensions `size`, returning `Ok(true)` if reallocated.
    unsafe fn ensure_size(
        &mut self,
        gl: &glow::Context,
        size: [u32; 2],
        use_rgba8: bool,
    ) -> Result<bool, String> {
        if size[0] == 0 || size[1] == 0 {
            return Err("zero FBO dimension".to_string());
        }
        if self.size == size {
            return Ok(false);
        }
        let internal_fmt = if use_rgba8 {
            glow::RGBA8 as i32
        } else {
            glow::RGBA as i32
        };
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal_fmt,
                size[0] as i32,
                size[1] as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.bind_texture(glow::TEXTURE_2D, None);

            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.tex),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(format!("incomplete framebuffer status: 0x{status:x}"));
            }
        }
        self.size = size;
        Ok(true)
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

pub(super) struct FsQuad {
    vao: Option<glow::VertexArray>,
    vbo: glow::Buffer,
    a_pos: u32,
    a_uv: u32,
}

impl FsQuad {
    /// Non-flipped fullscreen quad: NDC `(-1,-1) -> UV (0,0)`, NDC `(1,1) -> UV (1,1)` for FBO sampling.
    pub(super) unsafe fn new(gl: &glow::Context, a_pos: u32, a_uv: u32) -> Result<Self, String> {
        let quad: [f32; 16] = [
            -1.0, 1.0, 0.0, 1.0, // top-left
            -1.0, -1.0, 0.0, 0.0, // bottom-left
            1.0, 1.0, 1.0, 1.0, // top-right
            1.0, -1.0, 1.0, 0.0, // bottom-right
        ];
        unsafe {
            let quad_bytes = std::slice::from_raw_parts(
                quad.as_ptr() as *const u8,
                std::mem::size_of_val(&quad),
            );
            let vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, quad_bytes, glow::STATIC_DRAW);

            let vao = gl.create_vertex_array().ok();
            if let Some(vao_id) = vao {
                gl.bind_vertex_array(Some(vao_id));
                bind_fs_quad_attribs(gl, vbo, a_pos, a_uv);
                gl.bind_vertex_array(None);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, None);

            Ok(Self {
                vao,
                vbo,
                a_pos,
                a_uv,
            })
        }
    }

    pub(super) unsafe fn draw(&self, gl: &glow::Context) {
        unsafe {
            if let Some(vao) = self.vao {
                gl.bind_vertex_array(Some(vao));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.bind_vertex_array(None);
            } else {
                bind_fs_quad_attribs(gl, self.vbo, self.a_pos, self.a_uv);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.disable_vertex_attrib_array(self.a_pos);
                gl.disable_vertex_attrib_array(self.a_uv);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }
        }
    }

    pub(super) unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_buffer(self.vbo);
            if let Some(vao) = self.vao {
                gl.delete_vertex_array(vao);
            }
        }
    }
}

/// OpenGL resources for AMD FidelityFX FSR 1.0 (EASU + RCAS) multipass upscaling.
pub(super) struct FsrPipeline {
    easu_program: glow::Program,
    easu_quad: FsQuad,
    easu_u_src_size: Option<glow::UniformLocation>,
    easu_u_inv_src_size: Option<glow::UniformLocation>,

    rcas_program: glow::Program,
    rcas_quad: FsQuad,
    rcas_u_inv_size: Option<glow::UniformLocation>,
    rcas_u_sharpness: Option<glow::UniformLocation>,

    fbo_src: FboTarget,
    fbo_work: FboTarget,
    use_rgba8: bool,
    sharpness_gain: f32,
    uploaded_sharpness: Option<f32>,

    src_dirty: bool,
    work_dirty: bool,
    last_plan: Option<FsrPlan>,
}

impl FsrPipeline {
    pub(super) unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let shader_version = egui_glow::ShaderVersion::get(gl);
        let version_decl = shader_version.version_declaration();
        let is_new = shader_version.is_new_shader_interface();

        let vert_src = format!(
            "{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{FSR_VERT_SHADER}",
            is_new as i32
        );
        let easu_frag_src = format!(
            "{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{FSR_EASU_FRAG_SHADER}",
            is_new as i32
        );
        let rcas_frag_src = format!(
            "{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{FSR_RCAS_FRAG_SHADER}",
            is_new as i32
        );

        unsafe {
            let easu_program = link_program(gl, &vert_src, &easu_frag_src)?;
            let rcas_program = match link_program(gl, &vert_src, &rcas_frag_src) {
                Ok(p) => p,
                Err(e) => {
                    gl.delete_program(easu_program);
                    return Err(e);
                }
            };

            let easu_a_pos = gl.get_attrib_location(easu_program, "a_pos");
            let easu_a_uv = gl.get_attrib_location(easu_program, "a_uv");
            let rcas_a_pos = gl.get_attrib_location(rcas_program, "a_pos");
            let rcas_a_uv = gl.get_attrib_location(rcas_program, "a_uv");

            let (Some(easu_a_pos), Some(easu_a_uv), Some(rcas_a_pos), Some(rcas_a_uv)) =
                (easu_a_pos, easu_a_uv, rcas_a_pos, rcas_a_uv)
            else {
                gl.delete_program(easu_program);
                gl.delete_program(rcas_program);
                return Err("missing FSR vertex attributes".to_string());
            };

            let easu_quad = match FsQuad::new(gl, easu_a_pos, easu_a_uv) {
                Ok(q) => q,
                Err(e) => {
                    gl.delete_program(easu_program);
                    gl.delete_program(rcas_program);
                    return Err(e);
                }
            };
            let rcas_quad = match FsQuad::new(gl, rcas_a_pos, rcas_a_uv) {
                Ok(q) => q,
                Err(e) => {
                    easu_quad.destroy(gl);
                    gl.delete_program(easu_program);
                    gl.delete_program(rcas_program);
                    return Err(e);
                }
            };

            let fbo_src = match FboTarget::new(gl) {
                Ok(f) => f,
                Err(e) => {
                    easu_quad.destroy(gl);
                    rcas_quad.destroy(gl);
                    gl.delete_program(easu_program);
                    gl.delete_program(rcas_program);
                    return Err(e);
                }
            };
            let fbo_work = match FboTarget::new(gl) {
                Ok(f) => f,
                Err(e) => {
                    fbo_src.destroy(gl);
                    easu_quad.destroy(gl);
                    rcas_quad.destroy(gl);
                    gl.delete_program(easu_program);
                    gl.delete_program(rcas_program);
                    return Err(e);
                }
            };

            let easu_u_tex = gl.get_uniform_location(easu_program, "u_tex");
            let easu_u_src_size = gl.get_uniform_location(easu_program, "u_src_size");
            let easu_u_inv_src_size = gl.get_uniform_location(easu_program, "u_inv_src_size");

            gl.use_program(Some(easu_program));
            gl.uniform_1_i32(easu_u_tex.as_ref(), 0);

            let rcas_u_tex = gl.get_uniform_location(rcas_program, "u_tex");
            let rcas_u_inv_size = gl.get_uniform_location(rcas_program, "u_inv_size");
            let rcas_u_sharpness = gl.get_uniform_location(rcas_program, "u_sharpness");

            gl.use_program(Some(rcas_program));
            gl.uniform_1_i32(rcas_u_tex.as_ref(), 0);
            gl.use_program(None);

            Ok(Self {
                easu_program,
                easu_quad,
                easu_u_src_size,
                easu_u_inv_src_size,
                rcas_program,
                rcas_quad,
                rcas_u_inv_size,
                rcas_u_sharpness,
                fbo_src,
                fbo_work,
                use_rgba8: is_new,
                sharpness_gain: rcas_sharpness_gain(DEFAULT_RCAS_SHARPNESS_STOPS),
                uploaded_sharpness: None,
                src_dirty: true,
                work_dirty: true,
                last_plan: None,
            })
        }
    }

    pub(super) fn mark_dirty(&mut self) {
        self.src_dirty = true;
        self.work_dirty = true;
    }

    /// Execute the FSR 1.0 multipass pipeline, writing the final image into the currently bound
    /// framebuffer (`prev_fbo`) at `viewport_px` with `clip_px` scissoring.
    ///
    /// `draw_yuv` must render the current YUV frame (with rotation & color conversion) into the
    /// currently bound FBO at the already-configured viewport.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn render<F>(
        &mut self,
        gl: &glow::Context,
        src_size: [u32; 2],
        viewport_px: [i32; 4],
        clip_px: [i32; 4],
        mut draw_yuv: F,
    ) -> Result<FsrStatus, String>
    where
        F: FnMut(&glow::Context),
    {
        let dst_size = [viewport_px[2] as u32, viewport_px[3] as u32];
        let plan = FsrPlan::decide(src_size, dst_size);
        if self.last_plan != Some(plan) {
            self.src_dirty = true;
            self.work_dirty = true;
            self.last_plan = Some(plan);
        }

        // Preserve whatever framebuffer egui_glow was rendering into (normally default FBO 0).
        let prev_fbo = unsafe { current_framebuffer(gl) };

        let result = (|| -> Result<FsrStatus, String> {
            unsafe {
                gl.disable(glow::BLEND);
                gl.disable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                gl.disable(glow::SCISSOR_TEST);
            }

            let (rcas_input_tex, rcas_input_size, status) = match plan {
                FsrPlan::EasuAndRcas => {
                    let src_reallocated =
                        unsafe { self.fbo_src.ensure_size(gl, src_size, self.use_rgba8)? };
                    if src_reallocated || self.src_dirty {
                        unsafe {
                            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_src.fbo));
                            gl.viewport(0, 0, src_size[0] as i32, src_size[1] as i32);
                            draw_yuv(gl);
                        }
                        self.src_dirty = false;
                        self.work_dirty = true;
                    }

                    let work_reallocated =
                        unsafe { self.fbo_work.ensure_size(gl, dst_size, self.use_rgba8)? };
                    if work_reallocated || self.work_dirty {
                        unsafe {
                            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_work.fbo));
                            gl.viewport(0, 0, dst_size[0] as i32, dst_size[1] as i32);
                            gl.use_program(Some(self.easu_program));
                            gl.uniform_2_f32(
                                self.easu_u_src_size.as_ref(),
                                src_size[0] as f32,
                                src_size[1] as f32,
                            );
                            gl.uniform_2_f32(
                                self.easu_u_inv_src_size.as_ref(),
                                1.0_f32 / src_size[0] as f32,
                                1.0_f32 / src_size[1] as f32,
                            );
                            gl.active_texture(glow::TEXTURE0);
                            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_src.tex));
                            self.easu_quad.draw(gl);
                        }
                        self.work_dirty = false;
                    }

                    (self.fbo_work.tex, dst_size, FsrStatus::EasuAndRcas)
                }
                FsrPlan::RcasDirect => {
                    let src_reallocated =
                        unsafe { self.fbo_src.ensure_size(gl, src_size, self.use_rgba8)? };
                    if src_reallocated || self.src_dirty {
                        unsafe {
                            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_src.fbo));
                            gl.viewport(0, 0, src_size[0] as i32, src_size[1] as i32);
                            draw_yuv(gl);
                        }
                        self.src_dirty = false;
                    }
                    (self.fbo_src.tex, src_size, FsrStatus::RcasOnly)
                }
                FsrPlan::DownsampleAndRcas => {
                    let work_reallocated =
                        unsafe { self.fbo_work.ensure_size(gl, dst_size, self.use_rgba8)? };
                    if work_reallocated || self.work_dirty {
                        unsafe {
                            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_work.fbo));
                            gl.viewport(0, 0, dst_size[0] as i32, dst_size[1] as i32);
                            draw_yuv(gl);
                        }
                        self.work_dirty = false;
                    }
                    (self.fbo_work.tex, dst_size, FsrStatus::RcasOnly)
                }
            };

            // Final pass: RCAS onto the target screen framebuffer with egui viewport & scissor.
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
                gl.viewport(viewport_px[0], viewport_px[1], viewport_px[2], viewport_px[3]);
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(clip_px[0], clip_px[1], clip_px[2], clip_px[3]);

                gl.use_program(Some(self.rcas_program));
                gl.uniform_2_f32(
                    self.rcas_u_inv_size.as_ref(),
                    1.0_f32 / rcas_input_size[0] as f32,
                    1.0_f32 / rcas_input_size[1] as f32,
                );
                if self.uploaded_sharpness != Some(self.sharpness_gain) {
                    gl.uniform_1_f32(self.rcas_u_sharpness.as_ref(), self.sharpness_gain);
                    self.uploaded_sharpness = Some(self.sharpness_gain);
                }

                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(rcas_input_tex));
                self.rcas_quad.draw(gl);
            }

            Ok(status)
        })();

        // Always restore previous framebuffer binding even if an intermediate FBO allocation failed.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
        }

        result
    }

    pub(super) unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            self.fbo_src.destroy(gl);
            self.fbo_work.destroy(gl);
            self.easu_quad.destroy(gl);
            self.rcas_quad.destroy(gl);
            gl.delete_program(self.easu_program);
            gl.delete_program(self.rcas_program);
        }
    }
}

pub(super) unsafe fn current_framebuffer(gl: &glow::Context) -> Option<glow::Framebuffer> {
    let raw = unsafe { gl.get_parameter_i32(glow::FRAMEBUFFER_BINDING) };
    if raw > 0 {
        NonZeroU32::new(raw as u32).map(glow::NativeFramebuffer)
    } else {
        None
    }
}

pub(super) unsafe fn bind_fs_quad_attribs(
    gl: &glow::Context,
    vbo: glow::Buffer,
    a_pos: u32,
    a_uv: u32,
) {
    let stride = (4 * std::mem::size_of::<f32>()) as i32;
    let uv_offset = (2 * std::mem::size_of::<f32>()) as i32;
    unsafe {
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.enable_vertex_attrib_array(a_pos);
        gl.vertex_attrib_pointer_f32(a_pos, 2, glow::FLOAT, false, stride, 0);
        gl.enable_vertex_attrib_array(a_uv);
        gl.vertex_attrib_pointer_f32(a_uv, 2, glow::FLOAT, false, stride, uv_offset);
    }
}

unsafe fn compile_shader(
    gl: &glow::Context,
    shader_type: u32,
    source: &str,
) -> Result<glow::Shader, String> {
    unsafe {
        let shader = gl.create_shader(shader_type)?;
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if gl.get_shader_compile_status(shader) {
            Ok(shader)
        } else {
            let log = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            Err(log)
        }
    }
}

pub(super) unsafe fn link_program(
    gl: &glow::Context,
    vert_src: &str,
    frag_src: &str,
) -> Result<glow::Program, String> {
    unsafe {
        let vert = compile_shader(gl, glow::VERTEX_SHADER, vert_src)?;
        let frag = match compile_shader(gl, glow::FRAGMENT_SHADER, frag_src) {
            Ok(s) => s,
            Err(e) => {
                gl.delete_shader(vert);
                return Err(e);
            }
        };
        let program = gl.create_program()?;
        gl.attach_shader(program, vert);
        gl.attach_shader(program, frag);
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        gl.detach_shader(program, vert);
        gl.detach_shader(program, frag);
        gl.delete_shader(vert);
        gl.delete_shader(frag);
        if !linked {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(log);
        }
        Ok(program)
    }
}

#[cfg(test)]
#[path = "../../tests/playback/fsr_tests.rs"]
mod tests;
