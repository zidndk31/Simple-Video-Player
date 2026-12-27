//! GLSL fragment shaders for 2-level bidirectional Optical Flow (MEMC) motion estimation.
//! All shaders use `#define NEW_SHADER_INTERFACE` and standard `SAMPLE2D` lookups for full
//! compatibility across OpenGL 3.3+, macOS OpenGL 4.1 Core, and OpenGL ES.
//! These passes reuse `FSR_VERT_SHADER` with identity UVs over `FsQuad`.

/// Pass 1: Anti-aliased 4x4 stratified bilinear area average packing previous and current luma
/// planes into RG channels (`vec4(prev, curr, 0, 1)`).
pub(super) const MEMC_LUMA_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_prev_y;
uniform sampler2D u_curr_y;
uniform vec2 u_inv_dst_size;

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
    float p = 0.0;
    float c = 0.0;
    for (int dy = 0; dy < 4; dy++) {
        for (int dx = 0; dx < 4; dx++) {
            vec2 off = vec2((float(dx) - 1.5) * 0.25, (float(dy) - 1.5) * 0.25) * u_inv_dst_size;
            vec2 uv = clamp(v_uv + off, vec2(0.0), vec2(1.0));
            p += SAMPLE2D(u_prev_y, uv).r;
            c += SAMPLE2D(u_curr_y, uv).r;
        }
    }
    OUT_COLOR = vec4(p * 0.0625, c * 0.0625, 0.0, 1.0);
}
"#;

/// Pass 2: 4-tap box downsample of packed `(prev, curr)` luma pyramid from fine to coarse level.
pub(super) const MEMC_DOWN_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_luma_tex;
uniform vec2 u_inv_src_size;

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
    vec2 o = u_inv_src_size * 0.5;
    vec2 sum = vec2(0.0);
    sum += SAMPLE2D(u_luma_tex, clamp(v_uv + vec2(-o.x, -o.y), vec2(0.0), vec2(1.0))).rg;
    sum += SAMPLE2D(u_luma_tex, clamp(v_uv + vec2( o.x, -o.y), vec2(0.0), vec2(1.0))).rg;
    sum += SAMPLE2D(u_luma_tex, clamp(v_uv + vec2(-o.x,  o.y), vec2(0.0), vec2(1.0))).rg;
    sum += SAMPLE2D(u_luma_tex, clamp(v_uv + vec2( o.x,  o.y), vec2(0.0), vec2(1.0))).rg;
    OUT_COLOR = vec4(sum * 0.25, 0.0, 1.0);
}
"#;

/// Pass 3: Coarse-level symmetric bidirectional 3x3 block SAD search with gapless step-2 grid
/// and zero-motion hysteresis. Outputs `vec4(vx_uv, vy_uv, best_sad, zero_sad)` into `RGBA16F`.
pub(super) const MEMC_COARSE_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_luma_tex;
uniform vec2 u_inv_size;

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

float eval_sad(vec2 uv, vec2 v_delta) {
    vec2 half_v = v_delta * 0.5;
    vec2 p_uv = uv - half_v;
    vec2 c_uv = uv + half_v;
    float oob = (p_uv.x < 0.0 || p_uv.x > 1.0 || p_uv.y < 0.0 || p_uv.y > 1.0
              || c_uv.x < 0.0 || c_uv.x > 1.0 || c_uv.y < 0.0 || c_uv.y > 1.0) ? 0.03 : 0.0;
    float s = 0.0;
    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            vec2 off = vec2(float(dx), float(dy)) * u_inv_size;
            float w = (dx == 0 && dy == 0) ? 2.0 : ((dx == 0 || dy == 0) ? 1.0 : 0.75);
            float p = SAMPLE2D(u_luma_tex, clamp(p_uv + off, vec2(0.0), vec2(1.0))).r;
            float c = SAMPLE2D(u_luma_tex, clamp(c_uv + off, vec2(0.0), vec2(1.0))).g;
            s += abs(p - c) * w;
        }
    }
    return s * (1.0 / 9.0) + oob;
}

void main() {
    float zero_sad = eval_sad(v_uv, vec2(0.0));
    if (zero_sad < 0.006) {
        OUT_COLOR = vec4(0.0, 0.0, zero_sad, zero_sad);
        return;
    }

    vec2 best_px = vec2(0.0);
    float best_cost = zero_sad;
    float best_sad = zero_sad;

    // Stage 1: gapless 7x7 grid search spanning [-6, +6] coarse pixels in steps of 2.
    for (int dy = -3; dy <= 3; dy++) {
        for (int dx = -3; dx <= 3; dx++) {
            if (dx == 0 && dy == 0) {
                continue;
            }
            vec2 d_px = vec2(float(dx) * 2.0, float(dy) * 2.0);
            float sad = eval_sad(v_uv, d_px * u_inv_size);
            float cost = sad + 0.006 + 0.003 * length(d_px);
            if (cost < best_cost) {
                best_cost = cost;
                best_sad = sad;
                best_px = d_px;
            }
        }
    }

    // Stage 2: local 3x3 single-pixel refinement around best coarse grid candidate.
    vec2 base_px = best_px;
    for (int ry = -1; ry <= 1; ry++) {
        for (int rx = -1; rx <= 1; rx++) {
            if (rx == 0 && ry == 0) {
                continue;
            }
            vec2 d_px = base_px + vec2(float(rx), float(ry));
            float dist = length(d_px);
            float sad = eval_sad(v_uv, d_px * u_inv_size);
            float cost = (dist < 1e-4) ? sad : (sad + 0.006 + 0.003 * dist);
            if (cost < best_cost) {
                best_cost = cost;
                best_sad = sad;
                best_px = d_px;
            }
        }
    }

    OUT_COLOR = vec4(best_px * u_inv_size, best_sad, zero_sad);
}
"#;

/// Pass 4 (shared Mid & Fine): parent candidate propagation, 3x3 refinement, and guarded 1D
/// parabolic subpixel fit. Outputs `vec4(vx_uv, vy_uv, best_sad, zero_sad)` into `RGBA16F`.
pub(super) const MEMC_FINE_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_luma_tex;
uniform sampler2D u_coarse_flow;
uniform vec2 u_inv_size;
uniform vec2 u_coarse_inv_size;
uniform float u_subpixel_enable;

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

float eval_sad(vec2 uv, vec2 v_delta) {
    vec2 half_v = v_delta * 0.5;
    vec2 p_uv = uv - half_v;
    vec2 c_uv = uv + half_v;
    float oob = (p_uv.x < 0.0 || p_uv.x > 1.0 || p_uv.y < 0.0 || p_uv.y > 1.0
              || c_uv.x < 0.0 || c_uv.x > 1.0 || c_uv.y < 0.0 || c_uv.y > 1.0) ? 0.03 : 0.0;
    float s = 0.0;
    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            vec2 off = vec2(float(dx), float(dy)) * u_inv_size;
            float w = (dx == 0 && dy == 0) ? 2.0 : ((dx == 0 || dy == 0) ? 1.0 : 0.75);
            float p = SAMPLE2D(u_luma_tex, clamp(p_uv + off, vec2(0.0), vec2(1.0))).r;
            float c = SAMPLE2D(u_luma_tex, clamp(c_uv + off, vec2(0.0), vec2(1.0))).g;
            s += abs(p - c) * w;
        }
    }
    return s * (1.0 / 9.0) + oob;
}

float motion_cost(float sad, vec2 v_delta) {
    float dist_px = length(v_delta / u_inv_size);
    return (dist_px < 1e-4) ? sad : (sad + 0.005 + 0.0015 * dist_px);
}

void main() {
    float zero_sad = eval_sad(v_uv, vec2(0.0));
    if (zero_sad < 0.008) {
        OUT_COLOR = vec4(0.0, 0.0, zero_sad, zero_sad);
        return;
    }

    vec2 best_v = vec2(0.0);
    float best_sad = zero_sad;
    float best_cost = zero_sad;

    // Evaluate 5 parent neighborhood candidates plus zero motion.
    vec2 c_offsets[5];
    c_offsets[0] = vec2(0.0, 0.0);
    c_offsets[1] = vec2(-u_coarse_inv_size.x, 0.0);
    c_offsets[2] = vec2( u_coarse_inv_size.x, 0.0);
    c_offsets[3] = vec2(0.0, -u_coarse_inv_size.y);
    c_offsets[4] = vec2(0.0,  u_coarse_inv_size.y);

    for (int i = 0; i < 5; i++) {
        vec2 cand_v = SAMPLE2D(u_coarse_flow, clamp(v_uv + c_offsets[i], vec2(0.0), vec2(1.0))).xy;
        if (dot(cand_v, cand_v) < 1e-10) {
            continue;
        }
        float sad = eval_sad(v_uv, cand_v);
        float cost = motion_cost(sad, cand_v);
        if (cost < best_cost) {
            best_cost = cost;
            best_sad = sad;
            best_v = cand_v;
        }
    }

    // Local 3x3 single-pixel refinement.
    vec2 base_v = best_v;
    for (int ry = -1; ry <= 1; ry++) {
        for (int rx = -1; rx <= 1; rx++) {
            if (rx == 0 && ry == 0) {
                continue;
            }
            vec2 cand_v = base_v + vec2(float(rx), float(ry)) * u_inv_size;
            float sad = eval_sad(v_uv, cand_v);
            float cost = motion_cost(sad, cand_v);
            if (cost < best_cost) {
                best_cost = cost;
                best_sad = sad;
                best_v = cand_v;
            }
        }
    }

    // Guarded 1D parabolic subpixel refinement: skip static low-error pixels and only accept
    // subpixel shifts that strictly improve SAD beyond noise margin.
    if (u_subpixel_enable > 0.5 && (dot(best_v, best_v) > 1e-10 || zero_sad >= 0.020)) {
        float s_xm = eval_sad(v_uv, best_v - vec2(u_inv_size.x, 0.0));
        float s_xp = eval_sad(v_uv, best_v + vec2(u_inv_size.x, 0.0));
        float denom_x = s_xm - 2.0 * best_sad + s_xp;
        float sub_x = (denom_x > 2e-3) ? clamp(0.5 * (s_xm - s_xp) / denom_x, -0.5, 0.5) : 0.0;

        float s_ym = eval_sad(v_uv, best_v - vec2(0.0, u_inv_size.y));
        float s_yp = eval_sad(v_uv, best_v + vec2(0.0, u_inv_size.y));
        float denom_y = s_ym - 2.0 * best_sad + s_yp;
        float sub_y = (denom_y > 2e-3) ? clamp(0.5 * (s_ym - s_yp) / denom_y, -0.5, 0.5) : 0.0;

        vec2 refined_v = best_v + vec2(sub_x, sub_y) * u_inv_size;
        float sub_sad = eval_sad(v_uv, refined_v);
        if (sub_sad + 0.002 < best_sad) {
            best_v = refined_v;
            best_sad = sub_sad;
        }
    }

    OUT_COLOR = vec4(best_v, best_sad, zero_sad);
}
"#;

/// Pass 5: 5-tap cross vector median + vector-discontinuity bilateral smoothing + zero-motion
/// verification. Outputs `vec4(smooth_vx_uv, smooth_vy_uv, confidence, smooth_sad)` into `RGBA16F`.
pub(super) const MEMC_SMOOTH_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_flow_tex;
uniform sampler2D u_luma_tex;
uniform vec2 u_inv_size;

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

float eval_verify_sad(vec2 uv, vec2 v_delta) {
    vec2 half_v = v_delta * 0.5;
    vec2 p_uv = uv - half_v;
    vec2 c_uv = uv + half_v;
    vec2 ox = vec2(u_inv_size.x, 0.0);
    vec2 oy = vec2(0.0, u_inv_size.y);
    float s = 0.0;
    s += abs(SAMPLE2D(u_luma_tex, clamp(p_uv, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(c_uv, vec2(0.0), vec2(1.0))).g) * 2.0;
    s += abs(SAMPLE2D(u_luma_tex, clamp(p_uv + ox, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(c_uv + ox, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(p_uv - ox, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(c_uv - ox, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(p_uv + oy, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(c_uv + oy, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(p_uv - oy, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(c_uv - oy, vec2(0.0), vec2(1.0))).g);
    return s * (1.0 / 6.0);
}

void main() {
    // Stage 1: 5-tap cross vector median in pixel units to reject isolated outlier vectors.
    vec2 vecs[5];
    vecs[0] = SAMPLE2D(u_flow_tex, v_uv).xy;
    vecs[1] = SAMPLE2D(u_flow_tex, clamp(v_uv + vec2(-u_inv_size.x, 0.0), vec2(0.0), vec2(1.0))).xy;
    vecs[2] = SAMPLE2D(u_flow_tex, clamp(v_uv + vec2( u_inv_size.x, 0.0), vec2(0.0), vec2(1.0))).xy;
    vecs[3] = SAMPLE2D(u_flow_tex, clamp(v_uv + vec2(0.0, -u_inv_size.y), vec2(0.0), vec2(1.0))).xy;
    vecs[4] = SAMPLE2D(u_flow_tex, clamp(v_uv + vec2(0.0,  u_inv_size.y), vec2(0.0), vec2(1.0))).xy;

    vec2 med_v = vecs[0];
    float best_l1 = 1e9;
    for (int i = 0; i < 5; i++) {
        float l1_sum = 0.0;
        for (int j = 0; j < 5; j++) {
            vec2 d = (vecs[i] - vecs[j]) / u_inv_size;
            l1_sum += abs(d.x) + abs(d.y);
        }
        if (l1_sum < best_l1) {
            best_l1 = l1_sum;
            med_v = vecs[i];
        }
    }

    // Stage 2: 3x3 joint bilateral smoothing anchored on `med_v` to preserve motion edges.
    vec2 c_pair = SAMPLE2D(u_luma_tex, v_uv).rg;
    vec2 acc_v = vec2(0.0);
    float acc_w = 0.0;

    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            vec2 off = vec2(float(dx), float(dy)) * u_inv_size;
            vec2 suv = clamp(v_uv + off, vec2(0.0), vec2(1.0));
            vec4 n_flow = SAMPLE2D(u_flow_tex, suv);
            vec2 n_pair = SAMPLE2D(u_luma_tex, suv).rg;

            float spatial = (dx == 0 && dy == 0) ? 1.0 : ((dx == 0 || dy == 0) ? 0.5 : 0.25);
            float luma_diff = abs(n_pair.r - c_pair.r) + abs(n_pair.g - c_pair.g);
            float luma_w = exp(-luma_diff * 10.0);
            float vec_diff_px = length((n_flow.xy - med_v) / u_inv_size);
            float vec_w = exp(-vec_diff_px * 1.6);
            float qual_w = 1.0 / (0.015 + n_flow.z);
            float w = spatial * luma_w * vec_w * qual_w;

            acc_v += n_flow.xy * w;
            acc_w += w;
        }
    }

    vec2 smooth_v = (acc_w > 1e-5) ? (acc_v / acc_w) : med_v;
    if (length(smooth_v / u_inv_size) < 0.08) {
        smooth_v = vec2(0.0);
    }

    // Stage 3: verify smoothed vector beats zero motion beyond noise hysteresis.
    float zero_sad = eval_verify_sad(v_uv, vec2(0.0));
    float smooth_sad = zero_sad;
    if (dot(smooth_v, smooth_v) > 1e-10) {
        float cand_sad = eval_verify_sad(v_uv, smooth_v);
        if (cand_sad + 0.004 < zero_sad) {
            smooth_sad = cand_sad;
        } else {
            smooth_v = vec2(0.0);
        }
    }

    float confidence = 1.0 - smoothstep(0.045, 0.13, smooth_sad);
    OUT_COLOR = vec4(smooth_v, confidence, smooth_sad);
}
"#;
