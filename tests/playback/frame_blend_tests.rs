use super::*;
use std::time::Duration;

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
    assert_eq!(
        InterpolationStatus::Ready.info_label(),
        "OpenGL Linear (Ready)"
    );
    assert_eq!(
        InterpolationStatus::Active.info_label(),
        "OpenGL Linear (Blending)"
    );
}

#[test]
fn test_should_record_render_fps_filters_redundant_ui_repaints() {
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

#[test]
fn test_extract_luma_thumb_and_scene_cut_detection() {
    // Zero dimensions or truncated buffers return None.
    assert!(extract_luma_thumb(&[], 0, 100).is_none());
    assert!(extract_luma_thumb(&[], 100, 0).is_none());
    assert!(extract_luma_thumb(&[0_u8; 99], 10, 10).is_none());

    // Identical frames do not trigger a scene cut.
    let dark = [24_u8; SCENE_THUMB_LEN];
    let bright = [220_u8; SCENE_THUMB_LEN];
    assert!(!detect_scene_cut(&dark, &dark));

    // Small gradual brightness shift / panning stays continuous.
    let mut shifted = dark;
    for (i, px) in shifted.iter_mut().enumerate() {
        *px = if i % 4 == 0 { 40 } else { 28 };
    }
    assert!(!detect_scene_cut(&dark, &shifted));

    // Hard bright <-> dark cut triggers immediately.
    assert!(detect_scene_cut(&dark, &bright));
    assert!(detect_scene_cut(&bright, &dark));

    // High-contrast pattern switch triggers scene cut.
    let mut checker_a = [0_u8; SCENE_THUMB_LEN];
    let mut checker_b = [0_u8; SCENE_THUMB_LEN];
    for y in 0..SCENE_THUMB_H {
        for x in 0..SCENE_THUMB_W {
            let idx = y * SCENE_THUMB_W + x;
            let odd = (x + y) % 2 == 1;
            checker_a[idx] = if odd { 210 } else { 30 };
            checker_b[idx] = if odd { 30 } else { 210 };
        }
    }
    assert!(detect_scene_cut(&checker_a, &checker_b));

    // 2.39:1 letterboxed cut (black top/bottom bars ~22% of frame height, content changes cleanly).
    let (w, h) = (320_u32, 180_u32);
    let mut lb_a = vec![16_u8; (w * h) as usize];
    let mut lb_b = vec![16_u8; (w * h) as usize];
    for y in 22..158 {
        let row = y * w as usize;
        for x in 0..w as usize {
            lb_a[row + x] = 60;
            lb_b[row + x] = 115;
        }
    }
    let thumb_a = extract_luma_thumb(&lb_a, w, h).expect("thumb_a");
    let thumb_b = extract_luma_thumb(&lb_b, w, h).expect("thumb_b");
    assert!(detect_scene_cut(&thumb_a, &thumb_b));
}
