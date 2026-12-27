use super::clock::{release_frame_buffer, FramePool, VideoFrame};
use super::frame_blend::{
    should_record_render_fps, FrameBlendState, InterpolationStatus, RenderFpsMeter,
};
use super::fsr::{
    bind_fs_quad_attribs, link_program, rotated_dimensions, FsrPipeline, FsrStatus,
};
use super::gl_shaders::{FRAG_SHADER, VERT_SHADER};
use super::memc::{detect_scene_cut, extract_luma_thumb, MemcPipeline, SCENE_THUMB_LEN};
pub use super::yuv_color::{rotation_quarters_cos_sin, YuvColorParams};
use crate::ffmpeg::MediaInfo;
use eframe::egui;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Clone, Copy)]
struct YuvPlaneSet {
    tex_y: glow::Texture,
    tex_u: glow::Texture,
    tex_v: glow::Texture,
    allocated_size: [u32; 2],
}

struct GlResources {
    program: glow::Program,
    vao: Option<glow::VertexArray>,
    vbo: glow::Buffer,
    a_pos: u32,
    a_uv: u32,
    u_rot_cs: Option<glow::UniformLocation>,
    u_blend_alpha: Option<glow::UniformLocation>,
    u_memc_strength: Option<glow::UniformLocation>,
    u_yuv_scale: Option<glow::UniformLocation>,
    u_chroma_coeffs: Option<glow::UniformLocation>,
    planes: [YuvPlaneSet; 2],
    curr_slot: usize,
    use_r8: bool,
    uploaded_color: Option<YuvColorParams>,
    uploaded_rot_quarters: Option<u8>,
    uploaded_blend_alpha: Option<f32>,
    uploaded_memc_strength: Option<f32>,
}

/// GPU-accelerated planar `yuv420p` video renderer backed by three single-channel OpenGL textures,
/// with optional Optical Flow (MEMC) / linear frame interpolation and AMD FidelityFX FSR 1.0.
pub struct YuvGlRenderer {
    gl_res: Option<GlResources>,
    init_failed: bool,
    fsr_pipeline: Option<FsrPipeline>,
    fsr_init_failed: bool,
    fsr_enabled: bool,
    fsr_status: FsrStatus,
    memc_pipeline: Option<MemcPipeline>,
    memc_init_failed: bool,
    interpolation_status: InterpolationStatus,
    fps_meter: RenderFpsMeter,
    frame_blend: FrameBlendState,
    last_luma_thumb: Option<[u8; SCENE_THUMB_LEN]>,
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
            memc_pipeline: None,
            memc_init_failed: false,
            interpolation_status: InterpolationStatus::Off,
            fps_meter: RenderFpsMeter::new(),
            frame_blend: FrameBlendState::new(),
            last_luma_thumb: None,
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

    fn enabled_interp_idle_status(&self) -> InterpolationStatus {
        if !self.frame_blend.is_enabled() {
            InterpolationStatus::Off
        } else if self.memc_init_failed {
            InterpolationStatus::LinearFallback
        } else {
            InterpolationStatus::Ready
        }
    }

    /// Reset displayed frame state when opening a new media file and update its YCbCr color matrix.
    pub fn reset_for_media(&mut self, info: &MediaInfo) {
        if let Some((old, Some(pool))) = self.pending_frame.take() {
            release_frame_buffer(&pool, old.data);
        }
        self.pending_frame = None;
        self.has_uploaded_frame = false;
        self.frame_blend.reset();
        self.last_luma_thumb = None;
        self.fps_meter.reset();
        if let Some(memc) = self.memc_pipeline.as_mut() {
            memc.invalidate();
        }
        self.interpolation_status = self.enabled_interp_idle_status();
        let cw = if info.coded_width > 0 { info.coded_width } else { info.width };
        let ch = if info.coded_height > 0 { info.coded_height } else { info.height };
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

    /// Toggle OpenGL shader frame interpolation (MEMC Optical Flow with automatic Linear fallback).
    pub fn set_frame_blend_enabled(&mut self, enabled: bool) {
        let changed = self.frame_blend.set_enabled(enabled);
        self.interpolation_status = self.enabled_interp_idle_status();
        if changed {
            self.last_luma_thumb = None;
            if let Some(memc) = self.memc_pipeline.as_mut() {
                memc.invalidate();
            }
            if let Some(fsr) = self.fsr_pipeline.as_mut() {
                fsr.mark_dirty();
            }
        }
    }

    #[cfg(test)]
    pub fn is_frame_blend_enabled(&self) -> bool {
        self.frame_blend.is_enabled()
    }

    pub fn interpolation_status(&self) -> InterpolationStatus {
        self.interpolation_status
    }

    pub fn render_fps(&self) -> f32 {
        self.fps_meter.current_fps(Instant::now())
    }

    /// Clear previous blend history (e.g. on seek or stop) so non-adjacent frames never blend.
    pub fn invalidate_blend_history(&mut self) {
        self.frame_blend.reset();
        self.last_luma_thumb = None;
        if let Some(memc) = self.memc_pipeline.as_mut() {
            memc.invalidate();
        }
        self.interpolation_status = self.enabled_interp_idle_status();
        if let Some(fsr) = self.fsr_pipeline.as_mut() {
            fsr.mark_dirty();
        }
    }

    /// Sync playback state and nominal frame cadence for accurate frame interpolation.
    pub fn set_playback_state(&mut self, is_playing: bool, fps: f64, speed: f64) {
        if self.frame_blend.set_playback_state(is_playing, fps, speed) {
            if let Some(fsr) = self.fsr_pipeline.as_mut() {
                fsr.mark_dirty();
            }
        }
        if !is_playing {
            self.last_luma_thumb = None;
            self.fps_meter.reset();
            if let Some(memc) = self.memc_pipeline.as_mut() {
                memc.invalidate();
            }
            self.interpolation_status = self.enabled_interp_idle_status();
        }
    }

    /// True while frame interpolation is active during playback and requires display-rate repaints.
    pub fn needs_continuous_repaint(&self) -> bool {
        self.has_frame() && self.frame_blend.needs_continuous_repaint()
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

    fn run_memc_estimate(&mut self, gl: &glow::Context, size: [u32; 2], prev_y: glow::Texture, curr_y: glow::Texture) {
        if self.memc_init_failed {
            self.interpolation_status = InterpolationStatus::LinearFallback;
            return;
        }
        if self.memc_pipeline.is_none() {
            match unsafe { MemcPipeline::new(gl) } {
                Ok(pipe) => self.memc_pipeline = Some(pipe),
                Err(_) => {
                    self.memc_init_failed = true;
                    self.interpolation_status = InterpolationStatus::LinearFallback;
                    return;
                }
            }
        }
        if let Some(memc) = self.memc_pipeline.as_mut() {
            match unsafe { memc.estimate(gl, size, prev_y, curr_y) } {
                Ok(_) => self.interpolation_status = InterpolationStatus::MemcActive,
                Err(_) => {
                    self.memc_init_failed = true;
                    if let Some(broken) = self.memc_pipeline.take() {
                        unsafe { broken.destroy(gl); }
                    }
                    self.interpolation_status = InterpolationStatus::LinearFallback;
                }
            }
        }
    }

    pub fn paint(&mut self, info: &egui::PaintCallbackInfo, gl: &glow::Context) {
        if !self.ensure_gl(gl) {
            return;
        }

        let now = Instant::now();
        let mut uploaded_new_frame = false;
        if let Some((frame, pool)) = self.pending_frame.take() {
            let next_thumb = if self.frame_blend.is_enabled() {
                extract_luma_thumb(&frame.data, frame.width, frame.height)
            } else {
                None
            };
            let scene_cut = match (self.last_luma_thumb.as_ref(), next_thumb.as_ref()) {
                (Some(prev), Some(curr)) => detect_scene_cut(prev, curr),
                _ => false,
            };
            self.last_luma_thumb = next_thumb;

            let mut estimate_args: Option<([u32; 2], glow::Texture, glow::Texture)> = None;
            if let Some(res) = self.gl_res.as_mut() {
                let same_dims =
                    res.planes[res.curr_slot].allocated_size == [frame.width, frame.height];
                let continuous = self.frame_blend.on_frame_upload(
                    now,
                    same_dims && !scene_cut,
                    self.has_uploaded_frame,
                );
                if continuous {
                    res.curr_slot = 1 - res.curr_slot;
                }
                unsafe { upload_yuv_planes(gl, res, &frame); }
                self.has_uploaded_frame = true;
                uploaded_new_frame = true;
                if continuous {
                    let prev_y = res.planes[1 - res.curr_slot].tex_y;
                    let curr_y = res.planes[res.curr_slot].tex_y;
                    estimate_args = Some(([frame.width, frame.height], prev_y, curr_y));
                } else if let Some(memc) = self.memc_pipeline.as_mut() {
                    memc.invalidate();
                }
                if let Some(fsr) = self.fsr_pipeline.as_mut() {
                    fsr.mark_dirty();
                }
            }
            if let Some((sz, prev_y, curr_y)) = estimate_args {
                self.run_memc_estimate(gl, sz, prev_y, curr_y);
            }
            if let Some(pool) = pool {
                release_frame_buffer(&pool, frame.data);
            }
        }

        if !self.has_uploaded_frame {
            return;
        }

        let vp_px = info.viewport_in_pixels();
        let clip_px = info.clip_rect_in_pixels();
        if vp_px.width_px <= 0 || vp_px.height_px <= 0 || clip_px.width_px <= 0 || clip_px.height_px <= 0 {
            return;
        }

        let rot_q = self.rotation_quarters % 4;
        let color_params = self.color_params;
        let (blend_alpha, alpha_changed) = self.frame_blend.sample_alpha(now);
        let use_prev_slot = blend_alpha < 0.999 && self.frame_blend.has_prev_frame();
        if alpha_changed {
            if let Some(fsr) = self.fsr_pipeline.as_mut() {
                fsr.mark_dirty();
            }
        }
        let flow_tex = if use_prev_slot && !self.memc_init_failed {
            self.memc_pipeline.as_ref().and_then(|m| m.flow_texture())
        } else {
            None
        };
        if flow_tex.is_some() {
            self.interpolation_status = InterpolationStatus::MemcActive;
        } else if self.frame_blend.is_enabled() && self.memc_init_failed {
            self.interpolation_status = InterpolationStatus::LinearFallback;
        }

        let vp = [vp_px.left_px, vp_px.from_bottom_px, vp_px.width_px, vp_px.height_px];
        let clip = [clip_px.left_px, clip_px.from_bottom_px, clip_px.width_px, clip_px.height_px];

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
                let cur_size = res.planes[res.curr_slot].allocated_size;
                let src_size = rotated_dimensions(cur_size[0], cur_size[1], rot_q);
                match unsafe {
                    fsr.render(gl, src_size, vp, clip, |gl| {
                        draw_yuv_quad(gl, res, rot_q, color_params, blend_alpha, use_prev_slot, flow_tex);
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
                gl.viewport(vp[0], vp[1], vp[2], vp[3]);
                gl.enable(glow::SCISSOR_TEST);
                gl.scissor(clip[0], clip[1], clip[2], clip[3]);
                gl.disable(glow::BLEND);
                gl.disable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                draw_yuv_quad(gl, res, rot_q, color_params, blend_alpha, use_prev_slot, flow_tex);
            }

            // Restore GL state expected by subsequent `egui_glow` primitives (overlays, toasts, borders).
            for unit in [
                glow::TEXTURE6, glow::TEXTURE5, glow::TEXTURE4,
                glow::TEXTURE3, glow::TEXTURE2, glow::TEXTURE1, glow::TEXTURE0,
            ] {
                gl.active_texture(unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.enable(glow::BLEND);
        }

        if should_record_render_fps(
            uploaded_new_frame,
            self.frame_blend.has_prev_frame(),
            alpha_changed,
        ) {
            self.fps_meter.record_present(now);
        }
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(memc) = self.memc_pipeline.take() {
            unsafe { memc.destroy(gl); }
        }
        if let Some(fsr) = self.fsr_pipeline.take() {
            unsafe { fsr.destroy(gl); }
        }
        if let Some(res) = self.gl_res.take() {
            unsafe {
                for set in res.planes {
                    gl.delete_texture(set.tex_y);
                    gl.delete_texture(set.tex_u);
                    gl.delete_texture(set.tex_v);
                }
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
    blend_alpha: f32,
    use_prev_slot: bool,
    flow_tex: Option<glow::Texture>,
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
        if res.uploaded_blend_alpha.is_none_or(|p| (p - blend_alpha).abs() > 1e-4) {
            gl.uniform_1_f32(res.u_blend_alpha.as_ref(), blend_alpha);
            res.uploaded_blend_alpha = Some(blend_alpha);
        }
        let memc_strength = if flow_tex.is_some() { 1.0_f32 } else { 0.0_f32 };
        if res.uploaded_memc_strength != Some(memc_strength) {
            gl.uniform_1_f32(res.u_memc_strength.as_ref(), memc_strength);
            res.uploaded_memc_strength = Some(memc_strength);
        }

        let curr = res.planes[res.curr_slot];
        // Bind complete fallback textures so OpenGL Core profiles never sample incomplete units.
        let prev = if use_prev_slot { res.planes[1 - res.curr_slot] } else { curr };
        let flow = flow_tex.unwrap_or(curr.tex_y);

        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(curr.tex_y));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(curr.tex_u));
        gl.active_texture(glow::TEXTURE2);
        gl.bind_texture(glow::TEXTURE_2D, Some(curr.tex_v));
        gl.active_texture(glow::TEXTURE3);
        gl.bind_texture(glow::TEXTURE_2D, Some(prev.tex_y));
        gl.active_texture(glow::TEXTURE4);
        gl.bind_texture(glow::TEXTURE_2D, Some(prev.tex_u));
        gl.active_texture(glow::TEXTURE5);
        gl.bind_texture(glow::TEXTURE_2D, Some(prev.tex_v));
        gl.active_texture(glow::TEXTURE6);
        gl.bind_texture(glow::TEXTURE_2D, Some(flow));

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

unsafe fn create_plane_set(gl: &glow::Context) -> Result<YuvPlaneSet, String> {
    Ok(YuvPlaneSet {
        tex_y: unsafe { create_plane_texture(gl)? },
        tex_u: unsafe { create_plane_texture(gl)? },
        tex_v: unsafe { create_plane_texture(gl)? },
        allocated_size: [0, 0],
    })
}

unsafe fn init_gl_resources(gl: &glow::Context) -> Result<GlResources, String> {
    let sv = egui_glow::ShaderVersion::get(gl);
    let version_decl = sv.version_declaration();
    let is_new = sv.is_new_shader_interface();
    let vert_src = format!("{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{VERT_SHADER}", is_new as i32);
    let frag_src = format!("{version_decl}\n#define NEW_SHADER_INTERFACE {}\n{FRAG_SHADER}", is_new as i32);

    unsafe {
        let program = link_program(gl, &vert_src, &frag_src)?;
        let a_pos = gl.get_attrib_location(program, "a_pos").ok_or_else(|| "missing a_pos".to_string())?;
        let a_uv = gl.get_attrib_location(program, "a_uv").ok_or_else(|| "missing a_uv".to_string())?;

        // Interleaved fullscreen quad: (ndc_x, ndc_y, u, v). Top row (0) maps to v=0.0 at NDC y=+1.0.
        let quad: [f32; 16] = [-1.0, 1.0, 0.0, 0.0, -1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0, -1.0, 1.0, 1.0];
        let quad_bytes: &[u8] = std::slice::from_raw_parts(quad.as_ptr() as *const u8, std::mem::size_of_val(&quad));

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

        let planes = [create_plane_set(gl)?, create_plane_set(gl)?];
        let u_blend_alpha = gl.get_uniform_location(program, "u_blend_alpha");
        let u_memc_strength = gl.get_uniform_location(program, "u_memc_strength");
        let u_rot_cs = gl.get_uniform_location(program, "u_rot_cs");
        let u_yuv_scale = gl.get_uniform_location(program, "u_yuv_scale");
        let u_chroma_coeffs = gl.get_uniform_location(program, "u_chroma_coeffs");

        // Sampler unit bindings never change across frames, so bind them once at init.
        gl.use_program(Some(program));
        for (name, unit) in [
            ("u_tex_y", 0), ("u_tex_u", 1), ("u_tex_v", 2),
            ("u_prev_tex_y", 3), ("u_prev_tex_u", 4), ("u_prev_tex_v", 5),
            ("u_flow_tex", 6),
        ] {
            gl.uniform_1_i32(gl.get_uniform_location(program, name).as_ref(), unit);
        }
        gl.uniform_1_f32(u_blend_alpha.as_ref(), 1.0);
        gl.uniform_1_f32(u_memc_strength.as_ref(), 0.0);
        gl.uniform_2_f32(u_rot_cs.as_ref(), 1.0, 0.0);
        gl.use_program(None);

        Ok(GlResources {
            program, vao, vbo, a_pos, a_uv,
            u_rot_cs, u_blend_alpha, u_memc_strength, u_yuv_scale, u_chroma_coeffs,
            planes, curr_slot: 0, use_r8: is_new,
            uploaded_color: None,
            uploaded_rot_quarters: Some(0),
            uploaded_blend_alpha: Some(1.0),
            uploaded_memc_strength: Some(0.0),
        })
    }
}

unsafe fn create_plane_texture(gl: &glow::Context) -> Result<glow::Texture, String> {
    unsafe {
        let tex = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        for (param, val) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, param, val);
        }
        gl.bind_texture(glow::TEXTURE_2D, None);
        Ok(tex)
    }
}

unsafe fn upload_yuv_planes(gl: &glow::Context, res: &mut GlResources, frame: &VideoFrame) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (y_len, uv_len) = (w * h, cw * ch);
    if frame.data.len() < y_len + 2 * uv_len || w == 0 || h == 0 {
        return;
    }

    let (internal_fmt, pixel_fmt) = if res.use_r8 {
        (glow::R8 as i32, glow::RED)
    } else {
        (glow::LUMINANCE as i32, glow::LUMINANCE)
    };
    let target = &mut res.planes[res.curr_slot];
    let reallocate = target.allocated_size != [frame.width, frame.height];

    unsafe {
        gl.active_texture(glow::TEXTURE0);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        if res.use_r8 {
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        upload_single_plane(gl, target.tex_y, w as i32, h as i32, internal_fmt, pixel_fmt, &frame.data[..y_len], reallocate);
        upload_single_plane(gl, target.tex_u, cw as i32, ch as i32, internal_fmt, pixel_fmt, &frame.data[y_len..y_len + uv_len], reallocate);
        upload_single_plane(gl, target.tex_v, cw as i32, ch as i32, internal_fmt, pixel_fmt, &frame.data[y_len + uv_len..y_len + 2 * uv_len], reallocate);
        gl.bind_texture(glow::TEXTURE_2D, None);
    }
    target.allocated_size = [frame.width, frame.height];
}

#[allow(clippy::too_many_arguments)]
unsafe fn upload_single_plane(
    gl: &glow::Context, tex: glow::Texture, w: i32, h: i32,
    internal_fmt: i32, pixel_fmt: u32, bytes: &[u8], reallocate: bool,
) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        if reallocate {
            gl.tex_image_2d(glow::TEXTURE_2D, 0, internal_fmt, w, h, 0, pixel_fmt, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
        } else {
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, pixel_fmt, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bytes)));
        }
    }
}

#[cfg(test)]
#[path = "../../tests/playback/video_gl_tests.rs"]
mod tests;
