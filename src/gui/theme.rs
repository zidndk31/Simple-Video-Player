use egui::{Color32, CornerRadius, Stroke, Style, Visuals};

/// Dark mode palette with crisp mint accents.
pub struct Palette;

impl Palette {
    /// Deep obsidian backdrop behind the video viewport.
    pub const CANVAS_BG: Color32 = Color32::from_rgb(10, 13, 16);
    /// Primary dark window background.
    pub const WINDOW_BG: Color32 = Color32::from_rgb(16, 21, 26);
    /// Elevated surface for top bar, control dock, and info cards.
    pub const SURFACE: Color32 = Color32::from_rgb(22, 29, 36);
    /// Interactive widget background at rest.
    pub const SURFACE_ALT: Color32 = Color32::from_rgb(30, 39, 48);
    /// Interactive widget background on hover.
    pub const SURFACE_HOVER: Color32 = Color32::from_rgb(38, 50, 61);
    /// Subtle structural border.
    pub const BORDER: Color32 = Color32::from_rgb(40, 52, 64);

    /// Primary mint accent.
    pub const MINT: Color32 = Color32::from_rgb(46, 230, 184);
    /// Brighter mint for hover states and highlights.
    pub const MINT_BRIGHT: Color32 = Color32::from_rgb(98, 245, 208);
    /// Deeper mint for pressed states.
    pub const MINT_DIM: Color32 = Color32::from_rgb(27, 179, 142);
    /// Soft translucent mint tint for active pills, badges, and drop overlays.
    pub const MINT_SUBTLE: Color32 = Color32::from_rgba_premultiplied(6, 31, 25, 34);
    /// Outer glow ring for active scrubber thumb and primary button.
    pub const MINT_GLOW: Color32 = Color32::from_rgba_premultiplied(12, 61, 49, 68);

    /// High-contrast primary text.
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(235, 244, 242);
    /// Secondary descriptive text.
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(138, 156, 168);
    /// Dark ink used on top of bright mint buttons.
    pub const INK_ON_MINT: Color32 = Color32::from_rgb(10, 22, 20);

    /// Soft coral red for errors and warnings.
    pub const ERROR: Color32 = Color32::from_rgb(242, 102, 118);
    pub const ERROR_BG: Color32 = Color32::from_rgb(44, 22, 28);
    /// Hover background for the frameless title bar close button.
    pub const CLOSE_HOVER: Color32 = Color32::from_rgb(209, 52, 72);
}

/// Apply the custom dark-mint theme to the egui context.
pub fn apply_dark_mint_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();

    visuals.dark_mode = true;
    visuals.override_text_color = Some(Palette::TEXT_PRIMARY);
    visuals.panel_fill = Palette::WINDOW_BG;
    visuals.window_fill = Palette::SURFACE;
    visuals.extreme_bg_color = Palette::CANVAS_BG;
    visuals.faint_bg_color = Palette::SURFACE;
    visuals.code_bg_color = Palette::SURFACE_ALT;

    visuals.window_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.window_corner_radius = CornerRadius::same(12);

    visuals.selection.bg_fill = Palette::MINT_SUBTLE;
    visuals.selection.stroke = Stroke::new(1.0_f32, Palette::MINT);
    visuals.hyperlink_color = Palette::MINT;
    visuals.error_fg_color = Palette::ERROR;

    // Non-interactive containers
    visuals.widgets.noninteractive.bg_fill = Palette::SURFACE;
    visuals.widgets.noninteractive.weak_bg_fill = Palette::SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Palette::TEXT_MUTED);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    // Inactive buttons / controls
    visuals.widgets.inactive.bg_fill = Palette::SURFACE_ALT;
    visuals.widgets.inactive.weak_bg_fill = Palette::SURFACE_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Palette::BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.2_f32, Palette::TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    // Hovered controls
    visuals.widgets.hovered.bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.hovered.weak_bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Palette::MINT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.4_f32, Palette::MINT_BRIGHT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    // Active / pressed controls
    visuals.widgets.active.bg_fill = Palette::MINT_DIM;
    visuals.widgets.active.weak_bg_fill = Palette::MINT_DIM;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, Palette::MINT_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, Palette::INK_ON_MINT);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    // Open popups / menus
    visuals.widgets.open.bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.open.weak_bg_fill = Palette::SURFACE_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, Palette::MINT);
    visuals.widgets.open.fg_stroke = Stroke::new(1.2_f32, Palette::MINT);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    let mut style = Style {
        visuals,
        ..Style::default()
    };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(12);
    style.animation_time = 0.12;

    ctx.set_style(style);
}

fn korean_font_candidates() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            r"C:\Windows\Fonts\malgun.ttf",
            r"C:\Windows\Fonts\gulim.ttc",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        // Prefer compact single-face TTF (~10 MB) over the huge ~180 MB AppleSDGothicNeo.ttc collection.
        &[
            "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
            "/Library/Fonts/NanumGothic.ttf",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        ]
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        &[
            "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
            "/usr/share/fonts/truetype/noto/NotoSansKR-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        ]
    }
}

/// Lazily install a system Korean fallback font the first time non-ASCII text (such as Korean
/// filenames) needs to be rendered, avoiding 15-180 MB cold-start I/O & RAM overhead otherwise.
pub fn ensure_korean_fallback_font(ctx: &egui::Context, text: &str) {
    if !text.bytes().any(|b| b >= 0x80) {
        return;
    }
    let key = egui::Id::new("svp_korean_font_attempted");
    let already_attempted = ctx.data_mut(|d| {
        let prev = d.get_temp::<bool>(key).unwrap_or(false);
        if !prev {
            d.insert_temp(key, true);
        }
        prev
    });
    if already_attempted {
        return;
    }

    let Some(bytes) = korean_font_candidates()
        .iter()
        .find_map(|path| std::fs::read(path).ok())
    else {
        return;
    };

    let mut fonts = egui::FontDefinitions::default();
    let name = "system_korean".to_string();
    fonts
        .font_data
        .insert(name.clone(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push(name.clone());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push(name);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
#[path = "../../tests/gui/theme_tests.rs"]
mod tests;
