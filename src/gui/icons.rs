use egui::{pos2, vec2, Color32, CornerRadius, Painter, Rect, Shape, Stroke, Vec2};

/// Paint crisp vector play triangle centered inside `rect`.
pub fn draw_play(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.34;
    let pts = vec![
        pos2(c.x - r * 0.65, c.y - r),
        pos2(c.x + r * 0.98, c.y),
        pos2(c.x - r * 0.65, c.y + r),
    ];
    painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Paint crisp vector pause bars centered inside `rect`.
pub fn draw_pause(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.34;
    let bar_w = r * 0.56;
    let gap = r * 0.34;
    let h = r * 1.9;
    let left = Rect::from_center_size(pos2(c.x - gap - bar_w * 0.5, c.y), vec2(bar_w, h));
    let right = Rect::from_center_size(pos2(c.x + gap + bar_w * 0.5, c.y), vec2(bar_w, h));
    let radius = CornerRadius::same(2);
    painter.rect_filled(left, radius, color);
    painter.rect_filled(right, radius, color);
}

/// Paint a stop square icon.
pub fn draw_stop(painter: &Painter, rect: Rect, color: Color32) {
    let size = rect.width().min(rect.height()) * 0.44;
    let square = Rect::from_center_size(rect.center(), Vec2::splat(size));
    painter.rect_filled(square, CornerRadius::same(2), color);
}

/// Paint a rewind / skip-back double arrow.
pub fn draw_skip_back(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.28;
    for dx in [-r * 0.55, r * 0.65] {
        let pts = vec![
            pos2(c.x + dx + r * 0.55, c.y - r * 0.78),
            pos2(c.x + dx - r * 0.65, c.y),
            pos2(c.x + dx + r * 0.55, c.y + r * 0.78),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

/// Paint a fast-forward double arrow.
pub fn draw_skip_forward(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.28;
    for dx in [-r * 0.65, r * 0.55] {
        let pts = vec![
            pos2(c.x + dx - r * 0.55, c.y - r * 0.78),
            pos2(c.x + dx + r * 0.65, c.y),
            pos2(c.x + dx - r * 0.55, c.y + r * 0.78),
        ];
        painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

/// Paint a speaker icon with waves proportional to volume (or X when muted).
pub fn draw_volume(painter: &Painter, rect: Rect, color: Color32, muted: bool, level: f32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.34;
    let body = vec![
        pos2(c.x - s * 1.0, c.y - s * 0.42),
        pos2(c.x - s * 0.45, c.y - s * 0.42),
        pos2(c.x + s * 0.12, c.y - s * 0.92),
        pos2(c.x + s * 0.12, c.y + s * 0.92),
        pos2(c.x - s * 0.45, c.y + s * 0.42),
        pos2(c.x - s * 1.0, c.y + s * 0.42),
    ];
    painter.add(Shape::convex_polygon(body, color, Stroke::NONE));

    let stroke = Stroke::new(1.7_f32, color);
    if muted || level <= 0.01 {
        let x0 = c.x + s * 0.42;
        let x1 = c.x + s * 1.05;
        let y0 = c.y - s * 0.35;
        let y1 = c.y + s * 0.35;
        painter.line_segment([pos2(x0, y0), pos2(x1, y1)], stroke);
        painter.line_segment([pos2(x1, y0), pos2(x0, y1)], stroke);
    } else {
        draw_arc(painter, pos2(c.x + s * 0.15, c.y), s * 0.52, -0.85, 0.85, stroke);
        if level > 0.45 {
            draw_arc(painter, pos2(c.x + s * 0.15, c.y), s * 0.92, -0.9, 0.9, stroke);
        }
    }
}

/// Paint a fullscreen expand/collapse corner icon.
pub fn draw_fullscreen(painter: &Painter, rect: Rect, color: Color32, is_fullscreen: bool) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.32;
    let len = r * 0.58;
    let stroke = Stroke::new(1.8_f32, color);

    if is_fullscreen {
        let inset = r * 0.28;
        // Top-left inward corner
        painter.line_segment([pos2(c.x - inset - len, c.y - inset), pos2(c.x - inset, c.y - inset)], stroke);
        painter.line_segment([pos2(c.x - inset, c.y - inset - len), pos2(c.x - inset, c.y - inset)], stroke);
        // Top-right inward corner
        painter.line_segment([pos2(c.x + inset + len, c.y - inset), pos2(c.x + inset, c.y - inset)], stroke);
        painter.line_segment([pos2(c.x + inset, c.y - inset - len), pos2(c.x + inset, c.y - inset)], stroke);
        // Bottom-left inward corner
        painter.line_segment([pos2(c.x - inset - len, c.y + inset), pos2(c.x - inset, c.y + inset)], stroke);
        painter.line_segment([pos2(c.x - inset, c.y + inset + len), pos2(c.x - inset, c.y + inset)], stroke);
        // Bottom-right inward corner
        painter.line_segment([pos2(c.x + inset + len, c.y + inset), pos2(c.x + inset, c.y + inset)], stroke);
        painter.line_segment([pos2(c.x + inset, c.y + inset + len), pos2(c.x + inset, c.y + inset)], stroke);
    } else {
        // Top-left
        painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x - r + len, c.y - r)], stroke);
        painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x - r, c.y - r + len)], stroke);
        // Top-right
        painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x + r - len, c.y - r)], stroke);
        painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x + r, c.y - r + len)], stroke);
        // Bottom-left
        painter.line_segment([pos2(c.x - r, c.y + r), pos2(c.x - r + len, c.y + r)], stroke);
        painter.line_segment([pos2(c.x - r, c.y + r), pos2(c.x - r, c.y + r - len)], stroke);
        // Bottom-right
        painter.line_segment([pos2(c.x + r, c.y + r), pos2(c.x + r - len, c.y + r)], stroke);
        painter.line_segment([pos2(c.x + r, c.y + r), pos2(c.x + r, c.y + r - len)], stroke);
    }
}

/// Paint a circled `i` info icon.
pub fn draw_info(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.36;
    painter.circle_stroke(c, r, Stroke::new(1.6_f32, color));
    painter.circle_filled(pos2(c.x, c.y - r * 0.42), r * 0.13, color);
    painter.line_segment(
        [pos2(c.x, c.y - r * 0.08), pos2(c.x, c.y + r * 0.5)],
        Stroke::new(1.8_f32, color),
    );
}

/// Paint a simple folder-open icon.
pub fn draw_folder(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let w = rect.width().min(rect.height()) * 0.72;
    let h = w * 0.72;
    let body = Rect::from_center_size(pos2(c.x, c.y + h * 0.08), vec2(w, h * 0.76));
    let tab = Rect::from_min_size(pos2(body.left(), body.top() - h * 0.22), vec2(w * 0.44, h * 0.26));
    let stroke = Stroke::new(1.6_f32, color);
    painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
    painter.rect_filled(tab, CornerRadius::same(2), color);
}

/// Paint a crisp Windows-style minimize dash icon.
pub fn draw_win_minimize(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let half = 5.5_f32;
    painter.line_segment(
        [pos2(c.x - half, c.y + 0.5), pos2(c.x + half, c.y + 0.5)],
        Stroke::new(1.4_f32, color),
    );
}

/// Paint a crisp Windows-style maximize square (or double-square when already maximized).
pub fn draw_win_maximize(painter: &Painter, rect: Rect, color: Color32, is_maximized: bool) {
    let c = rect.center();
    let stroke = Stroke::new(1.3_f32, color);
    if is_maximized {
        let front = Rect::from_center_size(pos2(c.x - 1.2, c.y + 1.2), Vec2::splat(8.2));
        let back_right = front.right() + 2.4;
        let back_top = front.top() - 2.4;
        painter.rect_stroke(front, CornerRadius::ZERO, stroke, egui::StrokeKind::Middle);
        painter.line_segment(
            [pos2(front.left() + 2.4, back_top), pos2(back_right, back_top)],
            stroke,
        );
        painter.line_segment(
            [pos2(back_right, back_top), pos2(back_right, front.bottom() - 2.4)],
            stroke,
        );
    } else {
        let sq = Rect::from_center_size(c, Vec2::splat(10.0));
        painter.rect_stroke(sq, CornerRadius::ZERO, stroke, egui::StrokeKind::Middle);
    }
}

/// Paint a crisp Windows-style close `×` icon.
pub fn draw_win_close(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = 4.8_f32;
    let stroke = Stroke::new(1.4_f32, color);
    painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], stroke);
    painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], stroke);
}

/// Paint a crisp `<` chevron icon.
pub fn draw_chevron_left(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let dx = 2.4_f32;
    let dy = 4.2_f32;
    let stroke = Stroke::new(1.7_f32, color);
    painter.line_segment([pos2(c.x + dx, c.y - dy), pos2(c.x - dx, c.y)], stroke);
    painter.line_segment([pos2(c.x - dx, c.y), pos2(c.x + dx, c.y + dy)], stroke);
}

/// Paint a crisp `>` chevron icon.
pub fn draw_chevron_right(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let dx = 2.4_f32;
    let dy = 4.2_f32;
    let stroke = Stroke::new(1.7_f32, color);
    painter.line_segment([pos2(c.x - dx, c.y - dy), pos2(c.x + dx, c.y)], stroke);
    painter.line_segment([pos2(c.x + dx, c.y), pos2(c.x - dx, c.y + dy)], stroke);
}

fn draw_arc(
    painter: &Painter,
    center: egui::Pos2,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    stroke: Stroke,
) {
    let steps = 12;
    let mut prev = pos2(
        center.x + radius * start_angle.cos(),
        center.y + radius * start_angle.sin(),
    );
    for i in 1..=steps {
        let t = i as f32 / steps as f32;
        let a = start_angle + (end_angle - start_angle) * t;
        let next = pos2(center.x + radius * a.cos(), center.y + radius * a.sin());
        painter.line_segment([prev, next], stroke);
        prev = next;
    }
}

#[cfg(test)]
#[path = "../../tests/gui/icons_tests.rs"]
mod tests;
