use super::*;
use std::path::PathBuf;

impl YuvColorParams {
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

/// Rotate screen UV `(u, v)` around `(0.5, 0.5)` to sample a raw coded frame rotated clockwise by `quarters * 90°`.
fn rotate_uv_clockwise(uv: [f32; 2], quarters: u8) -> [f32; 2] {
    let [c, s] = rotation_quarters_cos_sin(quarters);
    let dx = uv[0] - 0.5;
    let dy = uv[1] - 0.5;
    [0.5 + c * dx + s * dy, 0.5 - s * dx + c * dy]
}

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

#[test]
fn test_color_params_sd_vs_hd_fallback_yuvj_and_standard_aliases() {
    let bt709_ref = YuvColorParams::bt709_limited();
    let bt601_ref = YuvColorParams::from_media(&sample_media(720, 480, Some("bt601"), Some("tv")));

    // Unspecified color_space: HD landscape, HD portrait, and ultrawide (>=1280 long side) -> BT.709
    for (w, h) in [(1920, 1080), (1080, 1920), (1280, 720), (720, 1280), (1280, 544)] {
        let p = YuvColorParams::from_media(&sample_media(w, h, None, None));
        assert_eq!(
            p, bt709_ref,
            "{w}x{h} without color_space should default to BT.709 limited"
        );
    }

    // Unspecified color_space: SD landscape and SD portrait -> BT.601
    for (w, h) in [(854, 480), (480, 854), (640, 480), (480, 640), (320, 240)] {
        let p = YuvColorParams::from_media(&sample_media(w, h, None, None));
        assert_eq!(
            p, bt601_ref,
            "{w}x{h} SD without color_space should default to BT.601 limited"
        );
    }

    // BT.601 / BT.2020 / SMPTE240M aliases
    assert_eq!(
        YuvColorParams::from_media(&sample_media(1920, 1080, Some("smpte170m"), Some("tv"))),
        bt601_ref
    );
    assert_eq!(
        YuvColorParams::from_media(&sample_media(1920, 1080, Some("bt470bg"), Some("tv"))),
        bt601_ref
    );
    let bt2020_a =
        YuvColorParams::from_media(&sample_media(3840, 2160, Some("bt2020nc"), Some("tv")));
    let bt2020_b =
        YuvColorParams::from_media(&sample_media(3840, 2160, Some("bt2020_ncl"), Some("tv")));
    assert_eq!(bt2020_a, bt2020_b);

    let s240 =
        YuvColorParams::from_media(&sample_media(1920, 1080, Some("smpte240m"), Some("tv")));
    assert_ne!(s240.chroma_coeffs, bt709_ref.chroma_coeffs);

    // `yuvj*` pixel format must trigger Full Range even when `color_range` is missing
    let mut yuvj_media = sample_media(1920, 1080, None, None);
    yuvj_media.pix_fmt = Some("yuvj420p".into());
    let yuvj_params = YuvColorParams::from_media(&yuvj_media);
    assert!(yuvj_params.eval_rgb(0, 128, 128).iter().all(|&c| c.abs() < 1e-5));
    assert!(yuvj_params
        .eval_rgb(255, 128, 128)
        .iter()
        .all(|&c| (c - 1.0).abs() < 1e-5));
}

#[test]
fn test_yuv_gl_renderer_recycles_replaced_pending_frames_and_resets_for_media() {
    let renderer_arc = YuvGlRenderer::new(None);
    let pool: FramePool = Arc::new(Mutex::new(Vec::new()));
    let len = crate::playback::yuv420p_frame_len(320, 180);

    let buf1 = vec![0x10_u8; len];
    let ptr1 = buf1.as_ptr();
    let buf2 = vec![0x20_u8; len];
    let ptr2 = buf2.as_ptr();

    {
        let mut r = renderer_arc.lock().unwrap();
        assert!(!r.has_frame());

        r.queue_frame(
            VideoFrame {
                width: 320,
                height: 180,
                data: buf1,
            },
            Arc::clone(&pool),
        );
        assert!(r.has_frame());
        assert_eq!(pool.lock().unwrap().len(), 0);

        // Queueing a newer frame before GPU paint MUST return the superseded frame to FramePool.
        r.queue_frame(
            VideoFrame {
                width: 320,
                height: 180,
                data: buf2,
            },
            Arc::clone(&pool),
        );
        assert_eq!(pool.lock().unwrap().len(), 1);
        assert_eq!(pool.lock().unwrap()[0].as_ptr(), ptr1);

        // Resetting for a new rotated media must also recycle the remaining pending buffer
        // and adopt the new coded dimensions, color matrix, and modulo-4 rotation.
        let mut next_media = sample_media(1080, 1920, Some("bt2020nc"), Some("full"));
        next_media.coded_width = 1920;
        next_media.coded_height = 1080;
        next_media.rotation_quarters = 5;
        r.reset_for_media(&next_media);

        assert!(!r.has_frame());
        assert_eq!(r.frame_size, [1920, 1080]);
        assert_eq!(r.rotation_quarters, 1);
        assert_eq!(r.color_params, YuvColorParams::from_media(&next_media));
        assert_eq!(pool.lock().unwrap().len(), 2);
        assert_eq!(pool.lock().unwrap()[1].as_ptr(), ptr2);

        r.set_rotation_quarters(7);
        assert_eq!(r.rotation_quarters, 3);

        // FSR 1.0 toggle state defaults to Off and preserves enabled preference across media resets.
        assert!(!r.is_fsr_enabled());
        assert_eq!(r.fsr_status(), FsrStatus::Off);

        r.set_fsr_enabled(true);
        assert!(r.is_fsr_enabled());
        assert_eq!(r.fsr_status(), FsrStatus::Ready);

        r.reset_for_media(&next_media);
        assert!(r.is_fsr_enabled());
        assert_eq!(r.fsr_status(), FsrStatus::Ready);

        r.set_fsr_enabled(false);
        assert!(!r.is_fsr_enabled());
        assert_eq!(r.fsr_status(), FsrStatus::Off);
    }

    // Shader uniform names must stay synchronized with init_gl_resources lookups.
    for uniform in [
        "u_rot_cs",
        "u_tex_y",
        "u_tex_u",
        "u_tex_v",
        "u_prev_tex_y",
        "u_prev_tex_u",
        "u_prev_tex_v",
        "u_blend_alpha",
        "u_yuv_scale",
        "u_chroma_coeffs",
    ] {
        assert!(
            VERT_SHADER.contains(uniform) || FRAG_SHADER.contains(uniform),
            "shader source missing required uniform `{uniform}`"
        );
    }
    for removed in ["u_flow_tex", "u_memc_strength"] {
        assert!(
            !FRAG_SHADER.contains(removed),
            "FRAG_SHADER must not retain removed MEMC uniform `{removed}`"
        );
    }
}

#[test]
fn test_linear_frame_blend_alpha_and_state_transitions() {
    use crate::playback::compute_linear_blend_alpha;
    use std::time::Duration;

    // Inactive, missing history, paused, or invalid interval must always snap to 1.0 (current frame).
    assert_eq!(compute_linear_blend_alpha(false, true, true, 0.01, 0.04), 1.0);
    assert_eq!(compute_linear_blend_alpha(true, false, true, 0.01, 0.04), 1.0);
    assert_eq!(compute_linear_blend_alpha(true, true, false, 0.01, 0.04), 1.0);
    assert_eq!(compute_linear_blend_alpha(true, true, true, 0.01, 0.0), 1.0);
    assert_eq!(compute_linear_blend_alpha(true, true, true, f32::NAN, 0.04), 1.0);

    // Active continuous playback interpolates linearly across [0.0, 1.0].
    assert!((compute_linear_blend_alpha(true, true, true, 0.0, 0.04) - 0.0).abs() < 1e-6);
    assert!((compute_linear_blend_alpha(true, true, true, 0.02, 0.04) - 0.5).abs() < 1e-6);
    assert!((compute_linear_blend_alpha(true, true, true, 0.04, 0.04) - 1.0).abs() < 1e-6);
    assert!((compute_linear_blend_alpha(true, true, true, 0.10, 0.04) - 1.0).abs() < 1e-6);

    let mut state = FrameBlendState::new();
    assert!(!state.is_enabled());
    assert!(state.set_enabled(true));
    assert!(!state.set_enabled(true));
    state.set_playback_state(true, 25.0, 1.0); // 40ms frame interval

    let t0 = Instant::now();
    // First uploaded frame has no predecessor yet.
    assert!(!state.on_frame_upload(t0, true, false));
    assert!(!state.has_prev_frame());
    assert_eq!(state.sample_alpha(t0).0, 1.0);

    // Next frame 40ms later with matching dimensions promotes the previous slot.
    let t1 = t0 + Duration::from_millis(40);
    assert!(state.on_frame_upload(t1, true, true));
    assert!(state.has_prev_frame());
    let (a0, changed0) = state.sample_alpha(t1);
    assert!((a0 - 0.0).abs() < 1e-5 && changed0);
    let (a_mid, changed_mid) = state.sample_alpha(t1 + Duration::from_millis(20));
    assert!((a_mid - 0.5).abs() < 1e-3 && changed_mid);

    // Dimension change or large discontinuity drops history to avoid cross-scene ghosting.
    let t2 = t1 + Duration::from_millis(40);
    assert!(!state.on_frame_upload(t2, false, true));
    assert!(!state.has_prev_frame());

    let t3 = t2 + Duration::from_millis(40);
    assert!(state.on_frame_upload(t3, true, true));
    assert!(state.has_prev_frame());
    let t_jump = t3 + Duration::from_millis(500);
    assert!(!state.on_frame_upload(t_jump, true, true));
    assert!(!state.has_prev_frame());

    // Pausing snaps cleanly back to current frame (alpha = 1.0).
    let t4 = t_jump + Duration::from_millis(40);
    assert!(state.on_frame_upload(t4, true, true));
    let _ = state.sample_alpha(t4 + Duration::from_millis(10));
    assert!(state.set_playback_state(false, 25.0, 1.0));
    assert!(!state.has_prev_frame());
    assert_eq!(state.sample_alpha(t4 + Duration::from_millis(20)).0, 1.0);

    // Renderer wrapper preserves blend toggle across media resets and reports live status/FPS.
    let renderer_arc = YuvGlRenderer::new(None);
    let mut r = renderer_arc.lock().unwrap();
    assert!(!r.is_frame_blend_enabled());
    assert_eq!(r.interpolation_status(), InterpolationStatus::Off);
    assert_eq!(r.render_fps(), 0.0);
    assert!(!r.needs_continuous_repaint());
    r.set_frame_blend_enabled(true);
    r.set_playback_state(true, 24.0, 1.0);
    assert!(r.is_frame_blend_enabled());
    assert_eq!(r.interpolation_status(), InterpolationStatus::Ready);
    assert!(!r.needs_continuous_repaint()); // No frame uploaded/queued yet
    r.invalidate_blend_history();
    assert!(r.is_frame_blend_enabled());
    assert_eq!(r.interpolation_status(), InterpolationStatus::Ready);

    // Once active blending starts, a transient scene-cut skip (`continuous = false`)
    // must keep `Active` instead of flickering back to `Ready` in the Info panel.
    r.update_interp_status_after_upload(true);
    assert_eq!(r.interpolation_status(), InterpolationStatus::Active);
    r.update_interp_status_after_upload(false);
    assert_eq!(r.interpolation_status(), InterpolationStatus::Active);
    r.set_playback_state(false, 24.0, 1.0);
    assert_eq!(r.interpolation_status(), InterpolationStatus::Ready);
    r.set_playback_state(true, 24.0, 1.0);

    // Cached scene-cut thumbnail must clear on reset, invalidation, toggle, and pause.
    let dummy_thumb = [42_u8; SCENE_THUMB_LEN];
    r.last_luma_thumb = Some(dummy_thumb);
    r.reset_for_media(&sample_media(1920, 1080, None, None));
    assert!(r.last_luma_thumb.is_none());

    r.last_luma_thumb = Some(dummy_thumb);
    r.invalidate_blend_history();
    assert!(r.last_luma_thumb.is_none());

    r.last_luma_thumb = Some(dummy_thumb);
    r.set_frame_blend_enabled(false);
    assert!(r.last_luma_thumb.is_none());

    r.last_luma_thumb = Some(dummy_thumb);
    r.set_frame_blend_enabled(true);
    assert!(r.last_luma_thumb.is_none());

    r.last_luma_thumb = Some(dummy_thumb);
    r.set_playback_state(false, 24.0, 1.0);
    assert!(r.last_luma_thumb.is_none());
}

