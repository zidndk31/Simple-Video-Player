use super::theme::Palette;
use super::widgets::{info_row, info_section, shortcut_row};
use super::VideoPlayerApp;
use crate::platform::format::{format_bitrate, format_bytes, format_time};
use eframe::egui::{self, Stroke};

impl VideoPlayerApp {
    pub(super) fn draw_info_panel(&mut self, ctx: &egui::Context) {
        if self.is_fullscreen || !self.show_info {
            return;
        }
        let media = self.engine.as_ref().and_then(|e| e.media().cloned());
        let ff_ver = self
            .engine
            .as_ref()
            .and_then(|e| e.tools().version.clone());
        let audio_ok = self.engine.as_ref().is_some_and(|e| e.audio_available);
        let hw_accel = self.engine.as_ref().is_some_and(|e| e.is_hw_accel());
        let hw_backend = self.engine.as_ref().and_then(|e| e.hw_backend());
        let hw_error = self.engine.as_ref().and_then(|e| e.hw_error());
        let fsr_status = self.fsr_status();
        let disp_size = self.display_video_size();

        egui::SidePanel::right("info_panel")
            .exact_width(276.0)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(Palette::SURFACE)
                    .inner_margin(egui::Margin::same(16))
                    .stroke(Stroke::new(1.0_f32, Palette::BORDER)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("MEDIA INFO")
                                .size(11.5)
                                .strong()
                                .color(Palette::MINT),
                        );
                    });
                    ui.add_space(10.0);

                    if let Some(info) = &media {
                        info_section(ui, "Container", |ui| {
                            info_row(ui, "File", &info.file_name);
                            info_row(ui, "Format", &info.container);
                            info_row(ui, "Size", &format_bytes(info.file_size));
                            info_row(ui, "Duration", &format_time(info.duration));
                            if let Some(br) = info.bit_rate {
                                info_row(ui, "Bitrate", &format_bitrate(br));
                            }
                        });

                        ui.add_space(12.0);
                        info_section(ui, "Video Stream", |ui| {
                            info_row(ui, "Codec", &info.video_codec);
                            if let Some(profile) = &info.video_profile {
                                info_row(ui, "Profile", profile);
                            }
                            let shown_w = if disp_size.x > 0.0 {
                                disp_size.x as u32
                            } else {
                                info.width
                            };
                            let shown_h = if disp_size.y > 0.0 {
                                disp_size.y as u32
                            } else {
                                info.height
                            };
                            info_row(ui, "Resolution", &format!("{shown_w} × {shown_h}"));
                            info_row(ui, "Frame Rate", &format!("{:.2} fps", info.fps));
                            let render_fps = self.render_fps();
                            let is_playing_now = self.engine.as_ref().is_some_and(|e| e.is_playing());
                            let render_fps_text = if is_playing_now && render_fps > 0.5 {
                                format!("{render_fps:.1} fps")
                            } else {
                                "—".to_string()
                            };
                            info_row(ui, "Render FPS", &render_fps_text);
                            if let Some(pix) = &info.pix_fmt {
                                info_row(ui, "Pixel Format", pix);
                            }
                            if let Some(br) = info.video_bitrate {
                                info_row(ui, "Bitrate", &format_bitrate(br));
                            }
                            let decode_mode = if let Some(backend) = &hw_backend {
                                format!("Hardware ({backend})")
                            } else if hw_accel {
                                if hw_error.is_some() {
                                    "Software (HW failed)".to_string()
                                } else {
                                    "Probing HW…".to_string()
                                }
                            } else {
                                "Software (CPU)".to_string()
                            };
                            info_row(ui, "Decoder", &decode_mode);
                            info_row(ui, "Upscaler", fsr_status.info_label());
                            info_row(
                                ui,
                                "Interpolation",
                                self.frame_interpolation_status().info_label(),
                            );
                            if let Some(err) = &hw_error {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(err)
                                            .size(10.5)
                                            .color(Palette::ERROR),
                                    )
                                    .wrap(),
                                );
                            }
                        });

                        ui.add_space(12.0);
                        info_section(ui, "Audio Stream", |ui| {
                            if info.has_audio {
                                if let Some(c) = &info.audio_codec {
                                    info_row(ui, "Codec", c);
                                }
                                if let Some(sr) = info.sample_rate {
                                    info_row(ui, "Sample Rate", &format!("{sr} Hz"));
                                }
                                if let Some(ch) = info.channels {
                                    let label = match ch {
                                        1 => "Mono (1ch)".to_string(),
                                        2 => "Stereo (2ch)".to_string(),
                                        n => format!("{n} channels"),
                                    };
                                    info_row(ui, "Channels", &label);
                                }
                                if let Some(br) = info.audio_bitrate {
                                    info_row(ui, "Bitrate", &format_bitrate(br));
                                }
                                if !audio_ok {
                                    info_row(ui, "Output", "No audio device");
                                }
                            } else {
                                info_row(ui, "Status", "No audio track");
                            }
                        });
                    } else {
                        ui.label(
                            egui::RichText::new("Open an MP4 file to inspect codec and stream details.")
                                .size(12.5)
                                .color(Palette::TEXT_MUTED),
                        );
                    }

                    ui.add_space(16.0);
                    ui.separator();
                    ui.add_space(10.0);

                    info_section(ui, "Shortcuts", |ui| {
                        shortcut_row(ui, "Space", "Play / Pause");
                        shortcut_row(ui, "← / →", "Seek ±5s (Shift ±15s)");
                        shortcut_row(ui, "↑ / ↓", "Volume ±5%");
                        shortcut_row(ui, "M", "Mute / Unmute");
                        shortcut_row(ui, "R", "Rotate 90° (Shift -90°)");
                        shortcut_row(ui, "Enter / F11", "Fullscreen (Esc exit)");
                    });

                    ui.add_space(14.0);
                    let engine_label = ff_ver.unwrap_or_else(|| "FFmpeg not found".to_string());
                    ui.label(
                        egui::RichText::new(engine_label)
                            .size(11.0)
                            .color(Palette::TEXT_MUTED),
                    );
                });
            });
    }
}
