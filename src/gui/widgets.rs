//! Reusable dark-mint UI controls shared by top bar, bottom bar, and info panel.

use super::icons;
use super::theme::Palette;
use super::{SPEED_MAX, SPEED_MIN};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, Sense, Stroke,
    Vec2,
};

/// Height shared by the top-bar logo emblem and the media info pills.
pub(super) const TOP_BADGE_HEIGHT: f32 = 24.0;

pub(super) fn draw_mint_slider(
    painter: &egui::Painter,
    rect: Rect,
    frac: f32,
    active: bool,
    enabled: bool,
) {
    let f = frac.clamp(0.0, 1.0);
    let cy = rect.center().y;
    let bar_h = if active { 6.0 } else { 4.0 };
    let track = Rect::from_min_max(
        pos2(rect.left(), cy - bar_h * 0.5),
        pos2(rect.right(), cy + bar_h * 0.5),
    );
    let rounding = CornerRadius::same((bar_h * 0.5) as u8);
    painter.rect_filled(track, rounding, Palette::SURFACE_ALT);

    if enabled && f > 0.0 {
        let fill_x = rect.left() + rect.width() * f;
        let filled = Rect::from_min_max(track.min, pos2(fill_x, track.max.y));
        painter.rect_filled(
            filled,
            rounding,
            if active {
                Palette::MINT_BRIGHT
            } else {
                Palette::MINT
            },
        );
    }

    if enabled && (active || f > 0.0) {
        let thumb_x = rect.left() + rect.width() * f;
        let thumb_r = if active { 7.5 } else { 5.5 };
        if active {
            painter.circle_filled(pos2(thumb_x, cy), thumb_r + 4.5, Palette::MINT_GLOW);
        }
        painter.circle_filled(pos2(thumb_x, cy), thumb_r, Palette::MINT_BRIGHT);
    }
}

pub(super) fn draw_icon_button(
    ui: &mut egui::Ui,
    size: f32,
    active: bool,
    draw_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let bg = if active {
        Palette::MINT_SUBTLE
    } else if resp.hovered() {
        Palette::SURFACE_HOVER
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    }
    if active {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0_f32, Palette::MINT),
            egui::StrokeKind::Inside,
        );
    }
    let color = if active {
        Palette::MINT
    } else if resp.hovered() {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_PRIMARY
    };
    draw_fn(ui.painter(), rect.shrink(4.0), color);
    resp
}

pub(super) fn draw_action_button(
    ui: &mut egui::Ui,
    label: &str,
    accent: bool,
    enabled: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(80.0, 28.0), Sense::click());
    let bg = if !enabled {
        Palette::SURFACE_ALT
    } else if accent && resp.hovered() {
        Palette::MINT_BRIGHT
    } else if accent {
        Palette::MINT
    } else {
        Palette::SURFACE_ALT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);

    let icon_color = if enabled && accent {
        Palette::INK_ON_MINT
    } else {
        Palette::TEXT_MUTED
    };
    let folder_r = Rect::from_min_size(pos2(rect.left() + 8.0, rect.top() + 5.0), Vec2::splat(18.0));
    icons::draw_folder(ui.painter(), folder_r, icon_color);
    ui.painter().text(
        pos2(rect.left() + 31.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        icon_color,
    );
    resp
}

pub(super) fn draw_window_button(
    ui: &mut egui::Ui,
    rect: Rect,
    is_close: bool,
    draw_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let id = ui.id().with(if is_close {
        "win_close"
    } else {
        // Distinguish minimize vs maximize by x position
        let x_key = rect.left() as i32;
        if x_key % 2 == 0 { "win_btn_a" } else { "win_btn_b" }
    });
    let resp = ui.interact(rect, id.with(rect.left() as i32), Sense::click());
    if resp.hovered() {
        let bg = if is_close {
            Palette::CLOSE_HOVER
        } else {
            Palette::SURFACE_HOVER
        };
        ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
    }
    let fg = if resp.hovered() && is_close {
        Color32::WHITE
    } else if resp.hovered() {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_MUTED
    };
    draw_fn(ui.painter(), rect, fg);
    resp
}

pub(super) fn draw_toggle_pill(
    ui: &mut egui::Ui,
    label: &str,
    on: bool,
    enabled: bool,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), Palette::TEXT_PRIMARY);
    let switch_w = 24.0_f32;
    let switch_h = 14.0_f32;
    let pad_x = 8.0_f32;
    let gap = 6.0_f32;
    let total_w = pad_x * 2.0 + galley.size().x + gap + switch_w;
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 26.0), Sense::click());

    let bg = if !enabled {
        Palette::SURFACE_ALT
    } else if on {
        Palette::MINT_SUBTLE
    } else if resp.hovered() {
        Palette::SURFACE_HOVER
    } else {
        Palette::SURFACE_ALT
    };
    let border = if on && enabled {
        Palette::MINT
    } else if resp.hovered() && enabled {
        Palette::MINT_DIM
    } else {
        Palette::BORDER
    };
    ui.painter().rect_filled(rect, CornerRadius::same(13), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(13),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );

    let text_color = if !enabled {
        Palette::TEXT_MUTED
    } else if on {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_MUTED
    };
    let text_pos = pos2(rect.left() + pad_x, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, text_color);

    // Mini pill switch track + animated-feel knob position
    let track = Rect::from_min_size(
        pos2(rect.right() - pad_x - switch_w, rect.center().y - switch_h * 0.5),
        vec2(switch_w, switch_h),
    );
    let track_bg = if on && enabled {
        Palette::MINT
    } else {
        Palette::CANVAS_BG
    };
    ui.painter()
        .rect_filled(track, CornerRadius::same(7), track_bg);
    if !on || !enabled {
        ui.painter().rect_stroke(
            track,
            CornerRadius::same(7),
            Stroke::new(1.0_f32, Palette::BORDER),
            egui::StrokeKind::Inside,
        );
    }

    let knob_r = 4.8_f32;
    let knob_x = if on {
        track.right() - knob_r - 2.2
    } else {
        track.left() + knob_r + 2.2
    };
    let knob_color = if on && enabled {
        Palette::INK_ON_MINT
    } else {
        Palette::TEXT_MUTED
    };
    ui.painter()
        .circle_filled(pos2(knob_x, track.center().y), knob_r, knob_color);

    resp
}

pub(super) fn draw_speed_stepper(ui: &mut egui::Ui, speed: f64) -> (bool, bool, bool) {
    let total_w = 96.0_f32;
    let height = 26.0_f32;
    let btn_w = 24.0_f32;
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());

    let is_modified = (speed - 1.0).abs() > 0.01;
    let can_dec = speed > SPEED_MIN + 0.001;
    let can_inc = speed < SPEED_MAX - 0.001;

    let left_rect = Rect::from_min_size(rect.min, vec2(btn_w, height));
    let right_rect = Rect::from_min_size(pos2(rect.right() - btn_w, rect.top()), vec2(btn_w, height));
    let center_rect = Rect::from_min_max(
        pos2(left_rect.right(), rect.top()),
        pos2(right_rect.left(), rect.bottom()),
    );

    // Capsule background & border
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(8),
        if is_modified {
            Palette::MINT_SUBTLE
        } else {
            Palette::SURFACE_ALT
        },
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(
            1.0_f32,
            if is_modified {
                Palette::MINT
            } else {
                Palette::BORDER
            },
        ),
        egui::StrokeKind::Inside,
    );

    // Left decrement button (<)
    let left_resp = ui.interact(left_rect, ui.id().with("speed_dec"), Sense::click());
    if left_resp.hovered() && can_dec {
        ui.painter().rect_filled(
            left_rect,
            CornerRadius {
                nw: 8,
                sw: 8,
                ne: 0,
                se: 0,
            },
            Palette::SURFACE_HOVER,
        );
    }
    let left_color = if !can_dec {
        Palette::BORDER
    } else if left_resp.hovered() {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_MUTED
    };
    icons::draw_chevron_left(ui.painter(), left_rect, left_color);
    let dec = left_resp.on_hover_text("Slower (-0.1x)").clicked() && can_dec;

    // Right increment button (>)
    let right_resp = ui.interact(right_rect, ui.id().with("speed_inc"), Sense::click());
    if right_resp.hovered() && can_inc {
        ui.painter().rect_filled(
            right_rect,
            CornerRadius {
                nw: 0,
                sw: 0,
                ne: 8,
                se: 8,
            },
            Palette::SURFACE_HOVER,
        );
    }
    let right_color = if !can_inc {
        Palette::BORDER
    } else if right_resp.hovered() {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_MUTED
    };
    icons::draw_chevron_right(ui.painter(), right_rect, right_color);
    let inc = right_resp.on_hover_text("Faster (+0.1x)").clicked() && can_inc;

    // Center current speed readout (click to reset to 1.0x)
    let center_resp = ui.interact(center_rect, ui.id().with("speed_val"), Sense::click());
    let text_color = if is_modified || center_resp.hovered() {
        Palette::MINT_BRIGHT
    } else {
        Palette::TEXT_PRIMARY
    };
    ui.painter().text(
        center_rect.center(),
        Align2::CENTER_CENTER,
        format!("{speed:.1}x"),
        FontId::monospace(11.5),
        text_color,
    );
    let reset = center_resp
        .on_hover_text("Click to reset speed to 1.0x")
        .clicked();

    // Subtle internal separators
    for x in [left_rect.right(), right_rect.left()] {
        ui.painter().line_segment(
            [pos2(x, rect.top() + 5.0), pos2(x, rect.bottom() - 5.0)],
            Stroke::new(1.0_f32, Palette::BORDER),
        );
    }

    (dec, reset, inc)
}

pub(super) fn draw_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    let is_mint = color == Palette::MINT;
    let (bg, border) = if is_mint {
        (Palette::MINT_SUBTLE, Palette::MINT)
    } else {
        (Palette::SURFACE_ALT, Palette::BORDER)
    };

    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(10.5), color);
    let size = vec2(galley.size().x + 14.0, TOP_BADGE_HEIGHT);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.center() - galley.size() * 0.5, galley, color);
}

pub(super) fn info_section(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(Palette::SURFACE_ALT)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(10))
        .stroke(Stroke::new(1.0_f32, Palette::BORDER))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(title)
                    .size(11.0)
                    .strong()
                    .color(Palette::MINT),
            );
            ui.add_space(6.0);
            add_contents(ui);
        });
}

pub(super) fn info_row(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(key)
                .size(11.5)
                .color(Palette::TEXT_MUTED),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(value)
                        .size(11.5)
                        .color(Palette::TEXT_PRIMARY),
                )
                .truncate(),
            );
        });
    });
}

pub(super) fn shortcut_row(ui: &mut egui::Ui, key: &str, desc: &str) {
    ui.horizontal(|ui| {
        egui::Frame::NONE
            .fill(Palette::CANVAS_BG)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::symmetric(5, 1))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(key)
                        .font(FontId::monospace(10.5))
                        .color(Palette::MINT),
                );
            });
        ui.label(
            egui::RichText::new(desc)
                .size(11.5)
                .color(Palette::TEXT_MUTED),
        );
    });
}
