use crate::ffmpeg::MediaInfo;
use crate::player::{FramePool, VideoFrame};
use eframe::egui;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::sync::{Arc, Mutex};

/// Precomputed YCbCr -> sRGB conversion coefficients uploaded as fragment shader uniforms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct YuvColorParams {
    /// `(y_offset, y_scale, uv_offset, uv_scale)`
    pub yuv_scale: [f32; 4],
    /// `(cr_v, cg_u, cg_v, cb_u)`
    pub chroma_coeffs: [f32; 4],
}

impl Default for YuvColorParams {
    fn default() -> Self {
        Self::bt709_limited()
    }
}

impl YuvColorParams {
    pub fn bt709_limited() -> Self {
        Self::build(0.2126, 0.0722, false)
    }

    pub fn from_media(info: &MediaInfo) -> Self {
        let full_range = info
            .color_range
            .as_deref()
            .is_some_and(|r| {
                let lower = r.to_ascii_lowercase();
                lower == "pc" || lower == "full" || lower == "jpeg"
            })
            || info
                .pix_fmt
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().starts_with("yuvj"));

        let (kr, kb) = match info
            .color_space
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("bt2020nc" | "bt2020_ncl" | "bt2020c" | "bt2020_cl" | "bt2020") => {
                (0.2627, 0.0593)
            }
            Some("bt470bg" | "smpte170m" | "bt601") => (0.2990, 0.1140),
            Some("smpte240m") => (0.2120, 0.0870),
            Some("bt709") => (0.2126, 0.0722),
            _ => {
                // Default to BT.709 for HD/FHD/4K/8K, BT.601 for SD.
                let long_side = info.width.max(info.height);
                let short_side = info.width.min(info.height);
                if long_side >= 1280 || short_side >= 720 {
                    (0.2126, 0.0722)
                } else {
                    (0.2990, 0.1140)
                }
            }
        };

        Self::build(kr, kb, full_range)
    }

    fn build(kr: f32, kb: f32, full_range: bool) -> Self {
        let kg = 1.0 - kr - kb;
        let cr_v = 2.0 * (1.0 - kr);
        let cb_u = 2.0 * (1.0 - kb);
        let cg_u = -(2.0 * kb * (1.0 - kb)) / kg;
        let cg_v = -(2.0 * kr * (1.0 - kr)) / kg;

        let yuv_scale = if full_range {
            [0.0, 1.0, 128.0 / 255.0, 255.0 / 254.0]
        } else {
            [16.0 / 255.0, 255.0 / 219.0, 128.0 / 255.0, 255.0 / 224.0]
        };

        Self {
            yuv_scale,
            chroma_coeffs: [cr_v, cg_u, cg_v, cb_u],
        }
    }

    #[cfg(test)]
    fn eval_rgb(&self, y_byte: u8, u_byte: u8, v_byte: u8) -> [f32; 3] {
        let y_raw = y_byte as f32 / 255.0;
        let u_raw = u_byte as f32 / 255.0;
        let v_raw = v_byte as f32 / 255.0;
        let y = (y_raw - self.yuv_scale[0]) * self.yuv_scale[1];
        let u = (u_raw - self.yuv_scale[2]) * self.yuv_scale[3];
        let v = (v_raw - self.yuv_scale[2]) * self.yuv_scale[3];
        [
            (y + self.chroma_coeffs[0] * v).clamp(0.0, 1.0),
            (y + self.chroma_coeffs[1] * u + self.chroma_coeffs[2] * v).clamp(0.0, 1.0),
            (y + self.chroma_coeffs[3] * u).clamp(0.0, 1.0),
        ]
    }
}

/// Convert clockwise 90-degree rotation quarters (`0..=3`) into `(cos, sin)` for UV rotation.
pub fn rotation_quarters_cos_sin(quarters: u8) -> [f32; 2] {
    match quarters % 4 {
        0 => [1.0, 0.0],
        1 => [0.0, 1.0],
        2 => [-1.0, 0.0],
        _ => [0.0, -1.0],
    }
}

/// Rotate screen UV `(u, v)` around `(0.5, 0.5)` to sample a raw coded frame rotated clockwise by `quarters * 90°`.
#[cfg(test)]
fn rotate_uv_clockwise(uv: [f32; 2], quarters: u8) -> [f32; 2] {
    let [c, s] = rotation_quarters_cos_sin(quarters);
    let dx = uv[0] - 0.5;
    let dy = uv[1] - 0.5;
    [0.5 + c * dx + s * dy, 0.5 - s * dx + c * dy]
}

struct GlResources {
    program: glow::Program,
    vao: Option<glow::VertexArray>,
    vbo: glow::Buffer,
    a_pos: u32,
    a_uv: u32,
    u_rot_cs: Option<glow::UniformLocation>,
    u_yuv_scale: Option<glow::UniformLocation>,
    u_chroma_coeffs: Option<glow::UniformLocation>,
    tex_y: glow::Texture,
    tex_u: glow::Texture,
    tex_v: glow::Texture,
    use_r8: bool,
    allocated_size: [u32; 2],
    uploaded_color: Option<YuvColorParams>,
    uploaded_rot_quarters: Option<u8>,
}

/// GPU-accelerated planar `yuv420p` video renderer backed by three single-channel OpenGL textures.
pub struct YuvGlRenderer {
    gl_res: Option<GlResources>,
    init_failed: bool,
    pending_frame: Option<(VideoFrame, Option<FramePool>)>,
    has_uploaded_frame: bool,
    frame_size: [u32; 2],
    color_params: YuvColorParams,
    rotation_quarters: u8,
}

impl YuvGlRenderer {
    pub fn new(gl: Option<&Arc<glow::Context>>) -> Arc<Mutex<Self>> {
        let mut renderer = Self {
            gl_res: None,
            init_failed: false,
            pending_frame: None,
            has_uploaded_frame: false,
            frame_size: [0, 0],
            color_params: YuvColorParams::default(),
            rotation_quarters: 0,
        };
        if let Some(gl) = gl {
            renderer.ensure_gl(gl);
        }
        Arc::new(Mutex::new(renderer))
    }

    /// Reset displayed frame state when opening a new media file and update its YCbCr color matrix.
    pub fn reset_for_media(&mut self, info: &MediaInfo) {
        if let Some((old, Some(pool))) = self.pending_frame.take() {
            crate::player::release_frame_buffer(&pool, old.data);
        }
        self.pending_frame = None;
        self.has_uploaded_frame = false;
        let cw = if info.coded_width > 0 {
            info.coded_width
        } else {
            info.width
        };
        let ch = if info.coded_height > 0 {
            info.coded_height
        } else {
            info.height
        };
        self.frame_size = [cw, ch];
        self.color_params = YuvColorParams::from_media(info);
        self.rotation_quarters = info.rotation_quarters % 4;
    }

    /// Update the total clockwise 90-degree rotation quarters (`0..=3`).
    pub fn set_rotation_quarters(&mut self, quarters: u8) {
        self.rotation_quarters = quarters % 4;
    }

    /// Queue the newest decoded YUV frame for GPU upload on the next render pass.
    /// If an older frame had not been uploaded yet, its buffer is immediately returned to `pool`.
    pub fn queue_frame(&mut self, frame: VideoFrame, pool: FramePool) {
        self.frame_size = [frame.width, frame.height];
        if let Some((old, Some(old_pool))) = self.pending_frame.replace((frame, Some(pool))) {
            crate::player::release_frame_buffer(&old_pool, old.data);
        }
    }

    /// True once at least one frame has been queued or uploaded for the current video.
    pub fn has_frame(&self) -> bool {
        self.has_uploaded_frame || self.pending_frame.is_some()
    }

    pub fn paint(&mut self, info: &egui::PaintCallbackInfo, gl: &glow::Context) {
        if !self.ensure_gl(gl) {
            return;
        }

        if let Some((frame, pool)) = self.pending_frame.take() {
            if let Some(res) = self.gl_res.as_mut() {
                unsafe {
                    upload_yuv_planes(gl, res, &frame);
                }
                self.has_uploaded_frame = true;
            }
            if let Some(pool) = pool {
                crate::player::release_frame_buffer(&pool, frame.data);
            }
        }

        if !self.has_uploaded_frame {
            return;
        }

        let viewport_px = info.viewport_in_pixels();
        let clip_px = info.clip_rect_in_pixels();
        if viewport_px.width_px <= 0
            || viewport_px.height_px <= 0
            || clip_px.width_px <= 0
            || clip_px.height_px <= 0
        {
            return;
        }

        let Some(res) = self.gl_res.as_mut() else {
            return;
        };

        let rot_q = self.rotation_quarters % 4;

        unsafe {
            gl.viewport(
                viewport_px.left_px,
                viewport_px.from_bottom_px,
                viewport_px.width_px,
                viewport_px.height_px,
            );
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip_px.left_px,
                clip_px.from_bottom_px,
                clip_px.width_px,
                clip_px.height_px,
            );

            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);

            gl.use_program(Some(res.program));

            if res.uploaded_rot_quarters != Some(rot_q) {
                let [c, s] = rotation_quarters_cos_sin(rot_q);
                gl.uniform_2_f32(res.u_rot_cs.as_ref(), c, s);
                res.uploaded_rot_quarters = Some(rot_q);
            }

            if res.uploaded_color != Some(self.color_params) {
                let s = self.color_params.yuv_scale;
                gl.uniform_4_f32(res.u_yuv_scale.as_ref(), s[0], s[1], s[2], s[3]);
                let c = self.color_params.chroma_coeffs;
                gl.uniform_4_f32(res.u_chroma_coeffs.as_ref(), c[0], c[1], c[2], c[3]);
                res.uploaded_color = Some(self.color_params);
            }

            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(res.tex_y));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(res.tex_u));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(res.tex_v));

            if let Some(vao) = res.vao {
                gl.bind_vertex_array(Some(vao));
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.bind_vertex_array(None);
            } else {
                bind_quad_attribs(gl, res.vbo, res.a_pos, res.a_uv);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                gl.disable_vertex_attrib_array(res.a_pos);
                gl.disable_vertex_attrib_array(res.a_uv);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
            }

            // Restore GL state expected by subsequent `egui_glow` primitives (overlays, toasts, borders).
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.enable(glow::BLEND);
        }
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(res) = self.gl_res.take() {
            unsafe {
                gl.delete_texture(res.tex_y);
                gl.delete_texture(res.tex_u);
                gl.delete_texture(res.tex_v);
                gl.delete_buffer(res.vbo);
                if let Some(vao) = res.vao {
                    gl.delete_vertex_array(vao);
                }
                gl.delete_program(res.program);
            }
        }
    }

    fn ensure_gl(&mut self, gl: &glow::Context) -> bool {
        if self.gl_res.is_some() {
            return true;
        }
        if self.init_failed {
            return false;
        }
        match unsafe { init_gl_resources(gl) } {
            Ok(res) => {
                self.gl_res = Some(res);
                true
            }
            Err(_) => {
                self.init_failed = true;
                false
            }
        }
    }
}

/// Build an `egui::PaintCallback` that renders the current YUV video frame into `target_rect`.
pub fn build_paint_callback(
    target_rect: egui::Rect,
    renderer: &Arc<Mutex<YuvGlRenderer>>,
) -> egui::PaintCallback {
    let renderer = Arc::clone(renderer);
    egui::PaintCallback {
        rect: target_rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            if let Ok(mut guard) = renderer.lock() {
                guard.paint(&info, painter.gl());
            }
        })),
    }
}

unsafe fn init_gl_resources(gl: &glow::Context) -> Result<GlResources, String> {
    let shader_version = egui_glow::ShaderVersion::get(gl);
    let version_decl = shader_version.version_declaration();
    let is_new = shader_version.is_new_shader_interface();

    let vert_src = format!(
        "{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{VERT_SHADER}",
        is_new as i32
    );
    let frag_src = format!(
        "{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{FRAG_SHADER}",
        is_new as i32
    );

    unsafe {
        let vert = compile_shader(gl, glow::VERTEX_SHADER, &vert_src)?;
        let frag = compile_shader(gl, glow::FRAGMENT_SHADER, &frag_src)?;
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

        let a_pos = gl
            .get_attrib_location(program, "a_pos")
            .ok_or_else(|| "missing a_pos".to_string())?;
        let a_uv = gl
            .get_attrib_location(program, "a_uv")
            .ok_or_else(|| "missing a_uv".to_string())?;

        // Interleaved fullscreen quad: (ndc_x, ndc_y, u, v)
        // Top of video (row 0) maps to v=0.0 at NDC y=+1.0.
        let quad: [f32; 16] = [
            -1.0, 1.0, 0.0, 0.0, // top-left
            -1.0, -1.0, 0.0, 1.0, // bottom-left
            1.0, 1.0, 1.0, 0.0, // top-right
            1.0, -1.0, 1.0, 1.0, // bottom-right
        ];
        let quad_bytes: &[u8] = std::slice::from_raw_parts(
            quad.as_ptr() as *const u8,
            std::mem::size_of_val(&quad),
        );

        let vbo = gl.create_buffer()?;
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, quad_bytes, glow::STATIC_DRAW);

        let vao = gl.create_vertex_array().ok();
        if let Some(vao_id) = vao {
            gl.bind_vertex_array(Some(vao_id));
            bind_quad_attribs(gl, vbo, a_pos, a_uv);
            gl.bind_vertex_array(None);
        }
        gl.bind_buffer(glow::ARRAY_BUFFER, None);

        let tex_y = create_plane_texture(gl)?;
        let tex_u = create_plane_texture(gl)?;
        let tex_v = create_plane_texture(gl)?;

        let u_tex_y = gl.get_uniform_location(program, "u_tex_y");
        let u_tex_u = gl.get_uniform_location(program, "u_tex_u");
        let u_tex_v = gl.get_uniform_location(program, "u_tex_v");
        let u_rot_cs = gl.get_uniform_location(program, "u_rot_cs");
        let u_yuv_scale = gl.get_uniform_location(program, "u_yuv_scale");
        let u_chroma_coeffs = gl.get_uniform_location(program, "u_chroma_coeffs");

        // Sampler unit bindings never change across frames, so bind them once at init.
        gl.use_program(Some(program));
        gl.uniform_1_i32(u_tex_y.as_ref(), 0);
        gl.uniform_1_i32(u_tex_u.as_ref(), 1);
        gl.uniform_1_i32(u_tex_v.as_ref(), 2);
        gl.uniform_2_f32(u_rot_cs.as_ref(), 1.0, 0.0);
        gl.use_program(None);

        Ok(GlResources {
            program,
            vao,
            vbo,
            a_pos,
            a_uv,
            u_rot_cs,
            u_yuv_scale,
            u_chroma_coeffs,
            tex_y,
            tex_u,
            tex_v,
            use_r8: is_new,
            allocated_size: [0, 0],
            uploaded_color: None,
            uploaded_rot_quarters: Some(0),
        })
    }
}

unsafe fn bind_quad_attribs(gl: &glow::Context, vbo: glow::Buffer, a_pos: u32, a_uv: u32) {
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

unsafe fn create_plane_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
    unsafe {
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
        Ok(tex)
    }
}

unsafe fn upload_yuv_planes(gl: &glow::Context, res: &mut GlResources, frame: &VideoFrame) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let cw = w.div_ceil(2);
    let ch = h.div_ceil(2);
    let y_len = w * h;
    let uv_len = cw * ch;
    if frame.data.len() < y_len + 2 * uv_len || w == 0 || h == 0 {
        return;
    }

    let y_plane = &frame.data[..y_len];
    let u_plane = &frame.data[y_len..y_len + uv_len];
    let v_plane = &frame.data[y_len + uv_len..y_len + 2 * uv_len];

    let (internal_fmt, pixel_fmt) = if res.use_r8 {
        (glow::R8 as i32, glow::RED)
    } else {
        (glow::LUMINANCE as i32, glow::LUMINANCE)
    };

    let reallocate = res.allocated_size != [frame.width, frame.height];

    unsafe {
        gl.active_texture(glow::TEXTURE0);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        if res.use_r8 {
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }

        upload_single_plane(
            gl,
            res.tex_y,
            w as i32,
            h as i32,
            internal_fmt,
            pixel_fmt,
            y_plane,
            reallocate,
        );
        upload_single_plane(
            gl,
            res.tex_u,
            cw as i32,
            ch as i32,
            internal_fmt,
            pixel_fmt,
            u_plane,
            reallocate,
        );
        upload_single_plane(
            gl,
            res.tex_v,
            cw as i32,
            ch as i32,
            internal_fmt,
            pixel_fmt,
            v_plane,
            reallocate,
        );

        gl.bind_texture(glow::TEXTURE_2D, None);
    }

    res.allocated_size = [frame.width, frame.height];
}

#[allow(clippy::too_many_arguments)]
unsafe fn upload_single_plane(
    gl: &glow::Context,
    tex: glow::Texture,
    w: i32,
    h: i32,
    internal_fmt: i32,
    pixel_fmt: u32,
    bytes: &[u8],
    reallocate: bool,
) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        if reallocate {
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal_fmt,
                w,
                h,
                0,
                pixel_fmt,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(bytes)),
            );
        } else {
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                0,
                w,
                h,
                pixel_fmt,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(bytes)),
            );
        }
    }
}

const VERT_SHADER: &str = r#"
uniform vec2 u_rot_cs;

#if NEW_SHADER_INTERFACE
    in vec2 a_pos;
    in vec2 a_uv;
    out vec2 v_uv;
#else
    attribute vec2 a_pos;
    attribute vec2 a_uv;
    varying vec2 v_uv;
#endif

void main() {
    vec2 d = a_uv - vec2(0.5, 0.5);
    v_uv = vec2(
        0.5 + u_rot_cs.x * d.x + u_rot_cs.y * d.y,
        0.5 - u_rot_cs.y * d.x + u_rot_cs.x * d.y
    );
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

const FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision mediump float;
#endif

uniform sampler2D u_tex_y;
uniform sampler2D u_tex_u;
uniform sampler2D u_tex_v;
uniform vec4 u_yuv_scale;
uniform vec4 u_chroma_coeffs;

#if NEW_SHADER_INTERFACE
    in vec2 v_uv;
    out vec4 f_color;
    #define SAMPLE2D texture
    #define OUT_COLOR f_color
#else
    varying vec2 v_uv;
    #define SAMPLE2D texture2D
    #define OUT_COLOR gl_FragColor
#endif

void main() {
    float y_raw = SAMPLE2D(u_tex_y, v_uv).r;
    float u_raw = SAMPLE2D(u_tex_u, v_uv).r;
    float v_raw = SAMPLE2D(u_tex_v, v_uv).r;

    float y = (y_raw - u_yuv_scale.x) * u_yuv_scale.y;
    float u = (u_raw - u_yuv_scale.z) * u_yuv_scale.w;
    float v = (v_raw - u_yuv_scale.z) * u_yuv_scale.w;

    vec3 rgb = vec3(
        y + u_chroma_coeffs.x * v,
        y + u_chroma_coeffs.y * u + u_chroma_coeffs.z * v,
        y + u_chroma_coeffs.w * u
    );

    OUT_COLOR = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample_media(w: u32, h: u32, space: Option<&str>, range: Option<&str>) -> MediaInfo {
        MediaInfo {
            path: PathBuf::new(),
            file_name: "sample.mp4".into(),
            container: "MP4".into(),
            file_size: 0,
            duration: 10.0,
            bit_rate: None,
            width: w,
            height: h,
            coded_width: w,
            coded_height: h,
            rotation_quarters: 0,
            fps: 30.0,
            video_codec: "H264".into(),
            video_profile: None,
            pix_fmt: Some("yuv420p".into()),
            color_space: space.map(str::to_string),
            color_range: range.map(str::to_string),
            video_bitrate: None,
            has_audio: false,
            audio_codec: None,
            sample_rate: None,
            channels: None,
            audio_bitrate: None,
            keyframes: Vec::new(),
        }
    }

    #[test]
    fn test_bt709_limited_reference_levels() {
        let p = YuvColorParams::from_media(&sample_media(3840, 2160, None, Some("tv")));
        let black = p.eval_rgb(16, 128, 128);
        assert!(black.iter().all(|&c| c.abs() < 1e-5));

        let white = p.eval_rgb(235, 128, 128);
        assert!(white.iter().all(|&c| (c - 1.0).abs() < 1e-5));

        let gray = p.eval_rgb(126, 128, 128);
        assert!((gray[0] - gray[1]).abs() < 1e-5 && (gray[1] - gray[2]).abs() < 1e-5);
    }

    #[test]
    fn test_full_range_and_bt2020_detection() {
        let full = YuvColorParams::from_media(&sample_media(1920, 1080, Some("bt709"), Some("pc")));
        let black = full.eval_rgb(0, 128, 128);
        let white = full.eval_rgb(255, 128, 128);
        assert!(black.iter().all(|&c| c.abs() < 1e-5));
        assert!(white.iter().all(|&c| (c - 1.0).abs() < 1e-5));

        let uhd = YuvColorParams::from_media(&sample_media(
            3840,
            2160,
            Some("bt2020nc"),
            Some("tv"),
        ));
        assert_ne!(uhd.chroma_coeffs, full.chroma_coeffs);
    }

    #[test]
    fn test_uv_clockwise_rotation_matches_ffmpeg_display_matrix() {
        // 90° CW (`quarters = 1`): top-left of screen (0,0) samples bottom-left of coded frame (0,1);
        // top-right of screen (1,0) samples top-left of coded frame (0,0).
        let tl_90 = rotate_uv_clockwise([0.0, 0.0], 1);
        let tr_90 = rotate_uv_clockwise([1.0, 0.0], 1);
        let bl_90 = rotate_uv_clockwise([0.0, 1.0], 1);
        let br_90 = rotate_uv_clockwise([1.0, 1.0], 1);
        assert!((tl_90[0] - 0.0).abs() < 1e-6 && (tl_90[1] - 1.0).abs() < 1e-6);
        assert!((tr_90[0] - 0.0).abs() < 1e-6 && (tr_90[1] - 0.0).abs() < 1e-6);
        assert!((bl_90[0] - 1.0).abs() < 1e-6 && (bl_90[1] - 1.0).abs() < 1e-6);
        assert!((br_90[0] - 1.0).abs() < 1e-6 && (br_90[1] - 0.0).abs() < 1e-6);

        // 270° CW / 90° CCW (`quarters = 3`): top-left of screen (0,0) samples top-right of coded frame (1,0).
        let tl_270 = rotate_uv_clockwise([0.0, 0.0], 3);
        assert!((tl_270[0] - 1.0).abs() < 1e-6 && (tl_270[1] - 0.0).abs() < 1e-6);

        // 180° (`quarters = 2`): top-left of screen (0,0) samples bottom-right of coded frame (1,1).
        let tl_180 = rotate_uv_clockwise([0.0, 0.0], 2);
        assert!((tl_180[0] - 1.0).abs() < 1e-6 && (tl_180[1] - 1.0).abs() < 1e-6);
    }
}
