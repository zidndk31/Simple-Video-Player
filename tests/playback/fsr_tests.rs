use super::*;

/// Reference CPU implementation of the RCAS fragment shader math for verifying numerical stability.
fn eval_rcas_pixel(
    b: [f32; 3],
    d: [f32; 3],
    e: [f32; 3],
    f: [f32; 3],
    h: [f32; 3],
    sharpness_gain: f32,
) -> [f32; 3] {
    let luma = |c: [f32; 3]| c[1] + 0.5 * (c[0] + c[2]);
    let (bl, dl, el, fl, hl) = (luma(b), luma(d), luma(e), luma(f), luma(h));
    let nz_raw = 0.25 * (bl + dl + fl + hl) - el;
    let max_l = bl.max(dl).max(fl).max(hl).max(el);
    let min_l = bl.min(dl).min(fl).min(hl).min(el);
    let nz = -0.5 * (nz_raw.abs() / (max_l - min_l).max(1e-5)).clamp(0.0, 1.0) + 1.0;

    let mut lobe_max = f32::NEG_INFINITY;
    for ch in 0..3 {
        let mn4 = b[ch].min(d[ch]).min(f[ch]).min(h[ch]);
        let mx4 = b[ch].max(d[ch]).max(f[ch]).max(h[ch]);
        let hit_min = mn4.min(e[ch]) / (4.0 * mx4).max(1e-5);
        let hit_max = (1.0 - mx4.max(e[ch])) / (4.0 * mn4 - 4.0).min(-1e-5);
        let lobe_ch = (-hit_min).max(hit_max);
        lobe_max = lobe_max.max(lobe_ch);
    }

    let lobe = lobe_max.min(0.0).max(-FSR_RCAS_LIMIT) * sharpness_gain * nz;
    let rcp_l = 1.0 / (4.0 * lobe + 1.0);
    let mut out = [0.0_f32; 3];
    for ch in 0..3 {
        out[ch] = ((lobe * (b[ch] + d[ch] + f[ch] + h[ch]) + e[ch]) * rcp_l).clamp(0.0, 1.0);
    }
    out
}

#[test]
fn test_fsr_plan_selection_upscale_native_and_downscale() {
    // Upscaling on both axes -> full EASU + RCAS
    assert_eq!(
        FsrPlan::decide([1920, 1080], [3840, 2160]),
        FsrPlan::EasuAndRcas
    );
    assert_eq!(
        FsrPlan::decide([1280, 720], [2560, 1440]),
        FsrPlan::EasuAndRcas
    );
    // Upscaling on only one axis (non-square/cropped edge case) -> EASU + RCAS
    assert_eq!(
        FsrPlan::decide([1920, 1080], [1921, 1080]),
        FsrPlan::EasuAndRcas
    );

    // Exact 1:1 native pixel match -> skip EASU, direct RCAS
    assert_eq!(
        FsrPlan::decide([1920, 1080], [1920, 1080]),
        FsrPlan::RcasDirect
    );

    // Downscaling -> hardware bilinear downsample + RCAS
    assert_eq!(
        FsrPlan::decide([3840, 2160], [1920, 1080]),
        FsrPlan::DownsampleAndRcas
    );
    assert_eq!(
        FsrPlan::decide([1920, 1080], [1920, 1079]),
        FsrPlan::DownsampleAndRcas
    );
}

#[test]
fn test_rotated_dimensions_swaps_odd_quarters() {
    assert_eq!(rotated_dimensions(1920, 1080, 0), [1920, 1080]);
    assert_eq!(rotated_dimensions(1920, 1080, 1), [1080, 1920]);
    assert_eq!(rotated_dimensions(1920, 1080, 2), [1920, 1080]);
    assert_eq!(rotated_dimensions(1920, 1080, 3), [1080, 1920]);
    assert_eq!(rotated_dimensions(1920, 1080, 5), [1080, 1920]);
}

#[test]
fn test_rcas_sharpness_gain_bounds_and_reference_values() {
    assert!((rcas_sharpness_gain(0.0) - 1.0).abs() < 1e-6);
    assert!((rcas_sharpness_gain(2.0) - 0.25).abs() < 1e-6);
    assert!((rcas_sharpness_gain(DEFAULT_RCAS_SHARPNESS_STOPS) - (-0.2_f32).exp2()).abs() < 1e-6);

    // Out-of-range and non-finite inputs must clamp cleanly without producing NaN/Inf.
    assert!((rcas_sharpness_gain(-3.0) - 1.0).abs() < 1e-6);
    assert!((rcas_sharpness_gain(10.0) - 0.25).abs() < 1e-6);
    assert!(
        (rcas_sharpness_gain(f32::NAN) - rcas_sharpness_gain(DEFAULT_RCAS_SHARPNESS_STOPS)).abs()
            < 1e-6
    );
}

#[test]
fn test_rcas_math_preserves_flat_regions_clamps_edges_and_sharpens_mid_contrast() {
    let gain = rcas_sharpness_gain(DEFAULT_RCAS_SHARPNESS_STOPS);

    // 1. Flat region must remain unchanged.
    let flat = [0.5, 0.5, 0.5];
    let out_flat = eval_rcas_pixel(flat, flat, flat, flat, flat, gain);
    for ch in 0..3 {
        assert!((out_flat[ch] - 0.5).abs() < 1e-5);
    }

    // 2. Hard black/white impulse must not overshoot or undershoot.
    let black = [0.0, 0.0, 0.0];
    let white = [1.0, 1.0, 1.0];
    let out_dark_edge = eval_rcas_pixel(white, white, black, white, white, gain);
    let out_bright_edge = eval_rcas_pixel(black, black, white, black, black, gain);
    assert!(out_dark_edge.iter().all(|&c| c.abs() < 1e-5));
    assert!(out_bright_edge.iter().all(|&c| (c - 1.0).abs() < 1e-5));

    // 3. Moderate edge contrast should be gently enhanced while staying within [0, 1].
    let lo = [0.4, 0.4, 0.4];
    let hi = [0.6, 0.6, 0.6];
    let out_mid = eval_rcas_pixel(lo, lo, hi, lo, lo, gain);
    assert!(
        out_mid[0] > 0.6 && out_mid[0] < 0.95,
        "expected gentle sharpening above 0.6, got {}",
        out_mid[0]
    );
}

#[test]
fn test_easu_and_rcas_shader_uniforms_and_attributes_stay_in_sync() {
    for attr in ["a_pos", "a_uv", "NEW_SHADER_INTERFACE"] {
        assert!(
            FSR_VERT_SHADER.contains(attr),
            "FSR vertex shader missing `{attr}`"
        );
    }
    for uniform in ["u_tex", "u_src_size", "u_inv_src_size", "NEW_SHADER_INTERFACE"] {
        assert!(
            FSR_EASU_FRAG_SHADER.contains(uniform),
            "FSR EASU shader missing `{uniform}`"
        );
    }
    for uniform in ["u_tex", "u_inv_size", "u_sharpness", "NEW_SHADER_INTERFACE"] {
        assert!(
            FSR_RCAS_FRAG_SHADER.contains(uniform),
            "FSR RCAS shader missing `{uniform}`"
        );
    }

    // Status labels must remain non-empty and human-readable for the Info panel.
    for status in [
        FsrStatus::Off,
        FsrStatus::Ready,
        FsrStatus::EasuAndRcas,
        FsrStatus::RcasOnly,
        FsrStatus::Failed,
    ] {
        assert!(!status.info_label().is_empty());
    }
}
