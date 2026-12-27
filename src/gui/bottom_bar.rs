use super::icons;
use super::theme::Palette;
use super::widgets::{draw_icon_button, draw_mint_slider, draw_speed_stepper};
use super::{VideoPlayerApp, SPEED_MAX, SPEED_MIN, SPEED_STEP};
use crate::platform::format::format_time;
use eframe::egui::{self, pos2, vec2, Align, CornerRadius, FontId, Layout, Rect, Sense, Stroke};
use std::time::Instant;

impl VideoPlayerApp {
    pub(super) fn draw_bottom_controls(&mut self, ctx: &egui::Context) {
        if self.is_fullscreen || (self.engine.is_none() && self.discovering_ffmpeg.is_none()) {
            return;
        }
        let (has_media, is_playing, is_muted, volume, speed, duration, current_pos) =
            if let Some(engine) = self.engine.as_ref() {
                let pos = if self.dragging_seek {
                    self.seek_preview_secs
                } else {
                    engine.position()
                };
                (
                    engine.media().is_some(),
                    engine.is_playing(),
                    engine.is_muted(),
                    engine.volume(),
                    engine.speed(),
                    engine.duration(),
                    pos,
                )
            } else {
                (false, false, false, 0.85_f32, 1.0_f64, 0.0_f64, 0.0_f64)
            };

        let mut action_toggle_play = false;
        let mut action_stop = false;
        let mut action_seek_delta: Option<f64> = None;
        let mut action_seek_abs: Option<f64> = None;
        let mut action_toggle_mute = false;
        let mut action_set_volume: Option<f32> = None;
        let mut action_set_speed: Option<f64> = None;
        let mut action_toggle_fullscreen = false;

        // Match `format_time`'s rounding (`round() as u64`) so seek/media changes never stick on stale text.
        let pos_sec = current_pos.max(0.0).round() as u64;
        if pos_sec != self.cached_pos_secs {
            self.cached_pos_secs = pos_sec;
            self.cached_pos_text = format_time(current_pos);
        }
        let dur_sec = duration.max(0.0).round() as u64;
        if dur_sec != self.cached_dur_secs {
            self.cached_dur_secs = dur_sec;
            self.cached_dur_text = format_time(duration);
        }

        egui::TopBottomPanel::bottom("control_bar")
            .exact_height(92.0)
            .frame(
                egui::Frame::NONE
                    .fill(Palette::SURFACE)
                    .inner_margin(egui::Margin::symmetric(20, 10))
                    .stroke(Stroke::new(1.0_f32, Palette::BORDER)),
            )
            .show(ctx, |ui| {
                // Timeline scrubber row
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(self.cached_pos_text.as_str())
                            .font(FontId::monospace(12.0))
                            .color(if has_media {
                                Palette::MINT
                            } else {
                                Palette::TEXT_MUTED
                            }),
                    );

                    let avail = (ui.available_width() - 56.0).max(80.0);
                    let (track_rect, resp) =
                        ui.allocate_exact_size(vec2(avail, 22.0), Sense::click_and_drag());

                    let frac = if duration > 0.0 {
                        (current_pos / duration).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };

                    if has_media && duration > 0.0 {
                        if resp.dragged() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                let t = ((pos.x - track_rect.left()) / track_rect.width())
                                    .clamp(0.0, 1.0) as f64;
                                self.dragging_seek = true;
                                self.seek_preview_secs = t * duration;
                            }
                        } else if self.dragging_seek && resp.drag_stopped() {
                            self.dragging_seek = false;
                            action_seek_abs = Some(self.seek_preview_secs);
                        } else if resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                let t = ((pos.x - track_rect.left()) / track_rect.width())
                                    .clamp(0.0, 1.0) as f64;
                                action_seek_abs = Some(t * duration);
                            }
                        }
                    }

                    let hovered = has_media && resp.hovered();
                    draw_mint_slider(
                        ui.painter(),
                        track_rect,
                        frac,
                        hovered || self.dragging_seek,
                        has_media,
                    );

                    // Hover timestamp tooltip
                    if hovered && duration > 0.0 {
                        if let Some(ptr) = ui.ctx().pointer_hover_pos() {
                            let t = ((ptr.x - track_rect.left()) / track_rect.width())
                                .clamp(0.0, 1.0) as f64;
                            let tip_text = format_time(t * duration);
                            let tip_pos = pos2(ptr.x, track_rect.top() - 18.0);
                            let galley = ui.painter().layout_no_wrap(
                                tip_text,
                                FontId::monospace(11.0),
                                Palette::INK_ON_MINT,
                            );
                            let bg = Rect::from_center_size(
                                tip_pos,
                                galley.size() + vec2(10.0, 4.0),
                            );
                            ui.painter().rect_filled(bg, CornerRadius::same(5), Palette::MINT);
                            ui.painter().galley(
                                bg.center() - galley.size() * 0.5,
                                galley,
                                Palette::INK_ON_MINT,
                            );
                        }
                    }

                    ui.label(
                        egui::RichText::new(self.cached_dur_text.as_str())
                            .font(FontId::monospace(12.0))
                            .color(Palette::TEXT_MUTED),
                    );
                });

                ui.add_space(6.0);

                // Transport and utility controls row
                let row_rect = ui.available_rect_before_wrap();
                let center_x = row_rect.center().x;

                // Left side: status hint
                let left_w = (center_x - row_rect.left() - 100.0).max(0.0);
                ui.horizontal_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(left_w, 36.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let status = if !has_media {
                                "Drop an MP4 to start"
                            } else if is_playing {
                                "Playing"
                            } else {
                                "Paused"
                            };
                            let dot_color = if is_playing {
                                Palette::MINT
                            } else {
                                Palette::TEXT_MUTED
                            };
                            let (dot_r, _) =
                                ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.5, dot_color);
                            ui.label(
                                egui::RichText::new(status)
                                    .size(12.0)
                                    .color(Palette::TEXT_MUTED),
                            );
                        },
                    );

                    // Center transport cluster
                    ui.allocate_ui_with_layout(
                        vec2(200.0, 38.0),
                        Layout::centered_and_justified(egui::Direction::LeftToRight),
                        |ui| {
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;

                                let back_r = draw_icon_button(ui, 30.0, false, |p, r, c| {
                                    icons::draw_skip_back(p, r, c);
                                });
                                if back_r.on_hover_text("Back 10s (← for 5s)").clicked() {
                                    action_seek_delta = Some(-10.0);
                                }

                                // Primary glowing mint play/pause button
                                let (play_rect, play_resp) =
                                    ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
                                let play_bg = if play_resp.is_pointer_button_down_on() {
                                    Palette::MINT_DIM
                                } else if play_resp.hovered() {
                                    Palette::MINT_BRIGHT
                                } else {
                                    Palette::MINT
                                };
                                if has_media {
                                    ui.painter().circle_filled(
                                        play_rect.center(),
                                        play_resp.hovered().then_some(22.5).unwrap_or(20.5),
                                        Palette::MINT_GLOW,
                                    );
                                }
                                ui.painter().circle_filled(
                                    play_rect.center(),
                                    19.0,
                                    if has_media { play_bg } else { Palette::SURFACE_ALT },
                                );
                                let ink = if has_media {
                                    Palette::INK_ON_MINT
                                } else {
                                    Palette::TEXT_MUTED
                                };
                                if is_playing {
                                    icons::draw_pause(ui.painter(), play_rect.shrink(5.0), ink);
                                } else {
                                    icons::draw_play(
                                        ui.painter(),
                                        play_rect.translate(vec2(1.5, 0.0)).shrink(5.0),
                                        ink,
                                    );
                                }
                                if play_resp
                                    .on_hover_text("Play / Pause (Space)")
                                    .clicked()
                                {
                                    action_toggle_play = true;
                                }

                                let fwd_r = draw_icon_button(ui, 30.0, false, |p, r, c| {
                                    icons::draw_skip_forward(p, r, c);
                                });
                                if fwd_r.on_hover_text("Forward 10s (→ for 5s)").clicked() {
                                    action_seek_delta = Some(10.0);
                                }

                                let stop_r = draw_icon_button(ui, 30.0, false, |p, r, c| {
                                    icons::draw_stop(p, r, c);
                                });
                                if stop_r.on_hover_text("Stop & reset").clicked() {
                                    action_stop = true;
                                }
                            });
                        },
                    );

                    // Right side: speed, volume, fullscreen
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

                        let fs_r = draw_icon_button(ui, 30.0, self.is_fullscreen, |p, r, c| {
                            icons::draw_fullscreen(p, r, c, self.is_fullscreen);
                        });
                        if fs_r.on_hover_text("Fullscreen (Enter / F11)").clicked() {
                            action_toggle_fullscreen = true;
                        }

                        // Volume slider
                        let (vol_rect, vol_resp) =
                            ui.allocate_exact_size(vec2(82.0, 20.0), Sense::click_and_drag());
                        if vol_resp.clicked() || vol_resp.dragged() {
                            if let Some(pos) = vol_resp.interact_pointer_pos() {
                                let v = ((pos.x - vol_rect.left()) / vol_rect.width())
                                    .clamp(0.0, 1.0);
                                action_set_volume = Some(v);
                            }
                        }
                        let shown_vol = if is_muted { 0.0 } else { volume };
                        draw_mint_slider(
                            ui.painter(),
                            vol_rect,
                            shown_vol,
                            vol_resp.hovered() || vol_resp.dragged(),
                            true,
                        );

                        let mute_r = draw_icon_button(ui, 28.0, is_muted, |p, r, c| {
                            icons::draw_volume(p, r, c, is_muted, volume);
                        });
                        if mute_r.on_hover_text("Mute / Unmute (M)").clicked() {
                            action_toggle_mute = true;
                        }

                        // Speed stepper (< 1.0x >) adjusting in 0.1x steps
                        let (dec, reset, inc) = draw_speed_stepper(ui, speed);
                        if dec {
                            let next = (((speed - SPEED_STEP) * 10.0).round() / 10.0)
                                .clamp(SPEED_MIN, SPEED_MAX);
                            if (next - speed).abs() > 0.001 {
                                action_set_speed = Some(next);
                            }
                        } else if inc {
                            let next = (((speed + SPEED_STEP) * 10.0).round() / 10.0)
                                .clamp(SPEED_MIN, SPEED_MAX);
                            if (next - speed).abs() > 0.001 {
                                action_set_speed = Some(next);
                            }
                        } else if reset && (speed - 1.0).abs() > 0.001 {
                            action_set_speed = Some(1.0);
                        }
                    });
                });
            });

        // Apply deferred player actions outside UI borrow
        let mut toast_msg: Option<String> = None;
        if let Some(engine) = self.engine.as_mut() {
            if action_toggle_play {
                engine.toggle_play_pause(ctx.clone());
                self.center_flash = Some((engine.is_playing(), Instant::now()));
            }
            if action_stop {
                engine.stop(ctx.clone());
            }
            if let Some(delta) = action_seek_delta {
                engine.seek_relative(delta, ctx.clone());
            }
            if let Some(abs) = action_seek_abs {
                let keep = engine.is_playing();
                engine.seek(abs, keep, ctx.clone());
            }
            if action_toggle_mute {
                engine.toggle_mute();
            }
            if let Some(v) = action_set_volume {
                engine.set_volume(v);
            }
            if let Some(s) = action_set_speed {
                engine.set_speed(s, ctx.clone());
                toast_msg = Some(format!("Speed {s:.1}x"));
            }
        }
        if let Some(msg) = toast_msg {
            self.show_toast(msg);
        }
        if action_toggle_fullscreen {
            self.toggle_fullscreen(ctx);
        }
    }
}
