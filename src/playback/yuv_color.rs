use crate::ffmpeg::MediaInfo;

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
