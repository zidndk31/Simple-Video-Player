use super::fsr::{current_framebuffer, link_program, FsQuad};
use super::gl_shaders::FSR_VERT_SHADER;
use super::memc_shaders::{
    MEMC_COARSE_FRAG_SHADER, MEMC_DOWN_FRAG_SHADER, MEMC_FINE_FRAG_SHADER, MEMC_LUMA_FRAG_SHADER,
    MEMC_SMOOTH_FRAG_SHADER,
};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};

const MEMC_MAX_FINE_SIDE: u32 = 480;
const MEMC_MIN_FINE_SIDE: u32 = 32;
const MEMC_MIN_MID_SIDE: u32 = 16;
const MEMC_MIN_COARSE_SIDE: u32 = 16;

pub(super) const SCENE_THUMB_W: usize = 32;
pub(super) const SCENE_THUMB_H: usize = 18;
pub(super) const SCENE_THUMB_LEN: usize = SCENE_THUMB_W * SCENE_THUMB_H;

/// Compute `(fine_size, mid_size, coarse_size)` pyramid dimensions for Optical Flow estimation.
/// Preserves aspect ratio, caps the longest fine side at `480` pixels, never upscales smaller
/// inputs, and returns zeroed dimensions when either coded dimension is zero.
pub fn compute_memc_pyramid_sizes(coded_w: u32, coded_h: u32) -> ([u32; 2], [u32; 2], [u32; 2]) {
    if coded_w == 0 || coded_h == 0 {
        return ([0, 0], [0, 0], [0, 0]);
    }
    let long = coded_w.max(coded_h);
    let (fine_w, fine_h) = if long > MEMC_MAX_FINE_SIDE {
        let scale = MEMC_MAX_FINE_SIDE as f64 / long as f64;
        (
            ((coded_w as f64 * scale).round() as u32).clamp(MEMC_MIN_FINE_SIDE, MEMC_MAX_FINE_SIDE),
            ((coded_h as f64 * scale).round() as u32).clamp(MEMC_MIN_FINE_SIDE, MEMC_MAX_FINE_SIDE),
        )
    } else {
        (coded_w, coded_h)
    };
    let mid_w = fine_w.div_ceil(2).max(MEMC_MIN_MID_SIDE).min(fine_w);
    let mid_h = fine_h.div_ceil(2).max(MEMC_MIN_MID_SIDE).min(fine_h);
    let coarse_w = mid_w.div_ceil(2).max(MEMC_MIN_COARSE_SIDE).min(mid_w);
    let coarse_h = mid_h.div_ceil(2).max(MEMC_MIN_COARSE_SIDE).min(mid_h);
    ([fine_w, fine_h], [mid_w, mid_h], [coarse_w, coarse_h])
}

/// Extract a center-aligned `32x18` luma thumbnail from a Y plane for fast scene-cut detection.
pub(super) fn extract_luma_thumb(
    y_plane: &[u8],
    width: u32,
    height: u32,
) -> Option<[u8; SCENE_THUMB_LEN]> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let needed = w.checked_mul(h)?;
    if y_plane.len() < needed {
        return None;
    }
    let mut thumb = [0_u8; SCENE_THUMB_LEN];
    for ty in 0..SCENE_THUMB_H {
        let sy = (((ty * 2 + 1) * h) / (2 * SCENE_THUMB_H)).min(h - 1);
        let row = sy * w;
        for tx in 0..SCENE_THUMB_W {
            let sx = (((tx * 2 + 1) * w) / (2 * SCENE_THUMB_W)).min(w - 1);
            thumb[ty * SCENE_THUMB_W + tx] = y_plane[row + sx];
        }
    }
    Some(thumb)
}

/// Return `true` when two consecutive `32x18` luma thumbnails indicate a global scene cut.
pub(super) fn detect_scene_cut(
    prev: &[u8; SCENE_THUMB_LEN],
    curr: &[u8; SCENE_THUMB_LEN],
) -> bool {
    let mut abs_sum: u32 = 0;
    let mut changed: usize = 0;
    for (&a, &b) in prev.iter().zip(curr.iter()) {
        let diff = a.abs_diff(b);
        abs_sum += diff as u32;
        if diff >= 36 {
            changed += 1;
        }
    }
    let mad = abs_sum as f32 / (SCENE_THUMB_LEN as f32 * 255.0_f32);
    let changed_ratio = changed as f32 / SCENE_THUMB_LEN as f32;
    mad >= 0.18_f32 || (mad >= 0.13_f32 && changed_ratio >= 0.55_f32)
}

struct FlowFbo {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    size: [u32; 2],
    is_float: bool,
}

impl FlowFbo {
    unsafe fn new(
        gl: &glow::Context,
        is_float: bool,
        linear_filter: bool,
    ) -> Result<Self, String> {
        let filter = if linear_filter {
            glow::LINEAR as i32
        } else {
            glow::NEAREST as i32
        };
        unsafe {
            let fbo = gl.create_framebuffer()?;
            let tex = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filter);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filter);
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
                is_float,
            })
        }
    }

    unsafe fn ensure_size(
        &mut self,
        gl: &glow::Context,
        size: [u32; 2],
        use_sized_rgba8: bool,
    ) -> Result<(), String> {
        if size[0] == 0 || size[1] == 0 {
            return Err("zero MEMC FBO dimension".to_string());
        }
        if self.size == size {
            return Ok(());
        }
        let (internal_fmt, pixel_type) = if self.is_float {
            (glow::RGBA16F as i32, glow::HALF_FLOAT)
        } else if use_sized_rgba8 {
            (glow::RGBA8 as i32, glow::UNSIGNED_BYTE)
        } else {
            (glow::RGBA as i32, glow::UNSIGNED_BYTE)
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
                pixel_type,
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
                return Err(format!("incomplete MEMC framebuffer status: 0x{status:x}"));
            }
        }
        self.size = size;
        Ok(())
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
}

struct MemcPass {
    program: glow::Program,
    quad: FsQuad,
}

impl MemcPass {
    unsafe fn new(
        gl: &glow::Context,
        vert_src: &str,
        frag_src: &str,
    ) -> Result<Self, String> {
        unsafe {
            let program = link_program(gl, vert_src, frag_src)?;
            let (Some(a_pos), Some(a_uv)) = (
                gl.get_attrib_location(program, "a_pos"),
                gl.get_attrib_location(program, "a_uv"),
            ) else {
                gl.delete_program(program);
                return Err("missing MEMC vertex attributes".to_string());
            };
            let quad = match FsQuad::new(gl, a_pos, a_uv) {
                Ok(q) => q,
                Err(err) => {
                    gl.delete_program(program);
                    return Err(err);
                }
            };
            Ok(Self { program, quad })
        }
    }

    unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            self.quad.destroy(gl);
            gl.delete_program(self.program);
        }
    }
}

/// 3-level bidirectional Optical Flow (MEMC) OpenGL estimator executed once per decoded frame pair.
pub(super) struct MemcPipeline {
    luma_pass: MemcPass,
    luma_u_inv_dst: Option<glow::UniformLocation>,

    down_pass: MemcPass,
    down_u_inv_src: Option<glow::UniformLocation>,

    coarse_pass: MemcPass,
    coarse_u_inv_size: Option<glow::UniformLocation>,

    fine_pass: MemcPass,
    fine_u_inv_size: Option<glow::UniformLocation>,
    fine_u_coarse_inv_size: Option<glow::UniformLocation>,
    fine_u_subpixel_enable: Option<glow::UniformLocation>,

    smooth_pass: MemcPass,
    smooth_u_inv_size: Option<glow::UniformLocation>,

    fbo_luma_fine: FlowFbo,
    fbo_luma_mid: FlowFbo,
    fbo_luma_coarse: FlowFbo,
    fbo_flow_coarse: FlowFbo,
    fbo_flow_mid: FlowFbo,
    fbo_flow_fine: FlowFbo,
    fbo_flow_smooth: FlowFbo,

    use_sized_rgba8: bool,
    flow_valid: bool,
}

impl MemcPipeline {
    pub(super) unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let shader_version = egui_glow::ShaderVersion::get(gl);
        let version_decl = shader_version.version_declaration();
        let is_new = shader_version.is_new_shader_interface();
        if !is_new {
            return Err("MEMC requires RGBA16F floating-point FBO support".to_string());
        }

        let vert_src = format!(
            "{version_decl}\n#define NEW_SHADER_INTERFACE 1\n{FSR_VERT_SHADER}"
        );
        let mk_frag = |src: &str| format!("{version_decl}\n#define NEW_SHADER_INTERFACE 1\n{src}");

        unsafe {
            let luma_pass = MemcPass::new(gl, &vert_src, &mk_frag(MEMC_LUMA_FRAG_SHADER))?;
            let down_pass = match MemcPass::new(gl, &vert_src, &mk_frag(MEMC_DOWN_FRAG_SHADER)) {
                Ok(p) => p,
                Err(e) => {
                    luma_pass.destroy(gl);
                    return Err(e);
                }
            };
            let coarse_pass =
                match MemcPass::new(gl, &vert_src, &mk_frag(MEMC_COARSE_FRAG_SHADER)) {
                    Ok(p) => p,
                    Err(e) => {
                        down_pass.destroy(gl);
                        luma_pass.destroy(gl);
                        return Err(e);
                    }
                };
            let fine_pass = match MemcPass::new(gl, &vert_src, &mk_frag(MEMC_FINE_FRAG_SHADER)) {
                Ok(p) => p,
                Err(e) => {
                    coarse_pass.destroy(gl);
                    down_pass.destroy(gl);
                    luma_pass.destroy(gl);
                    return Err(e);
                }
            };
            let smooth_pass =
                match MemcPass::new(gl, &vert_src, &mk_frag(MEMC_SMOOTH_FRAG_SHADER)) {
                    Ok(p) => p,
                    Err(e) => {
                        fine_pass.destroy(gl);
                        coarse_pass.destroy(gl);
                        down_pass.destroy(gl);
                        luma_pass.destroy(gl);
                        return Err(e);
                    }
                };

            let fbo_specs = [
                (false, true),  // fbo_luma_fine
                (false, true),  // fbo_luma_mid
                (false, true),  // fbo_luma_coarse
                (true, false),  // fbo_flow_coarse (GL_NEAREST)
                (true, false),  // fbo_flow_mid (GL_NEAREST)
                (true, false),  // fbo_flow_fine (GL_NEAREST)
                (true, true),   // fbo_flow_smooth (GL_LINEAR)
            ];
            let mut fbos: Vec<FlowFbo> = Vec::with_capacity(fbo_specs.len());
            for (is_float, linear_filter) in fbo_specs {
                match FlowFbo::new(gl, is_float, linear_filter) {
                    Ok(f) => fbos.push(f),
                    Err(e) => {
                        for f in fbos {
                            f.destroy(gl);
                        }
                        smooth_pass.destroy(gl);
                        fine_pass.destroy(gl);
                        coarse_pass.destroy(gl);
                        down_pass.destroy(gl);
                        luma_pass.destroy(gl);
                        return Err(e);
                    }
                }
            }
            let mut it = fbos.into_iter();
            let fbo_luma_fine = it.next().unwrap();
            let fbo_luma_mid = it.next().unwrap();
            let fbo_luma_coarse = it.next().unwrap();
            let fbo_flow_coarse = it.next().unwrap();
            let fbo_flow_mid = it.next().unwrap();
            let fbo_flow_fine = it.next().unwrap();
            let fbo_flow_smooth = it.next().unwrap();

            // Bind constant sampler unit assignments once at initialization.
            gl.use_program(Some(luma_pass.program));
            gl.uniform_1_i32(
                gl.get_uniform_location(luma_pass.program, "u_prev_y").as_ref(),
                0,
            );
            gl.uniform_1_i32(
                gl.get_uniform_location(luma_pass.program, "u_curr_y").as_ref(),
                1,
            );
            let luma_u_inv_dst = gl.get_uniform_location(luma_pass.program, "u_inv_dst_size");

            gl.use_program(Some(down_pass.program));
            gl.uniform_1_i32(
                gl.get_uniform_location(down_pass.program, "u_luma_tex").as_ref(),
                0,
            );
            let down_u_inv_src = gl.get_uniform_location(down_pass.program, "u_inv_src_size");

            gl.use_program(Some(coarse_pass.program));
            gl.uniform_1_i32(
                gl.get_uniform_location(coarse_pass.program, "u_luma_tex").as_ref(),
                0,
            );
            let coarse_u_inv_size = gl.get_uniform_location(coarse_pass.program, "u_inv_size");

            gl.use_program(Some(fine_pass.program));
            gl.uniform_1_i32(
                gl.get_uniform_location(fine_pass.program, "u_luma_tex").as_ref(),
                0,
            );
            gl.uniform_1_i32(
                gl.get_uniform_location(fine_pass.program, "u_coarse_flow").as_ref(),
                1,
            );
            let fine_u_inv_size = gl.get_uniform_location(fine_pass.program, "u_inv_size");
            let fine_u_coarse_inv_size =
                gl.get_uniform_location(fine_pass.program, "u_coarse_inv_size");
            let fine_u_subpixel_enable =
                gl.get_uniform_location(fine_pass.program, "u_subpixel_enable");

            gl.use_program(Some(smooth_pass.program));
            gl.uniform_1_i32(
                gl.get_uniform_location(smooth_pass.program, "u_flow_tex").as_ref(),
                0,
            );
            gl.uniform_1_i32(
                gl.get_uniform_location(smooth_pass.program, "u_luma_tex").as_ref(),
                1,
            );
            let smooth_u_inv_size = gl.get_uniform_location(smooth_pass.program, "u_inv_size");
            gl.use_program(None);

            Ok(Self {
                luma_pass,
                luma_u_inv_dst,
                down_pass,
                down_u_inv_src,
                coarse_pass,
                coarse_u_inv_size,
                fine_pass,
                fine_u_inv_size,
                fine_u_coarse_inv_size,
                fine_u_subpixel_enable,
                smooth_pass,
                smooth_u_inv_size,
                fbo_luma_fine,
                fbo_luma_mid,
                fbo_luma_coarse,
                fbo_flow_coarse,
                fbo_flow_mid,
                fbo_flow_fine,
                fbo_flow_smooth,
                use_sized_rgba8: true,
                flow_valid: false,
            })
        }
    }

    /// Estimate smoothed bidirectional motion field from `prev_tex_y` to `curr_tex_y`.
    /// Must only be called when a new continuous frame pair is uploaded (not every display repaint).
    pub(super) unsafe fn estimate(
        &mut self,
        gl: &glow::Context,
        coded_size: [u32; 2],
        prev_tex_y: glow::Texture,
        curr_tex_y: glow::Texture,
    ) -> Result<glow::Texture, String> {
        let (fine_sz, mid_sz, coarse_sz) =
            compute_memc_pyramid_sizes(coded_size[0], coded_size[1]);
        if fine_sz[0] == 0 || fine_sz[1] == 0 {
            self.flow_valid = false;
            return Err("zero coded video dimensions".to_string());
        }

        let prev_fbo = unsafe { current_framebuffer(gl) };
        let res = (|| unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);

            self.fbo_luma_fine
                .ensure_size(gl, fine_sz, self.use_sized_rgba8)?;
            self.fbo_luma_mid
                .ensure_size(gl, mid_sz, self.use_sized_rgba8)?;
            self.fbo_luma_coarse
                .ensure_size(gl, coarse_sz, self.use_sized_rgba8)?;
            self.fbo_flow_coarse
                .ensure_size(gl, coarse_sz, self.use_sized_rgba8)?;
            self.fbo_flow_mid
                .ensure_size(gl, mid_sz, self.use_sized_rgba8)?;
            self.fbo_flow_fine
                .ensure_size(gl, fine_sz, self.use_sized_rgba8)?;
            self.fbo_flow_smooth
                .ensure_size(gl, fine_sz, self.use_sized_rgba8)?;

            let inv_fine = [1.0_f32 / fine_sz[0] as f32, 1.0_f32 / fine_sz[1] as f32];
            let inv_mid = [1.0_f32 / mid_sz[0] as f32, 1.0_f32 / mid_sz[1] as f32];
            let inv_coarse = [1.0_f32 / coarse_sz[0] as f32, 1.0_f32 / coarse_sz[1] as f32];

            // Pass 1: pack fine luma pair with 4x4 stratified area average (prev -> R, curr -> G)
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_luma_fine.fbo));
            gl.viewport(0, 0, fine_sz[0] as i32, fine_sz[1] as i32);
            gl.use_program(Some(self.luma_pass.program));
            gl.uniform_2_f32(self.luma_u_inv_dst.as_ref(), inv_fine[0], inv_fine[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(prev_tex_y));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(curr_tex_y));
            self.luma_pass.quad.draw(gl);

            // Pass 2a: downsample fine luma pair -> mid luma pair
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_luma_mid.fbo));
            gl.viewport(0, 0, mid_sz[0] as i32, mid_sz[1] as i32);
            gl.use_program(Some(self.down_pass.program));
            gl.uniform_2_f32(self.down_u_inv_src.as_ref(), inv_fine[0], inv_fine[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_fine.tex));
            self.down_pass.quad.draw(gl);

            // Pass 2b: downsample mid luma pair -> coarse luma pair
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_luma_coarse.fbo));
            gl.viewport(0, 0, coarse_sz[0] as i32, coarse_sz[1] as i32);
            gl.use_program(Some(self.down_pass.program));
            gl.uniform_2_f32(self.down_u_inv_src.as_ref(), inv_mid[0], inv_mid[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_mid.tex));
            self.down_pass.quad.draw(gl);

            // Pass 3: coarse bidirectional 3x3 SAD block matching
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_flow_coarse.fbo));
            gl.viewport(0, 0, coarse_sz[0] as i32, coarse_sz[1] as i32);
            gl.use_program(Some(self.coarse_pass.program));
            gl.uniform_2_f32(
                self.coarse_u_inv_size.as_ref(),
                inv_coarse[0],
                inv_coarse[1],
            );
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_coarse.tex));
            self.coarse_pass.quad.draw(gl);

            // Pass 4a (Mid): propagate coarse candidates into mid level (integer-step only)
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_flow_mid.fbo));
            gl.viewport(0, 0, mid_sz[0] as i32, mid_sz[1] as i32);
            gl.use_program(Some(self.fine_pass.program));
            gl.uniform_2_f32(self.fine_u_inv_size.as_ref(), inv_mid[0], inv_mid[1]);
            gl.uniform_2_f32(
                self.fine_u_coarse_inv_size.as_ref(),
                inv_coarse[0],
                inv_coarse[1],
            );
            gl.uniform_1_f32(self.fine_u_subpixel_enable.as_ref(), 0.0_f32);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_mid.tex));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_flow_coarse.tex));
            self.fine_pass.quad.draw(gl);

            // Pass 4b (Fine): propagate mid candidates, refine, and apply guarded parabolic fit
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_flow_fine.fbo));
            gl.viewport(0, 0, fine_sz[0] as i32, fine_sz[1] as i32);
            gl.use_program(Some(self.fine_pass.program));
            gl.uniform_2_f32(self.fine_u_inv_size.as_ref(), inv_fine[0], inv_fine[1]);
            gl.uniform_2_f32(
                self.fine_u_coarse_inv_size.as_ref(),
                inv_mid[0],
                inv_mid[1],
            );
            gl.uniform_1_f32(self.fine_u_subpixel_enable.as_ref(), 1.0_f32);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_fine.tex));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_flow_mid.tex));
            self.fine_pass.quad.draw(gl);

            // Pass 5: cross vector median, edge-aware bilateral smoothing & zero-motion verify
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo_flow_smooth.fbo));
            gl.viewport(0, 0, fine_sz[0] as i32, fine_sz[1] as i32);
            gl.use_program(Some(self.smooth_pass.program));
            gl.uniform_2_f32(self.smooth_u_inv_size.as_ref(), inv_fine[0], inv_fine[1]);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_flow_fine.tex));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fbo_luma_fine.tex));
            self.smooth_pass.quad.draw(gl);

            Ok(self.fbo_flow_smooth.tex)
        })();

        // Always restore the previous framebuffer even if an intermediate allocation fails.
        unsafe {
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_framebuffer(glow::FRAMEBUFFER, prev_fbo);
        }

        self.flow_valid = res.is_ok();
        res
    }

    pub(super) fn flow_texture(&self) -> Option<glow::Texture> {
        self.flow_valid.then_some(self.fbo_flow_smooth.tex)
    }

    pub(super) fn invalidate(&mut self) {
        self.flow_valid = false;
    }

    pub(super) unsafe fn destroy(self, gl: &glow::Context) {
        unsafe {
            self.fbo_luma_fine.destroy(gl);
            self.fbo_luma_mid.destroy(gl);
            self.fbo_luma_coarse.destroy(gl);
            self.fbo_flow_coarse.destroy(gl);
            self.fbo_flow_mid.destroy(gl);
            self.fbo_flow_fine.destroy(gl);
            self.fbo_flow_smooth.destroy(gl);
            self.luma_pass.destroy(gl);
            self.down_pass.destroy(gl);
            self.coarse_pass.destroy(gl);
            self.fine_pass.destroy(gl);
            self.smooth_pass.destroy(gl);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/playback/memc_tests.rs"]
mod tests;
