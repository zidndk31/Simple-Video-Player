//! GUI domain: app state, lifecycle, shortcuts, panels, reusable widgets, theme, and vector icons.

mod bottom_bar;
mod icons;
mod info_panel;
pub mod theme;
mod top_bar;
mod viewport;
mod widgets;

pub use theme::apply_dark_mint_theme;

use crate::ffmpeg::{download_and_install_ffmpeg, probe_media, FfmpegTools};
use crate::platform::single_instance::SingleInstanceGuard;
use crate::platform::window::handle_window_resize_edges;
#[cfg(windows)]
use crate::platform::window::{
    win32_apply_window_rect, win32_get_window_rect, win32_monitor_bounds, WinSavedFloatingRect,
};
use crate::playback::{FsrStatus, PlayerEngine, YuvGlRenderer};
use eframe::egui::{self, vec2, CornerRadius, Stroke, Vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use theme::{ensure_korean_fallback_font, Palette};

pub(super) const SPEED_MIN: f64 = 0.3;
pub(super) const SPEED_MAX: f64 = 4.0;
pub(super) const SPEED_STEP: f64 = 0.1;
pub(super) const SUPPORTED_EXTENSIONS: [&str; 6] = ["mp4", "mkv", "mov", "avi", "webm", "m4v"];

type DiscoverySlot = Arc<Mutex<Option<Option<FfmpegTools>>>>;

pub(super) struct FfmpegInstallState {
    pub(super) status: String,
    pub(super) result: Option<Result<FfmpegTools, String>>,
}

pub(super) struct FfmpegInstallJob {
    pub(super) state: Arc<Mutex<FfmpegInstallState>>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) started_at: Instant,
}

pub struct VideoPlayerApp {
    instance_guard: SingleInstanceGuard,
    engine: Option<PlayerEngine>,
    discovering_ffmpeg: Option<DiscoverySlot>,
    ffmpeg_installer: Option<FfmpegInstallJob>,
    yuv_renderer: Arc<Mutex<YuvGlRenderer>>,
    coded_video_size: Vec2,
    media_rotation_quarters: u8,
    user_rotation_quarters: u8,

    show_info: bool,
    is_fullscreen: bool,
    pending_enter_fullscreen: bool,
    restore_maximized_after_fullscreen: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    win_hwnd: isize,
    #[cfg(windows)]
    win_custom_maximized: bool,
    #[cfg(windows)]
    win_custom_max_rect: Option<WinSavedFloatingRect>,
    #[cfg(windows)]
    win_custom_max_applied_at: Option<Instant>,
    #[cfg(windows)]
    win_custom_fullscreen: bool,
    #[cfg(windows)]
    win_saved_floating_rect: Option<WinSavedFloatingRect>,
    dragging_seek: bool,
    seek_preview_secs: f64,

    error_message: Option<String>,
    error_shown_at: Option<Instant>,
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

fn spawn_ffmpeg_install(ctx: egui::Context) -> FfmpegInstallJob {
    let state = Arc::new(Mutex::new(FfmpegInstallState {
        status: "Preparing FFmpeg download…".to_string(),
        result: None,
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    let state_bg = Arc::clone(&state);
    let cancel_bg = Arc::clone(&cancel);

    let _ = std::thread::Builder::new()
        .name("svp-ffmpeg-install".into())
        .spawn(move || {
            let ctx_progress = ctx.clone();
            let state_progress = Arc::clone(&state_bg);
            let outcome = download_and_install_ffmpeg(&cancel_bg, |status| {
                if let Ok(mut guard) = state_progress.lock() {
                    guard.status = status;
                }
                ctx_progress.request_repaint();
            });
            if let Ok(mut guard) = state_bg.lock() {
                guard.result = Some(outcome);
            }
            ctx.request_repaint();
        });

    FfmpegInstallJob {
        state,
        cancel,
        started_at: Instant::now(),
    }
}

impl VideoPlayerApp {
    pub fn new(
        initial_file: Option<PathBuf>,
        instance_guard: SingleInstanceGuard,
        ctx: egui::Context,
        gl: Option<&Arc<eframe::glow::Context>>,
        win_hwnd: isize,
    ) -> Self {
        Self {
            instance_guard,
            engine: None,
            discovering_ffmpeg: Some(spawn_ffmpeg_discovery(ctx)),
            ffmpeg_installer: None,
            yuv_renderer: YuvGlRenderer::new(gl),
            coded_video_size: Vec2::ZERO,
            media_rotation_quarters: 0,
            user_rotation_quarters: 0,
            show_info: false,
            is_fullscreen: false,
            pending_enter_fullscreen: false,
            restore_maximized_after_fullscreen: false,
            win_hwnd,
            #[cfg(windows)]
            win_custom_maximized: false,
            #[cfg(windows)]
            win_custom_max_rect: None,
            #[cfg(windows)]
            win_custom_max_applied_at: None,
            #[cfg(windows)]
            win_custom_fullscreen: false,
            #[cfg(windows)]
            win_saved_floating_rect: None,
            dragging_seek: false,
            seek_preview_secs: 0.0,
            error_message: None,
            error_shown_at: None,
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
                self.clear_error();
            }
        }
    }

    pub(super) fn set_error(&mut self, msg: impl Into<String>) {
        self.error_message = Some(msg.into());
        self.error_shown_at = Some(Instant::now());
    }

    pub(super) fn clear_error(&mut self) {
        self.error_message = None;
        self.error_shown_at = None;
    }

    pub(super) fn start_ffmpeg_download(&mut self, ctx: &egui::Context) {
        if self.ffmpeg_installer.is_some() || self.engine.is_some() {
            return;
        }
        self.clear_error();
        self.ffmpeg_installer = Some(spawn_ffmpeg_install(ctx.clone()));
        ctx.request_repaint();
    }

    pub(super) fn cancel_ffmpeg_download(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.ffmpeg_installer {
            job.cancel.store(true, Ordering::Release);
            if let Ok(mut guard) = job.state.lock() {
                guard.status = "Cancelling download…".to_string();
            }
        }
        ctx.request_repaint();
    }

    fn poll_ffmpeg_install(&mut self) {
        let finished = self
            .ffmpeg_installer
            .as_ref()
            .and_then(|job| job.state.lock().ok()?.result.take());
        if let Some(outcome) = finished {
            self.ffmpeg_installer = None;
            match outcome {
                Ok(tools) => {
                    self.engine = Some(PlayerEngine::new(tools));
                    self.clear_error();
                    self.show_toast("FFmpeg installed and ready");
                }
                Err(err) => {
                    self.set_error(err);
                }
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

    pub(super) fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast_text = Some((msg.into(), Instant::now()));
    }

    pub(super) fn retry_detect_ffmpeg(&mut self, ctx: &egui::Context) {
        if self.discovering_ffmpeg.is_some() || self.ffmpeg_installer.is_some() {
            return;
        }
        if let Some(tools) = FfmpegTools::discover() {
            self.engine = Some(PlayerEngine::new(tools));
            self.clear_error();
            self.show_toast("FFmpeg detected");
        } else {
            self.set_error(
                "FFmpeg / FFprobe not found. Click Download FFmpeg or install it manually.",
            );
        }
        ctx.request_repaint();
    }

    pub(super) fn open_file_dialog(&mut self, ctx: &egui::Context) {
        let file = rfd::FileDialog::new()
            .add_filter("Video Files", &SUPPORTED_EXTENSIONS)
            .add_filter("All Files", &["*"])
            .pick_file();
        if let Some(path) = file {
            self.load_path(&path, ctx);
        }
    }

    pub(super) fn total_rotation_quarters(&self) -> u8 {
        (self.media_rotation_quarters + self.user_rotation_quarters) % 4
    }

    pub(super) fn display_video_size(&self) -> Vec2 {
        if self.total_rotation_quarters() % 2 == 1 {
            vec2(self.coded_video_size.y, self.coded_video_size.x)
        } else {
            self.coded_video_size
        }
    }

    fn sync_renderer_rotation(&self) {
        let total = self.total_rotation_quarters();
        if let Ok(mut renderer) = self.yuv_renderer.lock() {
            renderer.set_rotation_quarters(total);
        }
    }

    fn rotate_user(&mut self, clockwise: bool) {
        let step = if clockwise { 1 } else { 3 };
        self.user_rotation_quarters = (self.user_rotation_quarters + step) % 4;
        self.sync_renderer_rotation();
        let deg = (self.user_rotation_quarters as u16) * 90;
        self.show_toast(format!("Rotation {deg}°"));
    }

    pub(super) fn is_fsr_enabled(&self) -> bool {
        self.yuv_renderer
            .lock()
            .is_ok_and(|r| r.is_fsr_enabled())
    }

    pub(super) fn fsr_status(&self) -> FsrStatus {
        self.yuv_renderer
            .lock()
            .map(|r| r.fsr_status())
            .unwrap_or(FsrStatus::Off)
    }

    pub(super) fn toggle_fsr(&mut self, ctx: &egui::Context) {
        let next = !self.is_fsr_enabled();
        if let Ok(mut renderer) = self.yuv_renderer.lock() {
            renderer.set_fsr_enabled(next);
        }
        self.show_toast(if next {
            "FSR 1.0: On (EASU + RCAS)"
        } else {
            "FSR 1.0: Off"
        });
        ctx.request_repaint();
    }

    pub(super) fn effective_is_maximized(&self, ctx: &egui::Context) -> bool {
        let os_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        #[cfg(windows)]
        {
            os_max || self.win_custom_maximized
        }
        #[cfg(not(windows))]
        {
            os_max
        }
    }

    pub(super) fn toggle_maximize(&mut self, ctx: &egui::Context) {
        if self.is_fullscreen {
            return;
        }
        #[cfg(windows)]
        {
            if self.win_hwnd != 0 {
                if self.win_custom_maximized {
                    self.win_custom_maximized = false;
                    self.win_custom_max_rect = None;
                    self.win_custom_max_applied_at = None;
                    if let Some(saved) = self.win_saved_floating_rect {
                        win32_apply_window_rect(self.win_hwnd, saved, false);
                    }
                } else {
                    let os_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    if os_max {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                    } else {
                        if let Some(curr) = win32_get_window_rect(self.win_hwnd) {
                            self.win_saved_floating_rect = Some(curr);
                        }
                        if let Some(work_bounds) = win32_monitor_bounds(self.win_hwnd, false) {
                            self.win_custom_maximized = true;
                            self.win_custom_max_rect = Some(work_bounds);
                            self.win_custom_max_applied_at = Some(Instant::now());
                            win32_apply_window_rect(self.win_hwnd, work_bounds, false);
                        } else {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                        }
                    }
                }
                ctx.request_repaint();
                return;
            }
        }

        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
    }

    fn load_path(&mut self, path: &Path, ctx: &egui::Context) {
        if self.engine.is_none() && self.discovering_ffmpeg.is_some() {
            self.pending_initial_file = Some(path.to_path_buf());
            return;
        }
        let Some(tools) = self.engine.as_ref().map(|e| e.tools().clone()) else {
            self.set_error("FFmpeg is required to open videos. Install FFmpeg and click Retry.");
            return;
        };

        ensure_korean_fallback_font(ctx, &path.to_string_lossy());
        match probe_media(&tools, path) {
            Ok(info) => {
                self.clear_error();
                ensure_korean_fallback_font(ctx, &info.file_name);
                self.media_rotation_quarters = info.rotation_quarters % 4;
                self.user_rotation_quarters = 0;
                if let Ok(mut renderer) = self.yuv_renderer.lock() {
                    renderer.reset_for_media(&info);
                }
                let cw = if info.coded_width > 0 {
                    info.coded_width
                } else {
                    info.width
                };
                let ch = if info.coded_height > 0 {
                    info.coded_height
                } else {
                    info.height
                };
                self.coded_video_size = Vec2::new(cw.max(1) as f32, ch.max(1) as f32);
                self.dragging_seek = false;
                let file_name = info.file_name.clone();
                if let Some(engine) = self.engine.as_mut() {
                    engine.load(info, ctx.clone());
                }
                self.center_flash = Some((true, Instant::now()));
                self.show_toast(format!("Playing {file_name}"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                    "{file_name} — Simple Video Player"
                )));
            }
            Err(err) => {
                ensure_korean_fallback_font(ctx, &err);
                self.set_error(err);
            }
        }
    }

    pub(super) fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        #[cfg(windows)]
        if self.win_hwnd != 0 {
            if !self.is_fullscreen {
                let was_custom_max = self.win_custom_maximized;
                let was_os_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                self.restore_maximized_after_fullscreen = was_custom_max || was_os_max;
                if !was_custom_max && !was_os_max {
                    if let Some(curr) = win32_get_window_rect(self.win_hwnd) {
                        self.win_saved_floating_rect = Some(curr);
                    }
                }
                if was_os_max {
                    self.win_custom_maximized = false;
                    self.win_custom_max_rect = None;
                    self.win_custom_max_applied_at = None;
                    self.pending_enter_fullscreen = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                    ctx.request_repaint();
                    return;
                }
                if let Some(fs_bounds) = win32_monitor_bounds(self.win_hwnd, true) {
                    self.win_custom_maximized = false;
                    self.win_custom_max_rect = None;
                    self.win_custom_max_applied_at = None;
                    self.win_custom_fullscreen = true;
                    self.is_fullscreen = true;
                    win32_apply_window_rect(self.win_hwnd, fs_bounds, true);
                    ctx.request_repaint();
                    return;
                }
            } else if self.win_custom_fullscreen {
                self.pending_enter_fullscreen = false;
                self.win_custom_fullscreen = false;
                self.is_fullscreen = false;
                if self.restore_maximized_after_fullscreen {
                    self.restore_maximized_after_fullscreen = false;
                    if let Some(work_bounds) = win32_monitor_bounds(self.win_hwnd, false) {
                        self.win_custom_maximized = true;
                        self.win_custom_max_rect = Some(work_bounds);
                        self.win_custom_max_applied_at = Some(Instant::now());
                        win32_apply_window_rect(self.win_hwnd, work_bounds, false);
                    } else if let Some(saved) = self.win_saved_floating_rect {
                        win32_apply_window_rect(self.win_hwnd, saved, false);
                    }
                } else if let Some(saved) = self.win_saved_floating_rect {
                    win32_apply_window_rect(self.win_hwnd, saved, false);
                }
                ctx.request_repaint();
                return;
            }
        }

        if !self.is_fullscreen {
            let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            self.restore_maximized_after_fullscreen = is_maximized;
            if is_maximized {
                // Step 1 of 2: unmaximize first so frameless fullscreen bounds don't misalign on Windows winit.
                self.pending_enter_fullscreen = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
                ctx.request_repaint();
            } else {
                self.pending_enter_fullscreen = false;
                self.is_fullscreen = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            }
        } else {
            self.pending_enter_fullscreen = false;
            self.is_fullscreen = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            if self.restore_maximized_after_fullscreen {
                self.restore_maximized_after_fullscreen = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        }
    }

    fn sync_window_modes(&mut self, ctx: &egui::Context) {
        if self.pending_enter_fullscreen {
            let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            if !is_maximized {
                self.pending_enter_fullscreen = false;
                #[cfg(windows)]
                if self.win_hwnd != 0 {
                    if let Some(fs_bounds) = win32_monitor_bounds(self.win_hwnd, true) {
                        self.win_custom_fullscreen = true;
                        self.is_fullscreen = true;
                        win32_apply_window_rect(self.win_hwnd, fs_bounds, true);
                        ctx.request_repaint();
                        return;
                    }
                }
                self.is_fullscreen = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
            } else {
                ctx.request_repaint();
            }
            return;
        }

        #[cfg(windows)]
        if self.win_custom_fullscreen {
            self.is_fullscreen = true;
            return;
        }

        // If the user snapped or resized the window externally via Windows shortcuts (Win+Arrows),
        // release `win_custom_maximized` so floating borders and 6px edge resizing resume cleanly.
        #[cfg(windows)]
        if self.win_custom_maximized && self.win_hwnd != 0 {
            let settled = self
                .win_custom_max_applied_at
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(250));
            if settled {
                if let (Some(expected), Some(actual)) =
                    (self.win_custom_max_rect, win32_get_window_rect(self.win_hwnd))
                {
                    let drifted = (actual.left - expected.left).abs() > 8
                        || (actual.top - expected.top).abs() > 8
                        || (actual.width - expected.width).abs() > 8
                        || (actual.height - expected.height).abs() > 8;
                    if drifted {
                        self.win_custom_maximized = false;
                        self.win_custom_max_rect = None;
                        self.win_custom_max_applied_at = None;
                    }
                }
            }
        }

        if let Some(os_fs) = ctx.input(|i| i.viewport().fullscreen) {
            if os_fs != self.is_fullscreen {
                self.is_fullscreen = os_fs;
                if !os_fs && self.restore_maximized_after_fullscreen {
                    self.restore_maximized_after_fullscreen = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                }
            }
        }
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
            key_r,
            enter,
            f11,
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
                i.key_pressed(egui::Key::R),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
            )
        });

        if escape && self.is_fullscreen {
            self.toggle_fullscreen(ctx);
        }
        if enter || f11 {
            self.toggle_fullscreen(ctx);
        }
        if key_r && self.engine.as_ref().is_some_and(|e| e.media().is_some()) {
            self.rotate_user(!shift);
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

    fn run_ui_frame(&mut self, ctx: &egui::Context) {
        self.sync_window_modes(ctx);
        self.poll_ffmpeg_discovery();
        self.poll_ffmpeg_install();
        self.handle_ipc_messages(ctx);

        if self.discovering_ffmpeg.is_none() && self.engine.is_some() {
            if let Some(path) = self.pending_initial_file.take() {
                self.load_path(&path, ctx);
            }
        }

        let is_maximized = self.effective_is_maximized(ctx);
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
}

impl Drop for VideoPlayerApp {
    fn drop(&mut self) {
        if let Some(job) = &self.ffmpeg_installer {
            job.cancel.store(true, Ordering::Release);
        }
    }
}

impl eframe::App for VideoPlayerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.run_ui_frame(ctx);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(job) = &self.ffmpeg_installer {
            job.cancel.store(true, Ordering::Release);
        }
        if let Some(gl) = gl {
            if let Ok(mut renderer) = self.yuv_renderer.lock() {
                renderer.destroy(gl);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/gui/app_tests.rs"]
mod tests;
