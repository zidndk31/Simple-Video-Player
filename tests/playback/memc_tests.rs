use super::*;
use crate::playback::frame_blend::{InterpolationStatus, RenderFpsMeter};
use crate::playback::gl_shaders::FSR_VERT_SHADER;
use std::time::{Duration, Instant};

#[test]
fn test_compute_memc_pyramid_sizes() {
    assert_eq!(compute_memc_pyramid_sizes(0, 1080), ([0, 0], [0, 0]));
    assert_eq!(compute_memc_pyramid_sizes(1920, 0), ([0, 0], [0, 0]));

    // 4K & 1080p landscape cap longest fine side at 320 preserving 16:9 ratio.
    assert_eq!(compute_memc_pyramid_sizes(3840, 2160), ([320, 180], [160, 90]));
    assert_eq!(compute_memc_pyramid_sizes(1920, 1080), ([320, 180], [160, 90]));

    // 4K portrait preserves 9:16 ratio symmetrically.
    assert_eq!(compute_memc_pyramid_sizes(2160, 3840), ([180, 320], [90, 160]));

    // Small videos are never upscaled, while coarse stays >= 16 and <= fine.
    assert_eq!(compute_memc_pyramid_sizes(240, 136), ([240, 136], [120, 68]));
    assert_eq!(compute_memc_pyramid_sizes(24, 24), ([24, 24], [16, 16]));
    assert_eq!(compute_memc_pyramid_sizes(12, 12), ([12, 12], [12, 12]));
}

#[test]
fn test_memc_shader_uniforms_and_attributes_stay_in_sync() {
    for attr in ["a_pos", "a_uv"] {
        assert!(
            FSR_VERT_SHADER.contains(attr),
            "FSR_VERT_SHADER missing attribute `{attr}`"
        );
    }

    let checks: &[(&str, &str, &[&str])] = &[
        (
            "MEMC_LUMA_FRAG_SHADER",
            MEMC_LUMA_FRAG_SHADER,
            &["u_prev_y", "u_curr_y", "u_inv_src_size"],
        ),
        (
            "MEMC_DOWN_FRAG_SHADER",
            MEMC_DOWN_FRAG_SHADER,
            &["u_luma_tex", "u_inv_src_size"],
        ),
        (
            "MEMC_COARSE_FRAG_SHADER",
            MEMC_COARSE_FRAG_SHADER,
            &["u_luma_tex", "u_inv_size"],
        ),
        (
            "MEMC_FINE_FRAG_SHADER",
            MEMC_FINE_FRAG_SHADER,
            &["u_luma_tex", "u_coarse_flow", "u_inv_size", "u_coarse_inv_size"],
        ),
        (
            "MEMC_SMOOTH_FRAG_SHADER",
            MEMC_SMOOTH_FRAG_SHADER,
            &["u_flow_tex", "u_luma_tex", "u_inv_size"],
        ),
    ];

    for (name, src, uniforms) in checks {
        for uniform in *uniforms {
            assert!(
                src.contains(uniform),
                "{name} missing required uniform `{uniform}`"
            );
        }
    }
}

#[test]
fn test_render_fps_meter_ramp_steady_idle_and_reset() {
    let mut meter = RenderFpsMeter::new();
    let t0 = Instant::now();
    assert_eq!(meter.current_fps(t0), 0.0);

    // First single frame does not yet yield an FPS estimate.
    meter.record_present(t0);
    assert_eq!(meter.current_fps(t0), 0.0);

    // Startup ramp after >= 150ms and >= 2 frames reports initial FPS quickly.
    for i in 1..=10 {
        meter.record_present(t0 + Duration::from_millis(i * 16));
    }
    let startup_fps = meter.current_fps(t0 + Duration::from_millis(160));
    assert!(
        (startup_fps - 62.5).abs() < 12.0,
        "unexpected startup fps: {startup_fps}"
    );

    // Steady ~60fps over > 1s stabilizes around 60fps.
    for i in 11..=90 {
        meter.record_present(t0 + Duration::from_millis(i * 16));
    }
    let steady_fps = meter.current_fps(t0 + Duration::from_millis(90 * 16));
    assert!(
        (steady_fps - 62.5).abs() < 5.0,
        "unexpected steady fps: {steady_fps}"
    );

    // Idle gap > 1s resets reported FPS to 0.0.
    assert_eq!(meter.current_fps(t0 + Duration::from_millis(90 * 16 + 1100)), 0.0);

    // Explicit reset clears stored FPS immediately.
    meter.reset();
    assert_eq!(meter.current_fps(t0 + Duration::from_millis(90 * 16)), 0.0);
}

#[test]
fn test_interpolation_status_info_labels() {
    assert_eq!(InterpolationStatus::Off.info_label(), "Off");
    assert_eq!(InterpolationStatus::Ready.info_label(), "OpenGL MEMC (Ready)");
    assert_eq!(
        InterpolationStatus::MemcActive.info_label(),
        "OpenGL MEMC (Optical Flow)"
    );
    assert_eq!(
        InterpolationStatus::LinearFallback.info_label(),
        "OpenGL Linear (Fallback)"
    );
}

#[test]
fn test_should_record_render_fps_filters_redundant_ui_repaints() {
    use crate::playback::frame_blend::should_record_render_fps;

    // New decoded frame uploaded (interpolation off or on) always counts.
    assert!(should_record_render_fps(true, false, false));
    // Redundant UI repaint (mouse move, toast, timer) with interpolation off must NOT count.
    assert!(!should_record_render_fps(false, false, false));
    // Alpha change without a previous frame history must NOT count.
    assert!(!should_record_render_fps(false, false, true));
    // New interpolated frame synthesized from previous+current frame MUST count.
    assert!(should_record_render_fps(false, true, true));
    // Redundant repaint at an unchanged alpha (e.g. held at 1.0) must NOT count.
    assert!(!should_record_render_fps(false, true, false));
}
