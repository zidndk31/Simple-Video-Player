use super::clock::{release_frame_buffer, FramePool, VideoFrame};
use super::fsr::{
    bind_fs_quad_attribs, link_program, rotated_dimensions, FsrPipeline, FsrStatus,
};
use super::gl_shaders::{FRAG_SHADER, VERT_SHADER};
use crate::ffmpeg::MediaInfo;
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

/// GPU-accelerated planar `yuv420p` video renderer backed by three single-channel OpenGL textures,
/// with optional AMD FidelityFX FSR 1.0 (EASU + RCAS) multipass upscaling.
pub struct YuvGlRenderer {
    gl_res: Option<GlResources>,
    init_failed: bool,
    fsr_pipeline: Option<FsrPipeline>,
    fsr_init_failed: bool,
    fsr_enabled: bool,
    fsr_status: FsrStatus,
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
            fsr_pipeline: None,
            fsr_init_failed: false,
            fsr_enabled: false,
            fsr_status: FsrStatus::Off,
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
            release_frame_buffer(&pool, old.data);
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
        if let Some(fsr) = self.fsr_pipeline.as_mut() {
            fsr.mark_dirty();
        }
        if self.fsr_enabled && !self.fsr_init_failed {
            self.fsr_status = FsrStatus::Ready;
        }
    }

    /// Update the total clockwise 90-degree rotation quarters (`0..=3`).
    pub fn set_rotation_quarters(&mut self, quarters: u8) {
        let next = quarters % 4;
        if self.rotation_quarters != next {
            self.rotation_quarters = next;
            if let Some(fsr) = self.fsr_pipeline.as_mut() {
                fsr.mark_dirty();
            }
        }
    }

    /// Toggle AMD FidelityFX FSR 1.0 (EASU + RCAS) upscaling.
    pub fn set_fsr_enabled(&mut self, enabled: bool) {
        self.fsr_enabled = enabled;
        self.fsr_status = if !enabled {
            FsrStatus::Off
        } else if self.fsr_init_failed {
            FsrStatus::Failed
        } else {
            FsrStatus::Ready
        };
        if let Some(fsr) = self.fsr_pipeline.as_mut() {
            fsr.mark_dirty();
        }
    }

    pub fn is_fsr_enabled(&self) -> bool {
        self.fsr_enabled
    }

    pub fn fsr_status(&self) -> FsrStatus {
        self.fsr_status
    }

    /// Queue the newest decoded YUV frame for GPU upload on the next render pass.
    /// If an older frame had not been uploaded yet, its buffer is immediately returned to `pool`.
    pub fn queue_frame(&mut self, frame: VideoFrame, pool: FramePool) {
        self.frame_size = [frame.width, frame.height];
        if let Some((old, Some(old_pool))) = self.pending_frame.replace((frame, Some(pool))) {
            release_frame_buffer(&old_pool, old.data);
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
                if let Some(fsr) = self.fsr_pipeline.as_mut() {
                    fsr.mark_dirty();
                }
            }
            if let Some(pool) = pool {
                release_frame_buffer(&pool, frame.data);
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

        let rot_q = self.rotation_quarters % 4;
        let color_params = self.color_params;

        let mut rendered_with_fsr = false;
        if self.fsr_enabled && !self.fsr_init_failed {
            if self.fsr_pipeline.is_none() {
                match unsafe { FsrPipeline::new(gl) } {
                    Ok(pipe) => self.fsr_pipeline = Some(pipe),
                    Err(_) => {
                        self.fsr_init_failed = true;
                        self.fsr_status = FsrStatus::Failed;
                    }
                }
            }
            if let (Some(fsr), Some(res)) = (self.fsr_pipeline.as_mut(), self.gl_res.as_mut()) {
                let src_size =
                    rotated_dimensions(res.allocated_size[0], res.allocated_size[1], rot_q);
                let vp = [
                    viewport_px.left_px,
                    viewport_px.from_bottom_px,
                    viewport_px.width_px,
                    viewport_px.height_px,
                ];
                let clip = [
                    clip_px.left_px,
                    clip_px.from_bottom_px,
                    clip_px.width_px,
                    clip_px.height_px,
                ];
                match unsafe {
                    fsr.render(gl, src_size, vp, clip, |gl| {
                        draw_yuv_quad(gl, res, rot_q, color_params);
                    })
                } {
                    Ok(status) => {
                        self.fsr_status = status;
                        rendered_with_fsr = true;
                    }
                    Err(_) => {
                        self.fsr_init_failed = true;
                        self.fsr_status = FsrStatus::Failed;
                    }
                }
            }
        }

        unsafe {
            if !rendered_with_fsr {
                let Some(res) = self.gl_res.as_mut() else {
                    return;
                };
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

                draw_yuv_quad(gl, res, rot_q, color_params);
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
        if let Some(fsr) = self.fsr_pipeline.take() {
            unsafe {
                fsr.destroy(gl);
            }
        }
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

unsafe fn draw_yuv_quad(
    gl: &glow::Context,
    res: &mut GlResources,
    rot_q: u8,
    color_params: YuvColorParams,
) {
    unsafe {
        gl.use_program(Some(res.program));

        if res.uploaded_rot_quarters != Some(rot_q) {
            let [c, s] = rotation_quarters_cos_sin(rot_q);
            gl.uniform_2_f32(res.u_rot_cs.as_ref(), c, s);
            res.uploaded_rot_quarters = Some(rot_q);
        }

        if res.uploaded_color != Some(color_params) {
            let s = color_params.yuv_scale;
            gl.uniform_4_f32(res.u_yuv_scale.as_ref(), s[0], s[1], s[2], s[3]);
            let c = color_params.chroma_coeffs;
            gl.uniform_4_f32(res.u_chroma_coeffs.as_ref(), c[0], c[1], c[2], c[3]);
            res.uploaded_color = Some(color_params);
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
            bind_fs_quad_attribs(gl, res.vbo, res.a_pos, res.a_uv);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.disable_vertex_attrib_array(res.a_pos);
            gl.disable_vertex_attrib_array(res.a_uv);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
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
        let program = link_program(gl, &vert_src, &frag_src)?;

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
            bind_fs_quad_attribs(gl, vbo, a_pos, a_uv);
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

#[cfg(test)]
#[path = "../../tests/playback/video_gl_tests.rs"]
mod tests;
