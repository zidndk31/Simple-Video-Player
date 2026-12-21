#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ffmpeg;
mod icons;
mod player;
mod single_instance;
mod theme;
mod video_gl;

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, Sense, Stroke,
    Vec2,
};
use ffmpeg::{format_bitrate, format_bytes, format_time, probe_media, FfmpegTools};
use player::PlayerEngine;
use single_instance::SingleInstanceGuard;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use theme::{apply_dark_mint_theme, Palette};
use video_gl::YuvGlRenderer;

const SPEED_MIN: f64 = 0.3;
const SPEED_MAX: f64 = 4.0;
const SPEED_STEP: f64 = 0.1;
const SUPPORTED_EXTENSIONS: [&str; 6] = ["mp4", "mkv", "mov", "avi", "webm", "m4v"];

fn load_app_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}

fn main() -> eframe::Result<()> {
    let initial_file = std::env::args().nth(1).map(PathBuf::from);
    let instance_guard = match single_instance::acquire(initial_file.as_deref()) {
        single_instance::AcquireResult::Primary(guard) => guard,
        single_instance::AcquireResult::ForwardedToExisting => return Ok(()),
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Simple Video Player")
            .with_icon(load_app_icon())
            .with_inner_size([1120.0, 700.0])
            .with_min_inner_size([680.0, 440.0])
            .with_decorations(false)
            .with_resizable(true)
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "Simple Video Player",
        native_options,
        Box::new(move |cc| {
            apply_dark_mint_theme(&cc.egui_ctx);
            instance_guard.set_context(cc.egui_ctx.clone());
            Ok(Box::new(VideoPlayerApp::new(
                initial_file,
                instance_guard,
                cc.egui_ctx.clone(),
                cc.gl.as_ref(),
            )))
        }),
    )
}

type DiscoverySlot = Arc<Mutex<Option<Option<FfmpegTools>>>>;

struct VideoPlayerApp {
    instance_guard: SingleInstanceGuard,
    engine: Option<PlayerEngine>,
    discovering_ffmpeg: Option<DiscoverySlot>,
    yuv_renderer: Arc<Mutex<YuvGlRenderer>>,
    video_size: Vec2,

    show_info: bool,
    is_fullscreen: bool,
    dragging_seek: bool,
    seek_preview_secs: f64,

    error_message: Option<String>,
    toast_text: Option<(String, Instant)>,
    center_flash: Option<(bool, Instant)>, // (is_playing, timestamp)
    pending_initial_file: Option<PathBuf>,

    // Cached `MM:SS` / `HH:MM:SS` strings so we only format once per integer-second tick.
    cached_pos_secs: u64,
    cached_pos_text: String,
    cached_dur_secs: u64,
    cached_dur_text: String,
}

fn spawn_ffmpeg_discovery(ctx: egui::Context) -> DiscoverySlot {
    let slot: DiscoverySlot = Arc::new(Mutex::new(None));
    let slot_bg = Arc::clone(&slot);
    let _ = std::thread::Builder::new()
        .name("svp-ffmpeg-discover".into())
        .spawn(move || {
            let found = FfmpegTools::discover();
            if let Ok(mut guard) = slot_bg.lock() {
                *guard = Some(found);
            }
            ctx.request_repaint();
        });
    slot
}

impl VideoPlayerApp {
    fn new(
        initial_file: Option<PathBuf>,
        instance_guard: SingleInstanceGuard,
        ctx: egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
    ) -> Self {
        Self {
            instance_guard,
            engine: None,
            discovering_ffmpeg: Some(spawn_ffmpeg_discovery(ctx)),
            yuv_renderer: YuvGlRenderer::new(gl),
            video_size: Vec2::ZERO,
            show_info: false,
            is_fullscreen: false,
            dragging_seek: false,
            seek_preview_secs: 0.0,
            error_message: None,
            toast_text: None,
            center_flash: None,
            pending_initial_file: initial_file,
            cached_pos_secs: 0,
            cached_pos_text: "00:00".to_string(),
            cached_dur_secs: 0,
            cached_dur_text: "00:00".to_string(),
        }
    }

    fn poll_ffmpeg_discovery(&mut self) {
        let result = self
            .discovering_ffmpeg
            .as_ref()
            .and_then(|slot| slot.lock().ok()?.take());
        if let Some(found) = result {
            self.discovering_ffmpeg = None;
            if let Some(tools) = found {
                self.engine = Some(PlayerEngine::new(tools));
                self.error_message = None;
            }
        }
    }

    fn handle_ipc_messages(&mut self, ctx: &egui::Context) {
        let messages = self.instance_guard.drain_messages();
        for msg in messages {
            // Unminimize and focus the existing window whenever the app is relaunched.
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            if let Some(path) = msg.path {
                self.load_path(&path, ctx);
            }
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast_text = Some((msg.into(), Instant::now()));
    }

    fn retry_detect_ffmpeg(&mut self, ctx: &egui::Context) {
        if self.discovering_ffmpeg.is_some() {
            return;
        }
        if let Some(tools) = FfmpegTools::discover() {
            self.engine = Some(PlayerEngine::new(tools));
            self.error_message = None;
            self.show_toast("FFmpeg detected");
        } else {
            self.error_message = Some(
                "FFmpeg / FFprobe not found on PATH or beside the executable.".to_string(),
            );
        }
        ctx.request_repaint();
    }

    fn open_file_dialog(&mut self, ctx: &egui::Context) {
        let file = rfd::FileDialog::new()
            .add_filter("Video Files", &SUPPORTED_EXTENSIONS)
            .add_filter("All Files", &["*"])
            .pick_file();
        if let Some(path) = file {
            self.load_path(&path, ctx);
        }
    }

    fn load_path(&mut self, path: &Path, ctx: &egui::Context) {
        if self.engine.is_none() && self.discovering_ffmpeg.is_some() {
            self.pending_initial_file = Some(path.to_path_buf());
            return;
        }
        let Some(engine) = self.engine.as_mut() else {
            self.error_message = Some(
                "FFmpeg is required to open videos. Install FFmpeg and click Retry.".to_string(),
            );
            return;
        };

        match probe_media(engine.tools(), path) {
            Ok(info) => {
                self.error_message = None;
                if let Ok(mut renderer) = self.yuv_renderer.lock() {
                    renderer.reset_for_media(&info);
                }
                self.video_size = Vec2::new(info.width.max(1) as f32, info.height.max(1) as f32);
                self.dragging_seek = false;
                let file_name = info.file_name.clone();
                engine.load(info, ctx.clone());
                self.center_flash = Some((true, Instant::now()));
                self.show_toast(format!("Playing {file_name}"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                    "{file_name} — Simple Video Player"
                )));
            }
            Err(err) => {
                self.error_message = Some(err);
            }
        }
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.is_fullscreen = !self.is_fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.is_fullscreen));
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(first) = dropped {
            self.load_path(&first, ctx);
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        let (
            space,
            left,
            right,
            shift,
            up,
            down,
            key_m,
            enter,
            escape,
        ) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::M),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });

        if escape && self.is_fullscreen {
            self.toggle_fullscreen(ctx);
        }
        if enter {
            self.toggle_fullscreen(ctx);
        }

        let mut flash_state: Option<bool> = None;
        let mut toast_msg: Option<String> = None;

        if let Some(engine) = self.engine.as_mut() {
            if space && engine.media().is_some() {
                engine.toggle_play_pause(ctx.clone());
                flash_state = Some(engine.is_playing());
            }
            if left && engine.media().is_some() {
                let step = if shift { -15.0 } else { -5.0 };
                engine.seek_relative(step, ctx.clone());
                toast_msg = Some(format!("Seek {step:+.0}s"));
            }
            if right && engine.media().is_some() {
                let step = if shift { 15.0 } else { 5.0 };
                engine.seek_relative(step, ctx.clone());
                toast_msg = Some(format!("Seek {step:+.0}s"));
            }
            if up {
                let v = (engine.volume() + 0.05).clamp(0.0, 1.0);
                engine.set_volume(v);
                toast_msg = Some(format!("Volume {:.0}%", v * 100.0));
            }
            if down {
                let v = (engine.volume() - 0.05).clamp(0.0, 1.0);
                engine.set_volume(v);
                toast_msg = Some(format!("Volume {:.0}%", v * 100.0));
            }
            if key_m {
                engine.toggle_mute();
                toast_msg = Some(if engine.is_muted() {
                    "Muted".to_string()
                } else {
                    format!("Volume {:.0}%", engine.volume() * 100.0)
                });
            }
        }

        if let Some(is_playing) = flash_state {
            self.center_flash = Some((is_playing, Instant::now()));
        }
        if let Some(msg) = toast_msg {
            self.show_toast(msg);
        }
    }

    fn pull_latest_frame(&mut self, ctx: &egui::Context) {
        let mut hw_toast: Option<String> = None;
        let is_playing = {
            let Some(engine) = self.engine.as_mut() else {
                return;
            };
            engine.update(ctx.clone());
            if let Some(msg) = engine.take_hw_status_toast() {
                hw_toast = Some(msg);
            }

            if let Some(frame) = engine.take_frame() {
                self.video_size = Vec2::new(frame.width as f32, frame.height as f32);
                let pool = engine.frame_pool();
                if let Ok(mut renderer) = self.yuv_renderer.lock() {
                    renderer.queue_frame(frame, pool);
                }
            }
            engine.is_playing() || engine.has_pending_seek()
        };

        if let Some(msg) = hw_toast {
            self.show_toast(msg);
        }
        if is_playing {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    fn draw_top_bar(&mut self, ctx: &egui::Context) {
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
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        let mut action_toggle_loop = false;
        let mut action_toggle_hw = false;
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

                let close_resp = draw_window_button(ui, close_rect, true, |p, r, c| {
                    icons::draw_win_close(p, r, c);
                });
                if close_resp.on_hover_text("Close").clicked() {
                    action_close = true;
                }

                let max_resp = draw_window_button(ui, max_rect, false, |p, r, c| {
                    icons::draw_win_maximize(p, r, c, is_maximized);
                });
                if max_resp
                    .on_hover_text(if is_maximized { "Restore" } else { "Maximize" })
                    .clicked()
                {
                    action_toggle_maximize = true;
                }

                let min_resp = draw_window_button(ui, min_rect, false, |p, r, c| {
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
                            if open_resp.on_hover_text("Open video file").clicked() {
                                action_open = true;
                            }

                            let info_resp =
                                draw_icon_button(ui, 28.0, self.show_info, |p, r, c| {
                                    icons::draw_info(p, r, c);
                                });
                            if info_resp.on_hover_text("Codec & Media Info").clicked() {
                                action_toggle_info = true;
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
                            if hw_resp.clicked() {
                                action_toggle_hw = true;
                            }

                            let loop_resp =
                                draw_toggle_pill(ui, "Loop", is_looping, controls_enabled);
                            if loop_resp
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
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if action_minimize {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if action_toggle_maximize {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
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

    fn draw_info_panel(&mut self, ctx: &egui::Context) {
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
                            info_row(ui, "Resolution", &format!("{} × {}", info.width, info.height));
                            info_row(ui, "Frame Rate", &format!("{:.2} fps", info.fps));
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
                        shortcut_row(ui, "Enter", "Fullscreen");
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

    fn draw_bottom_controls(&mut self, ctx: &egui::Context) {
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

        let pos_sec = current_pos.max(0.0) as u64;
        if pos_sec != self.cached_pos_secs {
            self.cached_pos_secs = pos_sec;
            self.cached_pos_text = format_time(current_pos);
        }
        let dur_sec = duration.max(0.0) as u64;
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
                ui.horizontal_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2((center_x - row_rect.left() - 100.0).max(0.0), 36.0),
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
                            let (dot_r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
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
                        if fs_r.on_hover_text("Fullscreen (Enter)").clicked() {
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

    fn draw_video_viewport(&mut self, ctx: &egui::Context) {
        let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        let has_media = self.engine.as_ref().is_some_and(|e| e.media().is_some());
        let is_discovering = self.discovering_ffmpeg.is_some();
        let ffmpeg_ok = self.engine.is_some() || is_discovering;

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
                        } else {
                            avail_rect.shrink(6.0)
                        };
                        let target = fit_aspect_rect(bounds, self.video_size);
                        if target.width() > 1.0 && target.height() > 1.0 {
                            ui.painter().add(video_gl::build_paint_callback(
                                target,
                                &self.yuv_renderer,
                            ));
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

                // Error banner overlay
                if let Some(err) = self.error_message.as_deref() {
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
                    ui.painter().text(
                        banner.center(),
                        Align2::CENTER_CENTER,
                        err,
                        FontId::proportional(12.5),
                        Palette::ERROR,
                    );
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
        let card_rect = Rect::from_center_size(rect.center(), vec2(440.0, 230.0));
        ui.painter()
            .rect_filled(card_rect, CornerRadius::same(18), Palette::SURFACE);
        ui.painter().rect_stroke(
            card_rect,
            CornerRadius::same(18),
            Stroke::new(1.0_f32, Palette::ERROR),
            egui::StrokeKind::Inside,
        );

        ui.painter().text(
            pos2(card_rect.center().x, card_rect.top() + 48.0),
            Align2::CENTER_CENTER,
            "FFmpeg Not Found",
            FontId::proportional(19.0),
            Palette::ERROR,
        );
        ui.painter().text(
            pos2(card_rect.center().x, card_rect.top() + 82.0),
            Align2::CENTER_CENTER,
            "Install FFmpeg and restart, or place ffmpeg.exe beside the app.",
            FontId::proportional(12.5),
            Palette::TEXT_MUTED,
        );

        let code_rect = Rect::from_center_size(
            pos2(card_rect.center().x, card_rect.top() + 124.0),
            vec2(300.0, 34.0),
        );
        ui.painter()
            .rect_filled(code_rect, CornerRadius::same(8), Palette::CANVAS_BG);
        ui.painter().text(
            code_rect.center(),
            Align2::CENTER_CENTER,
            "winget install Gyan.FFmpeg",
            FontId::monospace(13.0),
            Palette::MINT,
        );

        let btn_rect = Rect::from_center_size(
            pos2(card_rect.center().x, card_rect.top() + 180.0),
            vec2(140.0, 34.0),
        );
        let resp = ui.allocate_rect(btn_rect, Sense::click());
        let bg = if resp.hovered() {
            Palette::MINT_BRIGHT
        } else {
            Palette::MINT
        };
        ui.painter().rect_filled(btn_rect, CornerRadius::same(9), bg);
        ui.painter().text(
            btn_rect.center(),
            Align2::CENTER_CENTER,
            "Retry Detection",
            FontId::proportional(13.0),
            Palette::INK_ON_MINT,
        );
        if resp.clicked() {
            self.retry_detect_ffmpeg(ctx);
        }
    }
}

impl eframe::App for VideoPlayerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_ffmpeg_discovery();
        self.handle_ipc_messages(ctx);

        if self.discovering_ffmpeg.is_none() {
            if let Some(path) = self.pending_initial_file.take() {
                self.load_path(&path, ctx);
            }
        }

        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if !self.is_fullscreen && !is_maximized {
            handle_window_resize_edges(ctx);
        }

        self.handle_dropped_files(ctx);
        self.handle_keyboard_shortcuts(ctx);
        self.pull_latest_frame(ctx);

        self.draw_top_bar(ctx);
        self.draw_info_panel(ctx);
        self.draw_bottom_controls(ctx);
        self.draw_video_viewport(ctx);

        // Crisp 1px border around the frameless window when floating.
        if !self.is_fullscreen && !is_maximized {
            let rect = ctx.screen_rect();
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("window_border"),
            ))
            .rect_stroke(
                rect,
                CornerRadius::ZERO,
                Stroke::new(1.0_f32, Palette::BORDER),
                egui::StrokeKind::Inside,
            );
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            if let Ok(mut renderer) = self.yuv_renderer.lock() {
                renderer.destroy(gl);
            }
        }
    }
}

fn handle_window_resize_edges(ctx: &egui::Context) {
    let border = 6.0_f32;
    let (hover_pos, primary_pressed, rect) = ctx.input(|i| {
        (
            i.pointer.hover_pos(),
            i.pointer.button_pressed(egui::PointerButton::Primary),
            i.screen_rect(),
        )
    });
    let Some(pos) = hover_pos else {
        return;
    };

    let near_left = pos.x - rect.left() < border;
    let near_right = rect.right() - pos.x < border;
    let near_top = pos.y - rect.top() < border;
    let near_bottom = rect.bottom() - pos.y < border;

    let (dir, cursor) = match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => (
            Some(egui::ResizeDirection::NorthWest),
            Some(egui::CursorIcon::ResizeNorthWest),
        ),
        (_, true, true, _) => (
            Some(egui::ResizeDirection::NorthEast),
            Some(egui::CursorIcon::ResizeNorthEast),
        ),
        (true, _, _, true) => (
            Some(egui::ResizeDirection::SouthWest),
            Some(egui::CursorIcon::ResizeSouthWest),
        ),
        (_, true, _, true) => (
            Some(egui::ResizeDirection::SouthEast),
            Some(egui::CursorIcon::ResizeSouthEast),
        ),
        (true, _, _, _) => (
            Some(egui::ResizeDirection::West),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, true, _, _) => (
            Some(egui::ResizeDirection::East),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, _, true, _) => (
            Some(egui::ResizeDirection::North),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        (_, _, _, true) => (
            Some(egui::ResizeDirection::South),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        _ => (None, None),
    };

    if let Some(cursor_icon) = cursor {
        ctx.set_cursor_icon(cursor_icon);
    }
    if primary_pressed {
        if let Some(direction) = dir {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

fn fit_aspect_rect(container: Rect, media_size: Vec2) -> Rect {
    if media_size.x <= 0.0 || media_size.y <= 0.0 {
        return container;
    }
    let scale = (container.width() / media_size.x).min(container.height() / media_size.y);
    let size = media_size * scale;
    Rect::from_center_size(container.center(), size)
}

fn draw_mint_slider(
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

fn draw_icon_button(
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

fn draw_action_button(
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

fn draw_window_button(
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

fn draw_toggle_pill(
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

fn draw_speed_stepper(ui: &mut egui::Ui, speed: f64) -> (bool, bool, bool) {
    let total_w = 96.0_f32;
    let height = 26.0_f32;
    let btn_w = 24.0_f32;
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());

    let is_modified = (speed - 1.0).abs() > 0.01;
    let can_dec = speed > SPEED_MIN + 0.001;
    let can_inc = speed < SPEED_MAX - 0.001;

    let left_rect = Rect::from_min_size(rect.min, vec2(btn_w, height));
    let right_rect = Rect::from_min_size(pos2(rect.right() - btn_w, rect.top()), vec2(btn_w, height));
    let center_rect = Rect::from_min_max(pos2(left_rect.right(), rect.top()), pos2(right_rect.left(), rect.bottom()));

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

/// Height shared by the top-bar logo emblem and the media info pills.
const TOP_BADGE_HEIGHT: f32 = 24.0;

fn draw_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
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

fn info_section(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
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

fn info_row(ui: &mut egui::Ui, key: &str, value: &str) {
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

fn shortcut_row(ui: &mut egui::Ui, key: &str, desc: &str) {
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
