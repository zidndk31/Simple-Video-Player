use super::*;

type IconFn = fn(&Painter, Rect, Color32);

fn all_icon_cases() -> Vec<(&'static str, IconFn)> {
    vec![
        ("play", draw_play),
        ("pause", draw_pause),
        ("stop", draw_stop),
        ("skip_back", draw_skip_back),
        ("skip_forward", draw_skip_forward),
        ("vol_muted", |p, r, c| draw_volume(p, r, c, true, 0.8)),
        ("vol_zero", |p, r, c| draw_volume(p, r, c, false, 0.0)),
        ("vol_low", |p, r, c| draw_volume(p, r, c, false, 0.25)),
        ("vol_high", |p, r, c| draw_volume(p, r, c, false, 0.90)),
        ("fs_enter", |p, r, c| draw_fullscreen(p, r, c, false)),
        ("fs_exit", |p, r, c| draw_fullscreen(p, r, c, true)),
        ("info", draw_info),
        ("folder", draw_folder),
        ("win_min", draw_win_minimize),
        ("win_max_off", |p, r, c| draw_win_maximize(p, r, c, false)),
        ("win_max_on", |p, r, c| draw_win_maximize(p, r, c, true)),
        ("win_close", draw_win_close),
        ("chevron_left", draw_chevron_left),
        ("chevron_right", draw_chevron_right),
    ]
}

#[test]
fn test_all_vector_icons_emit_finite_shapes_and_survive_zero_rect() {
    let ctx = egui::Context::default();
    let cases = all_icon_cases();

    let out = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let painter = ui.painter();
            let color = Color32::from_rgb(46, 230, 184);
            let normal_rect = Rect::from_min_size(pos2(16.0, 16.0), vec2(28.0, 28.0));
            let zero_rect = Rect::from_min_size(pos2(4.0, 4.0), Vec2::ZERO);

            for (name, draw_fn) in &cases {
                let sub = painter.with_clip_rect(normal_rect);
                draw_fn(&sub, normal_rect, color);
                // Zero-sized rect must never panic or produce NaN coordinates.
                draw_fn(&sub, zero_rect, color);
                let _ = name;
            }
        });
    });

    assert!(
        out.shapes.len() > cases.len(),
        "expected vector shapes to be emitted for all icon variants"
    );
    for clipped in &out.shapes {
        let bounds = clipped.shape.visual_bounding_rect();
        assert!(
            bounds.min.x.is_finite()
                && bounds.min.y.is_finite()
                && bounds.max.x.is_finite()
                && bounds.max.y.is_finite(),
            "non-finite shape bounds emitted: {bounds:?}"
        );
    }

    // Verify volume icon emits more arc segments at high volume than low volume, and X at mute.
    let count_shapes = |draw_fn: IconFn| -> usize {
        let c = egui::Context::default();
        let mut before = 0;
        let out = c.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                before = ui.painter().add(Shape::Noop).0;
                let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(28.0, 28.0));
                draw_fn(ui.painter(), r, Color32::WHITE);
            });
        });
        out.shapes.len().saturating_sub(before + 1)
    };

    let muted_cnt = count_shapes(|p, r, c| draw_volume(p, r, c, true, 0.8));
    let low_cnt = count_shapes(|p, r, c| draw_volume(p, r, c, false, 0.25));
    let high_cnt = count_shapes(|p, r, c| draw_volume(p, r, c, false, 0.85));
    assert_eq!(muted_cnt, 3, "speaker body + 2 crossed mute lines");
    assert!(low_cnt > muted_cnt, "low volume should draw 1st wave arc");
    assert!(high_cnt > low_cnt, "high volume should draw 2nd wave arc");
}
