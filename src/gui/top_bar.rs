use super::icons;
use super::theme::Palette;
use super::widgets::{
    draw_action_button, draw_icon_button, draw_pill, draw_toggle_pill, draw_window_button,
    TOP_BADGE_HEIGHT,
};
use super::VideoPlayerApp;
#[cfg(windows)]
use crate::platform::window::win32_restore_rect_for_drag;
use eframe::egui::{self, pos2, vec2, Align, CornerRadius, Layout, Rect, Sense, Stroke};

impl VideoPlayerApp {
    pub(super) fn draw_top_bar(&mut self, ctx: &egui::Context) {
        // Hide the custom title bar in fullscreen mode for edge-to-edge video playback.
        if self.is_fullscreen {
            return;
        }

        let media_info = self.engine.as_ref().and_then(|e| e.media().cloned());
        let is_discovering = self.discovering_ffmpeg.is_some();
        let ffmpeg_ok = self.engine.is_some() || is_discovering;
        let controls_enabled = self.engine.is_some();
        let is_looping = self.engine.as_ref().is_some_and(|e| e.is_looping());
        let is_hw_accel = self.engine.as_ref().is_some_and(|e| e.is_hw_accel());
        let is_fsr_enabled = self.is_fsr_enabled();
        let fsr_status = self.fsr_status();
        let is_maximized = self.effective_is_maximized(ctx);

        let mut action_toggle_loop = false;
        let mut action_toggle_hw = false;
        let mut action_toggle_fsr = false;
        let mut action_toggle_info = false;
        let mut action_open = false;
        let mut action_minimize = false;
        let mut action_toggle_maximize = false;
        let mut action_close = false;
        let mut action_start_drag = false;

        egui::TopBottomPanel::top("top_bar")
            .exact_height(44.0)
            .frame(
                egui::Frame::NONE
                    .fill(Palette::SURFACE)
                    .stroke(Stroke::new(1.0_f32, Palette::BORDER)),
            )
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect();

                // Background drag / double-click-to-maximize region across the full title bar.
                // Interactive buttons placed afterwards capture clicks inside their own rects.
                let drag_resp = ui.interact(
                    bar_rect,
                    ui.id().with("titlebar_drag"),
                    Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    action_toggle_maximize = true;
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    action_start_drag = true;
                }

                // Right-aligned window controls + toolbar buttons (measured flush against the right edge).
                let win_btn_w = 40.0_f32;
                let win_controls_w = win_btn_w * 3.0;
                let close_rect = Rect::from_min_size(
                    pos2(bar_rect.right() - win_btn_w, bar_rect.top()),
                    vec2(win_btn_w, bar_rect.height()),
                );
                let max_rect = Rect::from_min_size(
                    pos2(close_rect.left() - win_btn_w, bar_rect.top()),
                    vec2(win_btn_w, bar_rect.height()),
                );
                let min_rect = Rect::from_min_size(
                    pos2(max_rect.left() - win_btn_w, bar_rect.top()),
                    vec2(win_btn_w, bar_rect.height()),
                );

                let close_resp = draw_window_button(ui, "win_close", close_rect, true, |p, r, c| {
                    icons::draw_win_close(p, r, c);
                });
                if close_resp.on_hover_text("Close").clicked() {
                    action_close = true;
                }

                let max_resp = draw_window_button(ui, "win_max", max_rect, false, |p, r, c| {
                    icons::draw_win_maximize(p, r, c, is_maximized);
                });
                if max_resp
                    .on_hover_text(if is_maximized { "Restore" } else { "Maximize" })
                    .clicked()
                {
                    action_toggle_maximize = true;
                }

                let min_resp = draw_window_button(ui, "win_min", min_rect, false, |p, r, c| {
                    icons::draw_win_minimize(p, r, c);
                });
                if min_resp.on_hover_text("Minimize").clicked() {
                    action_minimize = true;
                }

                // Subtle vertical divider separating app actions from window controls.
                let div_x = min_rect.left() - 6.0;
                ui.painter().line_segment(
                    [
                        pos2(div_x, bar_rect.center().y - 10.0),
                        pos2(div_x, bar_rect.center().y + 10.0),
                    ],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );

                // App action controls just to the left of the divider.
                let content_rect = Rect::from_min_max(
                    pos2(bar_rect.left() + 12.0, bar_rect.top()),
                    pos2(div_x - 8.0, bar_rect.bottom()),
                );
                let _ = win_controls_w;

                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(content_rect), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        // Mint play emblem (dark translucent mint fill + crisp mint play triangle)
                        let (logo_rect, _) = ui.allocate_exact_size(
                            vec2(TOP_BADGE_HEIGHT, TOP_BADGE_HEIGHT),
                            Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(logo_rect, CornerRadius::same(6), Palette::MINT_SUBTLE);
                        ui.painter().rect_stroke(
                            logo_rect,
                            CornerRadius::same(6),
                            Stroke::new(1.2_f32, Palette::MINT),
                            egui::StrokeKind::Inside,
                        );
                        icons::draw_play(
                            ui.painter(),
                            logo_rect.translate(vec2(0.8, 0.0)).shrink(3.5),
                            Palette::MINT,
                        );

                        ui.add_space(2.0);
                        let title = media_info
                            .as_ref()
                            .map(|m| m.file_name.as_str())
                            .unwrap_or("Simple Video Player");

                        // Lay out right-side controls & media codec badges first so the title
                        // automatically expands across the entire remaining space without a narrow cap.
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;

                            let open_resp = draw_action_button(ui, "Open", true, ffmpeg_ok);
                            if ffmpeg_ok && open_resp.on_hover_text("Open video file").clicked() {
                                action_open = true;
                            }

                            let info_resp =
                                draw_icon_button(ui, 28.0, self.show_info, |p, r, c| {
                                    icons::draw_info(p, r, c);
                                });
                            if info_resp.on_hover_text("Codec & Media Info").clicked() {
                                action_toggle_info = true;
                            }

                            let fsr_resp =
                                draw_toggle_pill(ui, "FSR", is_fsr_enabled, controls_enabled);
                            let fsr_tip = match fsr_status {
                                crate::playback::FsrStatus::Off => {
                                    "FSR 1.0 Upscaling: Off (Bilinear)"
                                }
                                crate::playback::FsrStatus::Ready => {
                                    "FSR 1.0 Upscaling: On (EASU + RCAS)"
                                }
                                crate::playback::FsrStatus::EasuAndRcas => {
                                    "FSR 1.0 Upscaling: On (EASU + RCAS active)"
                                }
                                crate::playback::FsrStatus::RcasOnly => {
                                    "FSR 1.0 Upscaling: On (RCAS sharpening; native/downscale)"
                                }
                                crate::playback::FsrStatus::Failed => {
                                    "FSR 1.0 Upscaling: Unavailable (using Bilinear)"
                                }
                            };
                            if controls_enabled && fsr_resp.on_hover_text(fsr_tip).clicked() {
                                action_toggle_fsr = true;
                            }

                            let hw_resp =
                                draw_toggle_pill(ui, "HW", is_hw_accel, controls_enabled);
                            let hw_resp = hw_resp.on_hover_ui(|ui| {
                                if is_hw_accel {
                                    let backend =
                                        self.engine.as_ref().and_then(|e| e.hw_backend());
                                    if let Some(b) = backend {
                                        ui.label(format!("Hardware Acceleration: On ({b})"));
                                    } else if self
                                        .engine
                                        .as_ref()
                                        .and_then(|e| e.hw_error())
                                        .is_some()
                                    {
                                        ui.label("Hardware Acceleration: Unavailable (using CPU)");
                                    } else {
                                        ui.label("Hardware Acceleration: On (probing on play)");
                                    }
                                } else {
                                    ui.label("Hardware Acceleration: Off (CPU)");
                                }
                            });
                            if controls_enabled && hw_resp.clicked() {
                                action_toggle_hw = true;
                            }

                            let loop_resp =
                                draw_toggle_pill(ui, "Loop", is_looping, controls_enabled);
                            if controls_enabled
                                && loop_resp
                                    .on_hover_text(if is_looping {
                                        "Loop Playback: On"
                                    } else {
                                        "Loop Playback: Off"
                                    })
                                    .clicked()
                            {
                                action_toggle_loop = true;
                            }

                            // Media resolution & codec pills docked neatly right next to the toggles
                            // (drawn in right-to-left order so left-to-right visual order stays: 4K | H264 | AAC).
                            if let Some(info) = &media_info {
                                if ui.available_width() > 240.0 {
                                    ui.add_space(4.0);
                                    if let Some(ac) = &info.audio_codec {
                                        draw_pill(ui, ac, Palette::TEXT_MUTED);
                                    }
                                    draw_pill(ui, &info.video_codec, Palette::TEXT_MUTED);
                                    draw_pill(ui, &info.resolution_badge(), Palette::MINT);
                                }
                            }

                            // Title anchored flush to the left (right beside the play emblem),
                            // spanning the entire remaining width up to the codec badges.
                            let rem = ui.available_rect_before_wrap();
                            let title_rect = Rect::from_min_max(
                                rem.min,
                                pos2((rem.right() - 8.0).max(rem.left() + 40.0), rem.max.y),
                            );
                            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(title_rect), |ui| {
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(title)
                                                .size(13.5)
                                                .strong()
                                                .color(Palette::TEXT_PRIMARY),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                    });
                });
            });

        // Apply deferred title bar actions outside UI borrow.
        if action_start_drag {
            #[cfg(windows)]
            if self.win_custom_maximized {
                // Restore floating size under cursor when dragging out of custom-maximized state.
                self.win_custom_maximized = false;
                self.win_custom_max_rect = None;
                self.win_custom_max_applied_at = None;
                if let Some(saved) = self.win_saved_floating_rect {
                    win32_restore_rect_for_drag(self.win_hwnd, saved);
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if action_minimize {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if action_toggle_maximize {
            self.toggle_maximize(ctx);
        }
        if action_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if action_open {
            self.open_file_dialog(ctx);
        }
        if action_toggle_info {
            self.show_info = !self.show_info;
        }
        if action_toggle_fsr {
            self.toggle_fsr(ctx);
        }
        let mut toast_msg: Option<String> = None;
        if let Some(engine) = self.engine.as_mut() {
            if action_toggle_loop {
                let next = !engine.is_looping();
                engine.set_looping(next);
                toast_msg = Some(if next {
                    "Loop: On".to_string()
                } else {
                    "Loop: Off".to_string()
                });
            }
            if action_toggle_hw {
                let next = !engine.is_hw_accel();
                let has_media = engine.media().is_some();
                engine.set_hw_accel(next, ctx.clone());
                toast_msg = if next {
                    if has_media {
                        None // Decoder thread emits actual backend or fallback toast.
                    } else {
                        Some("HW Accel: On (probing on play)".to_string())
                    }
                } else {
                    Some("HW Accel: Off (CPU)".to_string())
                };
            }
        }
        if let Some(msg) = toast_msg {
            self.show_toast(msg);
        }
    }
}
