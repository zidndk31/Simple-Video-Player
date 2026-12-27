use super::*;

#[test]
fn test_palette_colors_satisfy_premultiplied_alpha_invariant() {
    let all_named = [
        ("CANVAS_BG", Palette::CANVAS_BG, true),
        ("WINDOW_BG", Palette::WINDOW_BG, true),
        ("SURFACE", Palette::SURFACE, true),
        ("SURFACE_ALT", Palette::SURFACE_ALT, true),
        ("SURFACE_HOVER", Palette::SURFACE_HOVER, true),
        ("BORDER", Palette::BORDER, true),
        ("MINT", Palette::MINT, true),
        ("MINT_BRIGHT", Palette::MINT_BRIGHT, true),
        ("MINT_DIM", Palette::MINT_DIM, true),
        ("MINT_SUBTLE", Palette::MINT_SUBTLE, false),
        ("MINT_GLOW", Palette::MINT_GLOW, false),
        ("TEXT_PRIMARY", Palette::TEXT_PRIMARY, true),
        ("TEXT_MUTED", Palette::TEXT_MUTED, true),
        ("INK_ON_MINT", Palette::INK_ON_MINT, true),
        ("ERROR", Palette::ERROR, true),
        ("ERROR_BG", Palette::ERROR_BG, true),
        ("CLOSE_HOVER", Palette::CLOSE_HOVER, true),
    ];

    for (name, color, expect_opaque) in all_named {
        let [r, g, b, a] = color.to_array();
        assert!(
            r <= a && g <= a && b <= a,
            "Palette::{name} ({r}, {g}, {b}, {a}) violates egui premultiplied-alpha invariant (R,G,B <= A)"
        );
        if expect_opaque {
            assert_eq!(a, 255, "Palette::{name} should be fully opaque");
        } else {
            assert!(
                a > 0 && a < 255,
                "Palette::{name} should be translucent (0 < alpha < 255)"
            );
        }
    }

    // Core brand colors (#0A0D10 canvas, #10151A window, #2EE6B8 mint)
    assert_eq!(Palette::CANVAS_BG, Color32::from_rgb(0x0A, 0x0D, 0x10));
    assert_eq!(Palette::WINDOW_BG, Color32::from_rgb(0x10, 0x15, 0x1A));
    assert_eq!(Palette::MINT, Color32::from_rgb(0x2E, 0xE6, 0xB8));
}

#[test]
fn test_apply_dark_mint_theme_sets_expected_visuals_and_spacing() {
    let ctx = egui::Context::default();
    apply_dark_mint_theme(&ctx);
    let style = ctx.style();

    assert!(style.visuals.dark_mode);
    assert_eq!(style.visuals.override_text_color, Some(Palette::TEXT_PRIMARY));
    assert_eq!(style.visuals.panel_fill, Palette::WINDOW_BG);
    assert_eq!(style.visuals.window_fill, Palette::SURFACE);
    assert_eq!(style.visuals.extreme_bg_color, Palette::CANVAS_BG);
    assert_eq!(style.visuals.hyperlink_color, Palette::MINT);
    assert_eq!(style.visuals.error_fg_color, Palette::ERROR);
    assert_eq!(style.visuals.selection.bg_fill, Palette::MINT_SUBTLE);
    assert_eq!(style.visuals.widgets.inactive.bg_fill, Palette::SURFACE_ALT);
    assert_eq!(style.visuals.widgets.hovered.bg_fill, Palette::SURFACE_HOVER);
    assert_eq!(style.visuals.widgets.active.bg_fill, Palette::MINT_DIM);
    assert_eq!(style.spacing.item_spacing, egui::vec2(8.0, 8.0));

    // Korean fallback font must be loaded lazily only when non-ASCII text is encountered.
    let key = egui::Id::new("svp_korean_font_attempted");
    assert_eq!(ctx.data(|d| d.get_temp::<bool>(key)), None);

    ensure_korean_fallback_font(&ctx, "sample_video_4k.mp4");
    assert_eq!(
        ctx.data(|d| d.get_temp::<bool>(key)),
        None,
        "ASCII-only filenames must not trigger disk reads for system Korean fonts"
    );

    ensure_korean_fallback_font(&ctx, "한글_테스트.mp4");
    assert_eq!(ctx.data(|d| d.get_temp::<bool>(key)), Some(true));
}
