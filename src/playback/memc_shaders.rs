//! GLSL fragment shaders for 2-level bidirectional Optical Flow (MEMC) motion estimation.
//! All shaders use `#define NEW_SHADER_INTERFACE` and standard `SAMPLE2D` lookups for full
//! compatibility across OpenGL 3.3+, macOS OpenGL 4.1 Core, and OpenGL ES.
//! These passes reuse `FSR_VERT_SHADER` with identity UVs over `FsQuad`.

/// Pass 1: Downsample and pack previous and current luma planes into RG channels (`vec4(prev, curr, 0, 1)`).
pub(super) const MEMC_LUMA_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_prev_y;
uniform sampler2D u_curr_y;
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
    float p = 0.0;
    p += SAMPLE2D(u_prev_y, clamp(v_uv + vec2(-o.x, -o.y), vec2(0.0), vec2(1.0))).r;
    p += SAMPLE2D(u_prev_y, clamp(v_uv + vec2( o.x, -o.y), vec2(0.0), vec2(1.0))).r;
    p += SAMPLE2D(u_prev_y, clamp(v_uv + vec2(-o.x,  o.y), vec2(0.0), vec2(1.0))).r;
    p += SAMPLE2D(u_prev_y, clamp(v_uv + vec2( o.x,  o.y), vec2(0.0), vec2(1.0))).r;

    float c = 0.0;
    c += SAMPLE2D(u_curr_y, clamp(v_uv + vec2(-o.x, -o.y), vec2(0.0), vec2(1.0))).r;
    c += SAMPLE2D(u_curr_y, clamp(v_uv + vec2( o.x, -o.y), vec2(0.0), vec2(1.0))).r;
    c += SAMPLE2D(u_curr_y, clamp(v_uv + vec2(-o.x,  o.y), vec2(0.0), vec2(1.0))).r;
    c += SAMPLE2D(u_curr_y, clamp(v_uv + vec2( o.x,  o.y), vec2(0.0), vec2(1.0))).r;

    OUT_COLOR = vec4(p * 0.25, c * 0.25, 0.0, 1.0);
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

/// Pass 3: Coarse-level symmetric bidirectional 5-tap cross SAD search.
/// Outputs `vec4(vx_uv, vy_uv, best_sad, zero_sad)` into an `RGBA16F` target.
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

float eval_sad(vec2 uv, vec2 v_uv) {
    vec2 half_v = v_uv * 0.5;
    vec2 ox = vec2(u_inv_size.x, 0.0);
    vec2 oy = vec2(0.0, u_inv_size.y);
    float s = 0.0;
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv + ox - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + ox + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - ox - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv - ox + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv + oy - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + oy + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - oy - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv - oy + half_v, vec2(0.0), vec2(1.0))).g);
    return s * 0.2;
}

void main() {
    float zero_sad = eval_sad(v_uv, vec2(0.0));
    vec2 best_px = vec2(0.0);
    float best_cost = zero_sad;
    float best_sad = zero_sad;

    // Stage 1: wide 5x5 grid search spanning [-6, +6] coarse pixels in steps of 3.
    for (int dy = -2; dy <= 2; dy++) {
        for (int dx = -2; dx <= 2; dx++) {
            vec2 d_px = vec2(float(dx) * 3.0, float(dy) * 3.0);
            float sad = eval_sad(v_uv, d_px * u_inv_size);
            float cost = sad + 0.0025 * length(d_px);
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
            vec2 d_px = base_px + vec2(float(rx), float(ry));
            float sad = eval_sad(v_uv, d_px * u_inv_size);
            float cost = sad + 0.0025 * length(d_px);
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

/// Pass 4: Fine-level spatial candidate propagation, 3x3 refinement, and 1D parabolic subpixel fit.
/// Outputs `vec4(vx_uv, vy_uv, best_sad, zero_sad)` into an `RGBA16F` target.
pub(super) const MEMC_FINE_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_luma_tex;
uniform sampler2D u_coarse_flow;
uniform vec2 u_inv_size;
uniform vec2 u_coarse_inv_size;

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

float eval_sad(vec2 uv, vec2 v_uv) {
    vec2 half_v = v_uv * 0.5;
    vec2 ox = vec2(u_inv_size.x, 0.0);
    vec2 oy = vec2(0.0, u_inv_size.y);
    float s = 0.0;
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv + ox - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + ox + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - ox - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv - ox + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv + oy - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv + oy + half_v, vec2(0.0), vec2(1.0))).g);
    s += abs(SAMPLE2D(u_luma_tex, clamp(uv - oy - half_v, vec2(0.0), vec2(1.0))).r
           - SAMPLE2D(u_luma_tex, clamp(uv - oy + half_v, vec2(0.0), vec2(1.0))).g);
    return s * 0.2;
}

void main() {
    float zero_sad = eval_sad(v_uv, vec2(0.0));
    vec2 best_v = vec2(0.0);
    float best_sad = zero_sad;
    float best_cost = zero_sad;

    // Evaluate 5 coarse neighborhood candidates plus zero motion.
    vec2 c_offsets[5];
    c_offsets[0] = vec2(0.0, 0.0);
    c_offsets[1] = vec2(-u_coarse_inv_size.x, 0.0);
    c_offsets[2] = vec2( u_coarse_inv_size.x, 0.0);
    c_offsets[3] = vec2(0.0, -u_coarse_inv_size.y);
    c_offsets[4] = vec2(0.0,  u_coarse_inv_size.y);

    for (int i = 0; i < 5; i++) {
        vec2 cand_v = SAMPLE2D(u_coarse_flow, clamp(v_uv + c_offsets[i], vec2(0.0), vec2(1.0))).xy;
        float sad = eval_sad(v_uv, cand_v);
        float cost = sad + 0.0012 * length(cand_v / u_inv_size);
        if (cost < best_cost) {
            best_cost = cost;
            best_sad = sad;
            best_v = cand_v;
        }
    }

    // Local 3x3 fine-pixel refinement.
    vec2 base_v = best_v;
    for (int ry = -1; ry <= 1; ry++) {
        for (int rx = -1; rx <= 1; rx++) {
            vec2 cand_v = base_v + vec2(float(rx), float(ry)) * u_inv_size;
            float sad = eval_sad(v_uv, cand_v);
            float cost = sad + 0.0012 * length(cand_v / u_inv_size);
            if (cost < best_cost) {
                best_cost = cost;
                best_sad = sad;
                best_v = cand_v;
            }
        }
    }

    // 1D parabolic subpixel refinement along X and Y, clamped to [-0.5, +0.5] fine pixels.
    float s_xm = eval_sad(v_uv, best_v - vec2(u_inv_size.x, 0.0));
    float s_xp = eval_sad(v_uv, best_v + vec2(u_inv_size.x, 0.0));
    float denom_x = s_xm - 2.0 * best_sad + s_xp;
    float sub_x = (denom_x > 1e-4) ? clamp(0.5 * (s_xm - s_xp) / denom_x, -0.5, 0.5) : 0.0;

    float s_ym = eval_sad(v_uv, best_v - vec2(0.0, u_inv_size.y));
    float s_yp = eval_sad(v_uv, best_v + vec2(0.0, u_inv_size.y));
    float denom_y = s_ym - 2.0 * best_sad + s_yp;
    float sub_y = (denom_y > 1e-4) ? clamp(0.5 * (s_ym - s_yp) / denom_y, -0.5, 0.5) : 0.0;

    vec2 refined_v = best_v + vec2(sub_x, sub_y) * u_inv_size;
    float refined_sad = min(best_sad, eval_sad(v_uv, refined_v));
    OUT_COLOR = vec4(refined_v, refined_sad, zero_sad);
}
"#;

/// Pass 5: Edge-aware 3x3 bilateral smoothing of motion vectors and confidence estimation.
/// Outputs `vec4(smooth_vx_uv, smooth_vy_uv, confidence, best_sad)` into an `RGBA16F` target.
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

void main() {
    vec4 c_flow = SAMPLE2D(u_flow_tex, v_uv);
    vec2 c_pair = SAMPLE2D(u_luma_tex, v_uv).rg;
    float c_luma = 0.5 * (c_pair.r + c_pair.g);

    vec2 acc_v = vec2(0.0);
    float acc_w = 0.0;

    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            vec2 off = vec2(float(dx), float(dy)) * u_inv_size;
            vec2 suv = clamp(v_uv + off, vec2(0.0), vec2(1.0));
            vec4 n_flow = SAMPLE2D(u_flow_tex, suv);
            vec2 n_pair = SAMPLE2D(u_luma_tex, suv).rg;
            float n_luma = 0.5 * (n_pair.r + n_pair.g);

            float spatial = (dx == 0 && dy == 0) ? 1.0 : ((dx == 0 || dy == 0) ? 0.5 : 0.25);
            float luma_w = exp(-abs(n_luma - c_luma) * 14.0);
            float qual_w = 1.0 / (0.02 + n_flow.z);
            float w = spatial * luma_w * qual_w;

            acc_v += n_flow.xy * w;
            acc_w += w;
        }
    }

    vec2 smooth_v = (acc_w > 1e-5) ? (acc_v / acc_w) : c_flow.xy;
    float confidence = 1.0 - smoothstep(0.06, 0.22, c_flow.z);
    OUT_COLOR = vec4(smooth_v, confidence, c_flow.z);
}
"#;
