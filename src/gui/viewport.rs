use super::icons;
use super::theme::Palette;
use super::VideoPlayerApp;
use crate::playback::build_paint_callback;
use eframe::egui::{self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Rect, Sense, Stroke, Vec2};

impl VideoPlayerApp {
    pub(super) fn pull_latest_frame(&mut self, ctx: &egui::Context) {
        let mut hw_toast: Option<String> = None;
        let (is_playing, has_pending_seek) = {
            let Some(engine) = self.engine.as_mut() else {
                return;
            };
            engine.update(ctx.clone());
            if let Some(msg) = engine.take_hw_status_toast() {
                hw_toast = Some(msg);
            }

            if let Some(frame) = engine.take_frame() {
                self.coded_video_size = Vec2::new(frame.width as f32, frame.height as f32);
                let pool = engine.frame_pool();
                if let Ok(mut renderer) = self.yuv_renderer.lock() {
                    renderer.queue_frame(frame, pool);
                }
            }
            (engine.is_playing(), engine.has_pending_seek())
        };

        if let Some(msg) = hw_toast {
            self.show_toast(msg);
        }

        if has_pending_seek {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        } else if is_playing {
            // Video decoder calls `ctx.request_repaint()` on every decoded frame; keep only a slow
            // fallback timer for timeline seconds and end-of-stream checks to avoid duplicate draws.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    pub(super) fn draw_video_viewport(&mut self, ctx: &egui::Context) {
        let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let has_media = self.engine.as_ref().is_some_and(|e| e.media().is_some());
        let is_discovering = self.discovering_ffmpeg.is_some();
        let ffmpeg_ok = self.engine.is_some() || is_discovering;
        let disp_video_size = self.display_video_size();

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Palette::CANVAS_BG))
            .show(ctx, |ui| {
                let avail_rect = ui.available_rect_before_wrap();

                if !ffmpeg_ok {
                    self.draw_ffmpeg_missing_state(ui, avail_rect, ctx);
                } else if is_discovering && self.pending_initial_file.is_some() {
                    ui.painter().text(
                        avail_rect.center(),
                        Align2::CENTER_CENTER,
                        "Loading video frame…",
                        FontId::proportional(14.0),
                        Palette::TEXT_MUTED,
                    );
                } else if !has_media {
                    self.draw_empty_state(ui, avail_rect, ctx);
                } else {
                    let has_frame = self.yuv_renderer.lock().is_ok_and(|r| r.has_frame());
                    if has_frame {
                        let bounds = if self.is_fullscreen {
                            avail_rect
                        } else if avail_rect.width() > 14.0 && avail_rect.height() > 14.0 {
                            avail_rect.shrink(6.0)
                        } else {
                            avail_rect
                        };
                        let fitted = fit_aspect_rect(bounds, disp_video_size);
                        let target = snap_rect_to_pixels(fitted, bounds, ctx.pixels_per_point());
                        if target.width() > 1.0 && target.height() > 1.0 {
                            ui.painter()
                                .add(build_paint_callback(target, &self.yuv_renderer));
                        }
                    } else {
                        ui.painter().text(
                            avail_rect.center(),
                            Align2::CENTER_CENTER,
                            "Loading video frame…",
                            FontId::proportional(14.0),
                            Palette::TEXT_MUTED,
                        );
                    }
                }

                // Error banner overlay (auto-expires after 8s while FFmpeg is ready; always dismissible)
                let mut dismiss_error = false;
                if let Some(err) = self.error_message.as_deref() {
                    let expired = ffmpeg_ok
                        && self
                            .error_shown_at
                            .is_some_and(|t| t.elapsed().as_secs_f32() >= 8.0);
                    if expired {
                        dismiss_error = true;
                    } else {
                        let banner = Rect::from_center_size(
                            pos2(avail_rect.center().x, avail_rect.top() + 34.0),
                            vec2((avail_rect.width() - 48.0).min(560.0), 40.0),
                        );
                        ui.painter()
                            .rect_filled(banner, CornerRadius::same(10), Palette::ERROR_BG);
                        ui.painter().rect_stroke(
                            banner,
                            CornerRadius::same(10),
                            Stroke::new(1.0_f32, Palette::ERROR),
                            egui::StrokeKind::Inside,
                        );
                        let close_rect = Rect::from_center_size(
                            pos2(banner.right() - 18.0, banner.center().y),
                            vec2(22.0, 22.0),
                        );
                        let text_rect = Rect::from_min_max(
                            pos2(banner.left() + 14.0, banner.top()),
                            pos2(close_rect.left() - 6.0, banner.bottom()),
                        );
                        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                            ui.centered_and_justified(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(err)
                                            .size(12.5)
                                            .color(Palette::ERROR),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                        let close_resp = ui.interact(
                            close_rect,
                            ui.id().with("error_banner_close"),
                            Sense::click(),
                        );
                        if close_resp.hovered() {
                            ui.painter().rect_filled(
                                close_rect,
                                CornerRadius::same(6),
                                Palette::SURFACE_HOVER,
                            );
                        }
                        icons::draw_win_close(
                            ui.painter(),
                            close_rect,
                            if close_resp.hovered() {
                                Palette::TEXT_PRIMARY
                            } else {
                                Palette::ERROR
                            },
                        );
                        if close_resp.on_hover_text("Dismiss").clicked() {
                            dismiss_error = true;
                        } else if ffmpeg_ok && self.error_shown_at.is_some() {
                            ctx.request_repaint_after(std::time::Duration::from_millis(500));
                        }
                    }
                }
                if dismiss_error {
                    self.clear_error();
                }

                // Center play/pause flash badge
                if let Some((playing_now, when)) = self.center_flash {
                    let elapsed = when.elapsed().as_secs_f32();
                    if elapsed < 0.45 {
                        let alpha = ((1.0 - elapsed / 0.45) * 210.0) as u8;
                        let radius = 34.0 + elapsed * 24.0;
                        let c = avail_rect.center();
                        ui.painter().circle_filled(
                            c,
                            radius,
                            Color32::from_rgba_unmultiplied(12, 18, 22, alpha),
                        );
                        ui.painter().circle_stroke(
                            c,
                            radius,
                            Stroke::new(
                                1.5_f32,
                                Color32::from_rgba_unmultiplied(46, 230, 184, alpha),
                            ),
                        );
                        let icon_rect = Rect::from_center_size(c, Vec2::splat(36.0));
                        let mint_alpha = Color32::from_rgba_unmultiplied(46, 230, 184, alpha);
                        if playing_now {
                            icons::draw_play(
                                ui.painter(),
                                icon_rect.translate(vec2(2.0, 0.0)),
                                mint_alpha,
                            );
                        } else {
                            icons::draw_pause(ui.painter(), icon_rect, mint_alpha);
                        }
                        ctx.request_repaint();
                    } else {
                        self.center_flash = None;
                    }
                }

                // Subtle mint toast badge
                let mut clear_toast = false;
                if let Some((text, when)) = &self.toast_text {
                    let elapsed = when.elapsed().as_secs_f32();
                    if elapsed < 1.35 {
                        let fade = if elapsed > 0.95 {
                            1.0 - (elapsed - 0.95) / 0.4
                        } else {
                            1.0
                        };
                        let alpha = (fade * 235.0) as u8;
                        let galley = ui.painter().layout_no_wrap(
                            text.clone(),
                            FontId::proportional(12.5),
                            Color32::from_rgba_unmultiplied(235, 244, 242, alpha),
                        );
                        let center = pos2(avail_rect.center().x, avail_rect.bottom() - 28.0);
                        let pill = Rect::from_center_size(
                            center,
                            galley.size() + vec2(22.0, 12.0),
                        );
                        ui.painter().rect_filled(
                            pill,
                            CornerRadius::same(16),
                            Color32::from_rgba_unmultiplied(18, 25, 31, alpha),
                        );
                        ui.painter().rect_stroke(
                            pill,
                            CornerRadius::same(16),
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(46, 230, 184, (fade * 140.0) as u8),
                            ),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().galley(
                            pill.center() - galley.size() * 0.5,
                            galley,
                            Color32::WHITE,
                        );
                        ctx.request_repaint();
                    } else {
                        clear_toast = true;
                    }
                }
                if clear_toast {
                    self.toast_text = None;
                }

                // Drag-and-drop mint overlay
                if is_hovering_files {
                    let overlay = avail_rect.shrink(18.0);
                    ui.painter().rect_filled(
                        avail_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(10, 18, 20, 185),
                    );
                    ui.painter().rect_stroke(
                        overlay,
                        CornerRadius::same(16),
                        Stroke::new(2.0_f32, Palette::MINT),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().text(
                        overlay.center(),
                        Align2::CENTER_CENTER,
                        "Drop video file to play",
                        FontId::proportional(20.0),
                        Palette::MINT_BRIGHT,
                    );
                }
            });
    }

    fn draw_empty_state(&mut self, ui: &mut egui::Ui, rect: Rect, ctx: &egui::Context) {
        let card_size = vec2(360.0, 230.0);
        let card_rect = Rect::from_center_size(rect.center(), card_size);

        ui.painter()
            .rect_filled(card_rect, CornerRadius::same(18), Palette::SURFACE);
        ui.painter().rect_stroke(
            card_rect,
            CornerRadius::same(18),
            Stroke::new(1.0_f32, Palette::BORDER),
            egui::StrokeKind::Inside,
        );

        let icon_circle = pos2(card_rect.center().x, card_rect.top() + 58.0);
        ui.painter().circle_filled(icon_circle, 32.0, Palette::MINT_SUBTLE);
        ui.painter()
            .circle_stroke(icon_circle, 32.0, Stroke::new(1.5_f32, Palette::MINT));
        let play_r = Rect::from_center_size(icon_circle + vec2(2.0, 0.0), Vec2::splat(30.0));
        icons::draw_play(ui.painter(), play_r, Palette::MINT);

        ui.painter().text(
            pos2(card_rect.center().x, card_rect.top() + 114.0),
            Align2::CENTER_CENTER,
            "Simple Video Player",
            FontId::proportional(19.0),
            Palette::TEXT_PRIMARY,
        );
        ui.painter().text(
            pos2(card_rect.center().x, card_rect.top() + 140.0),
            Align2::CENTER_CENTER,
            "Drag & drop an MP4 file or click Open to begin",
            FontId::proportional(12.5),
            Palette::TEXT_MUTED,
        );

        let btn_rect = Rect::from_center_size(
            pos2(card_rect.center().x, card_rect.top() + 184.0),
            vec2(148.0, 36.0),
        );
        let resp = ui.allocate_rect(btn_rect, Sense::click());
        let bg = if resp.hovered() {
            Palette::MINT_BRIGHT
        } else {
            Palette::MINT
        };
        ui.painter().rect_filled(btn_rect, CornerRadius::same(10), bg);
        ui.painter().text(
            btn_rect.center(),
            Align2::CENTER_CENTER,
            "Open Video File",
            FontId::proportional(13.5),
            Palette::INK_ON_MINT,
        );
        if resp.clicked() {
            self.open_file_dialog(ctx);
        }
    }

    fn draw_ffmpeg_missing_state(&mut self, ui: &mut egui::Ui, rect: Rect, ctx: &egui::Context) {
        let card_w = (rect.width() - 24.0).clamp(300.0, 476.0);
        let card_rect = Rect::from_center_size(rect.center(), vec2(card_w, 266.0));
        let install_info = self.ffmpeg_installer.as_ref().map(|job| {
            let status = job
                .state
                .lock()
                .map(|g| g.status.clone())
                .unwrap_or_else(|_| "Downloading FFmpeg…".to_string());
            (status, job.started_at.elapsed().as_secs_f32())
        });
        let is_installing = install_info.is_some();

        ui.painter()
            .rect_filled(card_rect, CornerRadius::same(18), Palette::SURFACE);
        ui.painter().rect_stroke(
            card_rect,
            CornerRadius::same(18),
            Stroke::new(
                1.0_f32,
                if is_installing {
                    Palette::MINT
                } else {
                    Palette::ERROR
                },
            ),
            egui::StrokeKind::Inside,
        );

        ui.painter().text(
            pos2(card_rect.center().x, card_rect.top() + 44.0),
            Align2::CENTER_CENTER,
            if is_installing {
                "Installing FFmpeg"
            } else {
                "FFmpeg Not Found"
            },
            FontId::proportional(19.0),
            if is_installing {
                Palette::MINT
            } else {
                Palette::ERROR
            },
        );

        let mut action_download = false;
        let mut action_retry = false;
        let mut action_cancel = false;

        if let Some((status_text, elapsed)) = install_info {
            ui.painter().text(
                pos2(card_rect.center().x, card_rect.top() + 86.0),
                Align2::CENTER_CENTER,
                status_text,
                FontId::proportional(13.0),
                Palette::TEXT_PRIMARY,
            );
            ui.painter().text(
                pos2(card_rect.center().x, card_rect.top() + 112.0),
                Align2::CENTER_CENTER,
                "This only happens once. Playback starts automatically when ready.",
                FontId::proportional(11.5),
                Palette::TEXT_MUTED,
            );

            // Indeterminate mint progress bar
            let bar_w = (card_w - 84.0).max(160.0);
            let bar_rect = Rect::from_center_size(
                pos2(card_rect.center().x, card_rect.top() + 150.0),
                vec2(bar_w, 8.0),
            );
            ui.painter()
                .rect_filled(bar_rect, CornerRadius::same(4), Palette::CANVAS_BG);
            let seg_w = (bar_w * 0.32).max(40.0);
            let travel = (bar_w - seg_w).max(1.0);
            let phase = (elapsed * 0.75) % 2.0;
            let t = if phase <= 1.0 { phase } else { 2.0 - phase };
            let seg_left = bar_rect.left() + travel * t;
            let seg_rect = Rect::from_min_size(pos2(seg_left, bar_rect.top()), vec2(seg_w, 8.0));
            ui.painter()
                .rect_filled(seg_rect, CornerRadius::same(4), Palette::MINT);

            let cancel_rect = Rect::from_center_size(
                pos2(card_rect.center().x, card_rect.top() + 208.0),
                vec2(128.0, 34.0),
            );
            let resp = ui.allocate_rect(cancel_rect, Sense::click());
            let bg = if resp.hovered() {
                Palette::SURFACE_HOVER
            } else {
                Palette::SURFACE_ALT
            };
            ui.painter()
                .rect_filled(cancel_rect, CornerRadius::same(9), bg);
            ui.painter().rect_stroke(
                cancel_rect,
                CornerRadius::same(9),
                Stroke::new(1.0_f32, Palette::BORDER),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                cancel_rect.center(),
                Align2::CENTER_CENTER,
                "Cancel",
                FontId::proportional(13.0),
                Palette::TEXT_PRIMARY,
            );
            if resp.clicked() {
                action_cancel = true;
            }

            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else {
            let install_cmd = if cfg!(target_os = "macos") {
                "brew install ffmpeg"
            } else if cfg!(windows) {
                "winget install Gyan.FFmpeg"
            } else {
                "sudo apt install ffmpeg"
            };
            ui.painter().text(
                pos2(card_rect.center().x, card_rect.top() + 78.0),
                Align2::CENTER_CENTER,
                "Download FFmpeg automatically, or install it manually via terminal.",
                FontId::proportional(12.5),
                Palette::TEXT_MUTED,
            );

            // Primary one-click download button + secondary retry button
            let gap = 10.0_f32;
            let dl_w = 154.0_f32;
            let retry_w = 132.0_f32;
            let total_w = dl_w + gap + retry_w;
            let row_left = card_rect.center().x - total_w * 0.5;
            let btn_y = card_rect.top() + 114.0;

            let dl_rect = Rect::from_min_size(pos2(row_left, btn_y), vec2(dl_w, 36.0));
            let dl_resp = ui.allocate_rect(dl_rect, Sense::click());
            let dl_bg = if dl_resp.hovered() {
                Palette::MINT_BRIGHT
            } else {
                Palette::MINT
            };
            ui.painter()
                .rect_filled(dl_rect, CornerRadius::same(9), dl_bg);
            ui.painter().text(
                dl_rect.center(),
                Align2::CENTER_CENTER,
                "Download FFmpeg",
                FontId::proportional(13.0),
                Palette::INK_ON_MINT,
            );
            if dl_resp.clicked() {
                action_download = true;
            }

            let retry_rect =
                Rect::from_min_size(pos2(dl_rect.right() + gap, btn_y), vec2(retry_w, 36.0));
            let retry_resp = ui.allocate_rect(retry_rect, Sense::click());
            let retry_bg = if retry_resp.hovered() {
                Palette::SURFACE_HOVER
            } else {
                Palette::SURFACE_ALT
            };
            ui.painter()
                .rect_filled(retry_rect, CornerRadius::same(9), retry_bg);
            ui.painter().rect_stroke(
                retry_rect,
                CornerRadius::same(9),
                Stroke::new(
                    1.0_f32,
                    if retry_resp.hovered() {
                        Palette::MINT
                    } else {
                        Palette::BORDER
                    },
                ),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                retry_rect.center(),
                Align2::CENTER_CENTER,
                "Retry Detection",
                FontId::proportional(12.5),
                Palette::TEXT_PRIMARY,
            );
            if retry_resp.clicked() {
                action_retry = true;
            }

            // Manual CLI hint box
            ui.painter().text(
                pos2(card_rect.center().x, card_rect.top() + 176.0),
                Align2::CENTER_CENTER,
                "Or install manually:",
                FontId::proportional(11.0),
                Palette::TEXT_MUTED,
            );
            let code_w = (card_w - 104.0).clamp(200.0, 310.0);
            let code_rect = Rect::from_center_size(
                pos2(card_rect.center().x, card_rect.top() + 208.0),
                vec2(code_w, 32.0),
            );
            ui.painter()
                .rect_filled(code_rect, CornerRadius::same(8), Palette::CANVAS_BG);
            ui.painter().text(
                code_rect.center(),
                Align2::CENTER_CENTER,
                install_cmd,
                FontId::monospace(12.5),
                Palette::MINT,
            );
        }

        if action_download {
            self.start_ffmpeg_download(ctx);
        }
        if action_retry {
            self.retry_detect_ffmpeg(ctx);
        }
        if action_cancel {
            self.cancel_ffmpeg_download(ctx);
        }
    }
}

pub(super) fn fit_aspect_rect(container: Rect, media_size: Vec2) -> Rect {
    if container.width() <= 0.0
        || container.height() <= 0.0
        || !container.width().is_finite()
        || !container.height().is_finite()
    {
        return Rect::from_min_size(container.min, Vec2::ZERO);
    }
    if media_size.x <= 0.0
        || media_size.y <= 0.0
        || !media_size.x.is_finite()
        || !media_size.y.is_finite()
    {
        return container;
    }
    let scale = (container.width() / media_size.x).min(container.height() / media_size.y);
    if scale <= 0.0 || !scale.is_finite() {
        return Rect::from_min_size(container.min, Vec2::ZERO);
    }
    let size = media_size * scale;
    Rect::from_center_size(container.center(), size).intersect(container)
}

/// Snap a logical `egui::Rect` onto physical pixel boundaries so fractional Windows DPI scales
/// (`125%`, `150%`, `175%`) never clip or shear 1px off the OpenGL video viewport.
pub(super) fn snap_rect_to_pixels(rect: Rect, bounds: Rect, pixels_per_point: f32) -> Rect {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Rect::from_min_size(rect.min, Vec2::ZERO);
    }
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let min_x = (rect.min.x * ppp).round() / ppp;
    let min_y = (rect.min.y * ppp).round() / ppp;
    let max_x = (rect.max.x * ppp).round() / ppp;
    let max_y = (rect.max.y * ppp).round() / ppp;
    Rect::from_min_max(pos2(min_x, min_y), pos2(max_x.max(min_x), max_y.max(min_y)))
        .intersect(bounds)
}
