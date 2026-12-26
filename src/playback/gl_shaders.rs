//! GLSL shader sources for planar YUV420P rendering and AMD FidelityFX FSR 1.0 (EASU + RCAS).
//! All shaders use `#define NEW_SHADER_INTERFACE` and standard `SAMPLE2D` lookups for full
//! compatibility across OpenGL 3.3+, macOS OpenGL 4.1 Core, and OpenGL ES.

pub(super) const VERT_SHADER: &str = r#"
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

pub(super) const FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision mediump float;
#endif

uniform sampler2D u_tex_y;
uniform sampler2D u_tex_u;
uniform sampler2D u_tex_v;
uniform sampler2D u_prev_tex_y;
uniform sampler2D u_prev_tex_u;
uniform sampler2D u_prev_tex_v;
uniform sampler2D u_flow_tex;
uniform float u_blend_alpha;
uniform float u_memc_strength;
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
    float y_raw;
    float u_raw;
    float v_raw;

    if (u_blend_alpha < 0.999) {
        if (u_memc_strength > 0.5) {
            vec4 f = SAMPLE2D(u_flow_tex, v_uv);
            float cut_factor = smoothstep(0.20, 0.34, f.w);
            vec2 flow = f.xy * f.z * (1.0 - cut_factor);
            vec2 uv_prev = clamp(v_uv - flow * u_blend_alpha, vec2(0.0), vec2(1.0));
            vec2 uv_curr = clamp(v_uv + flow * (1.0 - u_blend_alpha), vec2(0.0), vec2(1.0));
            float t = mix(u_blend_alpha, step(0.5, u_blend_alpha), cut_factor);

            float cy = SAMPLE2D(u_tex_y, uv_curr).r;
            float cu = SAMPLE2D(u_tex_u, uv_curr).r;
            float cv = SAMPLE2D(u_tex_v, uv_curr).r;
            float py = SAMPLE2D(u_prev_tex_y, uv_prev).r;
            float pu = SAMPLE2D(u_prev_tex_u, uv_prev).r;
            float pv = SAMPLE2D(u_prev_tex_v, uv_prev).r;

            y_raw = mix(py, cy, t);
            u_raw = mix(pu, cu, t);
            v_raw = mix(pv, cv, t);
        } else {
            y_raw = SAMPLE2D(u_tex_y, v_uv).r;
            u_raw = SAMPLE2D(u_tex_u, v_uv).r;
            v_raw = SAMPLE2D(u_tex_v, v_uv).r;
            float py_raw = SAMPLE2D(u_prev_tex_y, v_uv).r;
            float pu_raw = SAMPLE2D(u_prev_tex_u, v_uv).r;
            float pv_raw = SAMPLE2D(u_prev_tex_v, v_uv).r;
            y_raw = mix(py_raw, y_raw, u_blend_alpha);
            u_raw = mix(pu_raw, u_raw, u_blend_alpha);
            v_raw = mix(pv_raw, v_raw, u_blend_alpha);
        }
    } else {
        y_raw = SAMPLE2D(u_tex_y, v_uv).r;
        u_raw = SAMPLE2D(u_tex_u, v_uv).r;
        v_raw = SAMPLE2D(u_tex_v, v_uv).r;
    }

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

pub(super) const FSR_VERT_SHADER: &str = r#"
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
    v_uv = a_uv;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// AMD FidelityFX FSR 1.0 EASU (Edge-Adaptive Spatial Upsampling) fragment shader.
/// Uses standard `SAMPLE2D` texel-center fetches so it runs across OpenGL 3.3+, macOS OpenGL 4.1, and GLES.
pub(super) const FSR_EASU_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_tex;
uniform vec2 u_src_size;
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

float fsr_luma(vec3 c) {
    return c.g + 0.5 * (c.r + c.b);
}

vec3 sample_texel(vec2 base, vec2 offset) {
    return SAMPLE2D(u_tex, (base + offset + vec2(0.5)) * u_inv_src_size).rgb;
}

void fsr_easu_set(
    inout vec2 dir,
    inout float len,
    vec2 pp,
    bool biS,
    bool biT,
    bool biU,
    bool biV,
    float lA,
    float lB,
    float lC,
    float lD,
    float lE
) {
    float w = 0.0;
    if (biS) w = (1.0 - pp.x) * (1.0 - pp.y);
    if (biT) w = pp.x * (1.0 - pp.y);
    if (biU) w = (1.0 - pp.x) * pp.y;
    if (biV) w = pp.x * pp.y;

    float dc = lD - lC;
    float cb = lC - lB;
    float lenX = max(abs(dc), abs(cb));
    float dirX = lD - lB;
    dir.x += dirX * w;
    lenX = clamp(abs(dirX) / max(lenX, 1e-5), 0.0, 1.0);
    lenX *= lenX;
    len += lenX * w;

    float ec = lE - lC;
    float ca = lC - lA;
    float lenY = max(abs(ec), abs(ca));
    float dirY = lE - lA;
    dir.y += dirY * w;
    lenY = clamp(abs(dirY) / max(lenY, 1e-5), 0.0, 1.0);
    lenY *= lenY;
    len += lenY * w;
}

void fsr_easu_tap(
    inout vec3 aC,
    inout float aW,
    vec2 off,
    vec2 dir,
    vec2 len2,
    float lob,
    float clp,
    vec3 c
) {
    vec2 v = vec2(
        off.x * dir.x + off.y * dir.y,
        -off.x * dir.y + off.y * dir.x
    ) * len2;
    float d2 = min(dot(v, v), clp);
    float wB = (2.0 / 5.0) * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = (25.0 / 16.0) * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;
    aC += c * w;
    aW += w;
}

void main() {
    vec2 pp = v_uv * u_src_size - vec2(0.5);
    vec2 fp = floor(pp);
    pp -= fp;

    // 12-tap cross footprint around the central 2x2 neighborhood (f, g, j, k):
    //       b  c
    //    e  f  g  h
    //    i  j  k  l
    //       n  o
    vec3 b = sample_texel(fp, vec2( 0.0, -1.0));
    vec3 c = sample_texel(fp, vec2( 1.0, -1.0));
    vec3 e = sample_texel(fp, vec2(-1.0,  0.0));
    vec3 f = sample_texel(fp, vec2( 0.0,  0.0));
    vec3 g = sample_texel(fp, vec2( 1.0,  0.0));
    vec3 h = sample_texel(fp, vec2( 2.0,  0.0));
    vec3 i = sample_texel(fp, vec2(-1.0,  1.0));
    vec3 j = sample_texel(fp, vec2( 0.0,  1.0));
    vec3 k = sample_texel(fp, vec2( 1.0,  1.0));
    vec3 l = sample_texel(fp, vec2( 2.0,  1.0));
    vec3 n = sample_texel(fp, vec2( 0.0,  2.0));
    vec3 o = sample_texel(fp, vec2( 1.0,  2.0));

    float bL = fsr_luma(b);
    float cL = fsr_luma(c);
    float eL = fsr_luma(e);
    float fL = fsr_luma(f);
    float gL = fsr_luma(g);
    float hL = fsr_luma(h);
    float iL = fsr_luma(i);
    float jL = fsr_luma(j);
    float kL = fsr_luma(k);
    float lL = fsr_luma(l);
    float nL = fsr_luma(n);
    float oL = fsr_luma(o);

    vec2 dir = vec2(0.0);
    float len = 0.0;
    fsr_easu_set(dir, len, pp, true,  false, false, false, bL, eL, fL, gL, jL);
    fsr_easu_set(dir, len, pp, false, true,  false, false, cL, fL, gL, hL, kL);
    fsr_easu_set(dir, len, pp, false, false, true,  false, fL, iL, jL, kL, nL);
    fsr_easu_set(dir, len, pp, false, false, false, true,  gL, jL, kL, lL, oL);

    float dirR = dot(dir, dir);
    if (dirR < (1.0 / 32768.0)) {
        dir = vec2(1.0, 0.0);
    } else {
        dir *= inversesqrt(dirR);
    }

    len = len * 0.5;
    len *= len;

    float stretch = dot(dir, dir) / max(abs(dir.x), abs(dir.y));
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;

    vec3 min4 = min(min(f, g), min(j, k));
    vec3 max4 = max(max(f, g), max(j, k));

    vec3 aC = vec3(0.0);
    float aW = 0.0;
    fsr_easu_tap(aC, aW, vec2( 0.0, -1.0) - pp, dir, len2, lob, clp, b);
    fsr_easu_tap(aC, aW, vec2( 1.0, -1.0) - pp, dir, len2, lob, clp, c);
    fsr_easu_tap(aC, aW, vec2(-1.0,  0.0) - pp, dir, len2, lob, clp, e);
    fsr_easu_tap(aC, aW, vec2( 0.0,  0.0) - pp, dir, len2, lob, clp, f);
    fsr_easu_tap(aC, aW, vec2( 1.0,  0.0) - pp, dir, len2, lob, clp, g);
    fsr_easu_tap(aC, aW, vec2( 2.0,  0.0) - pp, dir, len2, lob, clp, h);
    fsr_easu_tap(aC, aW, vec2(-1.0,  1.0) - pp, dir, len2, lob, clp, i);
    fsr_easu_tap(aC, aW, vec2( 0.0,  1.0) - pp, dir, len2, lob, clp, j);
    fsr_easu_tap(aC, aW, vec2( 1.0,  1.0) - pp, dir, len2, lob, clp, k);
    fsr_easu_tap(aC, aW, vec2( 2.0,  1.0) - pp, dir, len2, lob, clp, l);
    fsr_easu_tap(aC, aW, vec2( 0.0,  2.0) - pp, dir, len2, lob, clp, n);
    fsr_easu_tap(aC, aW, vec2( 1.0,  2.0) - pp, dir, len2, lob, clp, o);

    vec3 rgb = clamp(aC / max(aW, 1e-5), min4, max4);
    OUT_COLOR = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;

/// AMD FidelityFX FSR 1.0 RCAS (Robust Contrast Adaptive Sharpening) fragment shader with denoise.
pub(super) const FSR_RCAS_FRAG_SHADER: &str = r#"
#ifdef GL_ES
    precision highp float;
#endif

uniform sampler2D u_tex;
uniform vec2 u_inv_size;
uniform float u_sharpness;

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

float fsr_luma(vec3 c) {
    return c.g + 0.5 * (c.r + c.b);
}

void main() {
    vec3 b = SAMPLE2D(u_tex, v_uv + vec2(0.0,  u_inv_size.y)).rgb;
    vec3 d = SAMPLE2D(u_tex, v_uv + vec2(-u_inv_size.x, 0.0)).rgb;
    vec3 e = SAMPLE2D(u_tex, v_uv).rgb;
    vec3 f = SAMPLE2D(u_tex, v_uv + vec2( u_inv_size.x, 0.0)).rgb;
    vec3 h = SAMPLE2D(u_tex, v_uv + vec2(0.0, -u_inv_size.y)).rgb;

    // Noise detection attenuates sharpening on compressed video grain / block artifacts.
    float bL = fsr_luma(b);
    float dL = fsr_luma(d);
    float eL = fsr_luma(e);
    float fL = fsr_luma(f);
    float hL = fsr_luma(h);

    float nz = 0.25 * (bL + dL + fL + hL) - eL;
    float maxL = max(max(max(bL, dL), max(fL, hL)), eL);
    float minL = min(min(min(bL, dL), min(fL, hL)), eL);
    nz = clamp(abs(nz) / max(maxL - minL, 1e-5), 0.0, 1.0);
    nz = -0.5 * nz + 1.0;

    vec3 mn4 = min(min(b, d), min(f, h));
    vec3 mx4 = max(max(b, d), max(f, h));

    vec3 hitMin = min(mn4, e) / max(4.0 * mx4, vec3(1e-5));
    vec3 hitMax = (vec3(1.0) - max(mx4, e)) / min(4.0 * mn4 - vec3(4.0), vec3(-1e-5));
    vec3 lobeRGB = max(-hitMin, hitMax);
    float lobe = max(-0.1875, min(max(lobeRGB.r, max(lobeRGB.g, lobeRGB.b)), 0.0)) * u_sharpness;
    lobe *= nz;

    float rcpL = 1.0 / (4.0 * lobe + 1.0);
    vec3 rgb = (lobe * (b + d + f + h) + e) * rcpL;
    OUT_COLOR = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
"#;
