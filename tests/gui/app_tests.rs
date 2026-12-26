use super::viewport::{fit_aspect_rect, snap_rect_to_pixels};
use super::*;
use crate::platform::single_instance;
use eframe::egui::{pos2, Rect};

#[test]
fn test_fit_aspect_rect_and_pixel_snap_portrait_and_zero_bounds() {
    // Portrait monitor (e.g. 1080x1920 at 150% DPI -> 720.0 x 1280.0 logical points)
    let portrait_bounds = Rect::from_min_max(pos2(0.0, 0.0), pos2(720.0, 1280.0));

    // 16:9 landscape video (3840x2160) on portrait monitor: letterboxed cleanly inside bounds
    let fitted_land = fit_aspect_rect(portrait_bounds, vec2(3840.0, 2160.0));
    assert!((fitted_land.width() - 720.0).abs() < 1e-3);
    assert!((fitted_land.height() - 405.0).abs() < 1e-3);

    let snapped = snap_rect_to_pixels(fitted_land, portrait_bounds, 1.5);
    assert!(portrait_bounds.contains_rect(snapped));
    // Physical pixel edges at 1.5x DPI must be exact integers
    assert!(((snapped.min.y * 1.5).round() - snapped.min.y * 1.5).abs() < 1e-4);
    assert!(((snapped.max.y * 1.5).round() - snapped.max.y * 1.5).abs() < 1e-4);

    // 9:16 rotated smartphone video (1080x1920) fills portrait fullscreen edge-to-edge
    let fitted_port = fit_aspect_rect(portrait_bounds, vec2(1080.0, 1920.0));
    assert!((fitted_port.width() - 720.0).abs() < 1e-3);
    assert!((fitted_port.height() - 1280.0).abs() < 1e-3);

    // Zero/negative transient bounds during minimize or monitor switch never produce NaN or negative rects
    let collapsed = Rect::from_min_max(pos2(10.0, 10.0), pos2(6.0, 8.0));
    let safe = fit_aspect_rect(collapsed, vec2(1920.0, 1080.0));
    assert_eq!(safe.width(), 0.0);
    assert_eq!(safe.height(), 0.0);
}

#[test]
fn test_embedded_app_icon_and_supported_extensions_integrity() {
    let icon = crate::load_app_icon();
    assert_eq!((icon.width, icon.height), (64, 64));
    assert_eq!(icon.rgba.len(), 64 * 64 * 4);
    assert!(
        icon.rgba.chunks_exact(4).any(|px| px[3] > 0),
        "embedded 64x64 RGBA icon must contain visible non-transparent pixels"
    );

    for ext in ["mp4", "mkv", "mov", "avi", "webm", "m4v"] {
        assert!(
            SUPPORTED_EXTENSIONS.contains(&ext),
            "SUPPORTED_EXTENSIONS missing `{ext}`"
        );
    }
}

#[test]
fn test_fit_aspect_and_pixel_snap_across_fractional_dpi_scales_and_non_finite_inputs() {
    let bounds = Rect::from_min_max(pos2(7.0, 51.0), pos2(913.0, 629.0));
    for &dpi in &[1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        for media in [vec2(3840.0, 2160.0), vec2(1080.0, 1920.0), vec2(853.0, 480.0)] {
            let fitted = fit_aspect_rect(bounds, media);
            let snapped = snap_rect_to_pixels(fitted, bounds, dpi);
            assert!(snapped.width() > 0.0 && snapped.height() > 0.0);
            assert!(
                snapped.min.x >= bounds.min.x - 1e-4
                    && snapped.min.y >= bounds.min.y - 1e-4
                    && snapped.max.x <= bounds.max.x + 1e-4
                    && snapped.max.y <= bounds.max.y + 1e-4,
                "snapped rect {snapped:?} escaped bounds {bounds:?} at DPI {dpi}"
            );
        }
    }

    // Non-finite or zero media / DPI inputs must never yield NaN or negative rects
    let nan_fit = fit_aspect_rect(bounds, vec2(f32::NAN, 1080.0));
    assert_eq!(nan_fit, bounds);
    let nan_dpi = snap_rect_to_pixels(bounds, bounds, f32::NAN);
    assert!(nan_dpi.width().is_finite() && nan_dpi.height().is_finite());
    let zero_snap = snap_rect_to_pixels(
        Rect::from_min_size(pos2(5.0, 5.0), Vec2::ZERO),
        bounds,
        1.5,
    );
    assert_eq!(zero_snap.size(), Vec2::ZERO);
}

#[test]
fn test_keyboard_shortcuts_stay_synchronized_across_readme_and_ui() {
    let readme = include_str!("../../README.md");
    let info_panel_src = include_str!("../../src/gui/info_panel.rs");

    // All documented shortcuts in AGENTS.md / README.md / Info Panel must stay in sync.
    for token in ["Space", "←", "→", "↑", "↓", "M", "R", "Enter", "F11", "Esc"] {
        assert!(
            readme.contains(token),
            "README.md shortcut table is missing `{token}`"
        );
        assert!(
            info_panel_src.contains(token),
            "src/gui/info_panel.rs Info Panel Shortcuts section is missing `{token}`"
        );
    }
}

fn make_raw_input(screen_size: Vec2, events: Vec<egui::Event>) -> egui::RawInput {
    let shift_held = events.iter().any(|ev| {
        matches!(
            ev,
            egui::Event::Key {
                modifiers,
                pressed: true,
                ..
            } if modifiers.shift
        )
    });
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), screen_size)),
        modifiers: egui::Modifiers {
            shift: shift_held,
            ..egui::Modifiers::NONE
        },
        events,
        ..Default::default()
    }
}

fn key_press_event(key: egui::Key, shift: bool) -> egui::Event {
    let modifiers = egui::Modifiers {
        shift,
        ..egui::Modifiers::NONE
    };
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn test_headless_app_rotation_shortcuts_two_step_fullscreen_and_ui_invariants() {
    let ctx = egui::Context::default();
    apply_dark_mint_theme(&ctx);
    let guard = single_instance::tests::acquire_isolated_for_test("headless_ui");
    let mut app = VideoPlayerApp::new(None, guard, ctx.clone(), None, 0_isize);

    // Wait for background FFmpeg discovery thread to finish (or time out cleanly if missing).
    let start = Instant::now();
    while app.discovering_ffmpeg.is_some() && start.elapsed() < std::time::Duration::from_secs(3)
    {
        let _ = ctx.run(make_raw_input(vec2(1120.0, 700.0), Vec::new()), |c| {
            app.run_ui_frame(c);
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // 1. Narrow portrait minimum window size (360x360) with Info Panel open must render cleanly without panics.
    app.show_info = true;
    let _ = ctx.run(make_raw_input(vec2(360.0, 360.0), Vec::new()), |c| {
        app.run_ui_frame(c);
    });
    app.show_info = false;

    // 2. Floating window edge hover (top-left corner) must set NW resize cursor; fullscreen must not.
    let hover_corner = make_raw_input(
        vec2(1120.0, 700.0),
        vec![egui::Event::PointerMoved(pos2(2.0, 2.0))],
    );
    let corner_out = ctx.run(hover_corner, |c| app.run_ui_frame(c));
    assert_eq!(
        corner_out.platform_output.cursor_icon,
        egui::CursorIcon::ResizeNorthWest
    );

    // 3. Maximized -> Fullscreen MUST use the 2-step unmaximize transition so frameless bounds never misalign.
    let mut max_f11_input =
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::F11, false)]);
    max_f11_input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .maximized = Some(true);
    let _ = ctx.run(max_f11_input, |c| app.run_ui_frame(c));
    assert!(
        app.pending_enter_fullscreen && !app.is_fullscreen,
        "step 1 from maximized state must unmaximize first and set pending_enter_fullscreen"
    );
    assert!(app.restore_maximized_after_fullscreen);

    // Step 2: once OS reports maximized=false, sync_window_modes enters fullscreen automatically.
    let mut unmax_input = make_raw_input(vec2(1120.0, 700.0), Vec::new());
    unmax_input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .maximized = Some(false);
    let _ = ctx.run(unmax_input, |c| app.run_ui_frame(c));
    assert!(app.is_fullscreen && !app.pending_enter_fullscreen);

    // Pressing Esc exits fullscreen; pressing Esc again while windowed must NOT re-enter fullscreen.
    let mut esc_input =
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::Escape, false)]);
    esc_input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .fullscreen = Some(true);
    let _ = ctx.run(esc_input, |c| app.run_ui_frame(c));
    assert!(!app.is_fullscreen);

    let mut esc_again =
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::Escape, false)]);
    esc_again
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .fullscreen = Some(false);
    let _ = ctx.run(esc_again, |c| app.run_ui_frame(c));
    assert!(!app.is_fullscreen);

    #[cfg(windows)]
    {
        // Windows DWM-safe custom fullscreen invariant: OS reports fullscreen=false,
        // so sync_window_modes MUST early-return and keep is_fullscreen=true.
        app.win_custom_fullscreen = true;
        app.is_fullscreen = true;
        let mut os_non_fs = make_raw_input(vec2(1080.0, 1921.0), Vec::new());
        os_non_fs
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .fullscreen = Some(false);
        let _ = ctx.run(os_non_fs, |c| app.run_ui_frame(c));
        assert!(app.is_fullscreen);
        app.win_custom_fullscreen = false;
        app.is_fullscreen = false;
    }

    // 4. If FFmpeg is available, load a rotated portrait MP4 and verify shortcuts + viewport click ban.
    let Some(tools) = FfmpegTools::discover() else {
        return;
    };
    let pid = std::process::id();
    let raw_mp4 = std::env::temp_dir().join(format!("svp_ui_raw_{pid}.mp4"));
    let rot_mp4 = std::env::temp_dir().join(format!("svp_ui_rot_{pid}.mp4"));

    let s1 = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=160x90:rate=15",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&raw_mp4)
        .status()
        .unwrap();
    assert!(s1.success());

    let s2 = tools
        .command_ffmpeg()
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-display_rotation:v:0",
            "-90",
            "-i",
        ])
        .arg(&raw_mp4)
        .args(["-c", "copy"])
        .arg(&rot_mp4)
        .status()
        .unwrap();
    let _ = std::fs::remove_file(&raw_mp4);
    assert!(s2.success());

    app.load_path(&rot_mp4, &ctx);
    assert_eq!(app.coded_video_size, vec2(160.0, 90.0));
    assert_eq!(app.media_rotation_quarters, 1);
    assert_eq!(app.user_rotation_quarters, 0);
    assert_eq!(app.display_video_size(), vec2(90.0, 160.0));

    // `R` rotates +90° CW -> total 180° (2 quarters) -> display swaps to 160x90
    let _ = ctx.run(
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::R, false)]),
        |c| app.run_ui_frame(c),
    );
    assert_eq!(app.user_rotation_quarters, 1);
    assert_eq!(app.total_rotation_quarters(), 2);
    assert_eq!(app.display_video_size(), vec2(160.0, 90.0));

    // `Shift + R` rotates -90° CCW -> back to user=0, total=1 -> display 90x160
    let _ = ctx.run(
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::R, true)]),
        |c| app.run_ui_frame(c),
    );
    assert_eq!(app.user_rotation_quarters, 0);
    assert_eq!(app.display_video_size(), vec2(90.0, 160.0));

    // Volume Up / Mute (`M`) / Space pause shortcuts
    let vol_before = app.engine.as_ref().unwrap().volume();
    let _ = ctx.run(
        make_raw_input(
            vec2(1120.0, 700.0),
            vec![key_press_event(egui::Key::ArrowUp, false)],
        ),
        |c| app.run_ui_frame(c),
    );
    assert!(app.engine.as_ref().unwrap().volume() > vol_before);

    let _ = ctx.run(
        make_raw_input(vec2(1120.0, 700.0), vec![key_press_event(egui::Key::M, false)]),
        |c| app.run_ui_frame(c),
    );
    assert!(app.engine.as_ref().unwrap().is_muted());

    // UI Ban Invariant (AGENTS.md §6): clicking or double-clicking the video viewport
    // MUST NOT pause playback or toggle fullscreen!
    assert!(app.engine.as_ref().unwrap().is_playing());
    assert!(!app.is_fullscreen);
    let center_pt = pos2(560.0, 340.0);
    for _ in 0..2 {
        let click_events = vec![
            egui::Event::PointerMoved(center_pt),
            egui::Event::PointerButton {
                pos: center_pt,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: center_pt,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];
        let _ = ctx.run(make_raw_input(vec2(1120.0, 700.0), click_events), |c| {
            app.run_ui_frame(c);
        });
    }
    assert!(
        app.engine.as_ref().unwrap().is_playing(),
        "clicking/double-clicking the video viewport must NOT toggle play/pause"
    );
    assert!(
        !app.is_fullscreen,
        "clicking/double-clicking the video viewport must NOT toggle fullscreen"
    );

    // Space shortcut toggles play -> pause cleanly
    let _ = ctx.run(
        make_raw_input(
            vec2(1120.0, 700.0),
            vec![key_press_event(egui::Key::Space, false)],
        ),
        |c| app.run_ui_frame(c),
    );
    assert!(!app.engine.as_ref().unwrap().is_playing());

    drop(app);
    let _ = std::fs::remove_file(&rot_mp4);
}

#[test]
fn test_ffmpeg_missing_and_auto_install_ui_lifecycle() {
    let ctx = egui::Context::default();
    apply_dark_mint_theme(&ctx);
    let guard = single_instance::tests::acquire_isolated_for_test("ffmpeg_install_ui");
    let mut app = VideoPlayerApp::new(None, guard, ctx.clone(), None, 0_isize);

    // Force FFmpeg-missing state deterministically (even on hosts with FFmpeg installed).
    app.discovering_ffmpeg = None;
    app.engine = None;

    // 1. Missing state renders cleanly at both desktop and minimum 360x360 sizes.
    for size in [vec2(1120.0, 700.0), vec2(360.0, 360.0)] {
        let _ = ctx.run(make_raw_input(size, Vec::new()), |c| {
            app.run_ui_frame(c);
        });
    }

    // 2. Active install job renders progress bar and cancel button cleanly without panics.
    let state = Arc::new(Mutex::new(FfmpegInstallState {
        status: "Downloading ffmpeg (1/2)… 12.4 MB".to_string(),
        result: None,
    }));
    let cancel = Arc::new(AtomicBool::new(false));
    app.ffmpeg_installer = Some(FfmpegInstallJob {
        state: Arc::clone(&state),
        cancel: Arc::clone(&cancel),
        started_at: Instant::now(),
    });

    for size in [vec2(1120.0, 700.0), vec2(360.0, 360.0)] {
        let _ = ctx.run(make_raw_input(size, Vec::new()), |c| {
            app.run_ui_frame(c);
        });
    }

    // Cancel helper must set the atomic cancel flag and update status text.
    app.cancel_ffmpeg_download(&ctx);
    assert!(cancel.load(Ordering::Acquire));

    // 3. Error outcome surfaces error message and clears active installer job.
    state.lock().unwrap().result = Some(Err("Download cancelled.".to_string()));
    let _ = ctx.run(make_raw_input(vec2(1120.0, 700.0), Vec::new()), |c| {
        app.run_ui_frame(c);
    });
    assert!(app.ffmpeg_installer.is_none());
    assert_eq!(app.error_message.as_deref(), Some("Download cancelled."));
    assert!(app.engine.is_none());

    // 4. Success outcome activates PlayerEngine immediately and clears previous error message.
    let ok_state = Arc::new(Mutex::new(FfmpegInstallState {
        status: "Installing FFmpeg…".to_string(),
        result: Some(Ok(FfmpegTools {
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            version: Some("ffmpeg version test".to_string()),
            hwaccels: Vec::new(),
            gpu_adapters: Vec::new(),
        })),
    }));
    app.ffmpeg_installer = Some(FfmpegInstallJob {
        state: ok_state,
        cancel: Arc::new(AtomicBool::new(false)),
        started_at: Instant::now(),
    });
    let _ = ctx.run(make_raw_input(vec2(1120.0, 700.0), Vec::new()), |c| {
        app.run_ui_frame(c);
    });
    assert!(app.ffmpeg_installer.is_none());
    assert!(app.engine.is_some());
    assert!(app.error_message.is_none());

    // 5. FSR 1.0 toggle updates renderer state, emits toast, and renders cleanly across window sizes.
    assert!(!app.is_fsr_enabled());
    assert_eq!(app.fsr_status(), FsrStatus::Off);

    app.toggle_fsr(&ctx);
    assert!(app.is_fsr_enabled());
    assert_eq!(app.fsr_status(), FsrStatus::Ready);
    assert!(app
        .toast_text
        .as_ref()
        .is_some_and(|(msg, _)| msg.contains("FSR 1.0: On")));

    app.show_info = true;
    for size in [vec2(1120.0, 700.0), vec2(360.0, 360.0)] {
        let _ = ctx.run(make_raw_input(size, Vec::new()), |c| {
            app.run_ui_frame(c);
        });
    }

    app.toggle_fsr(&ctx);
    assert!(!app.is_fsr_enabled());
    assert_eq!(app.fsr_status(), FsrStatus::Off);
    assert!(app
        .toast_text
        .as_ref()
        .is_some_and(|(msg, _)| msg.contains("FSR 1.0: Off")));

    // 6. Bottom bar `프레임보간` toggle branches per OS (Windows: AFMF 2.1, macOS/Linux: OpenGL Linear).
    assert!(!app.frame_interpolation_enabled);
    assert_eq!(app.frame_interpolation_info_label(), "Off");

    app.toggle_frame_interpolation(&ctx);
    assert!(app.frame_interpolation_enabled);
    #[cfg(windows)]
    {
        assert_eq!(app.frame_interpolation_info_label(), "AMD AFMF 2.1 (Driver)");
        assert!(!app.yuv_renderer.lock().unwrap().is_frame_blend_enabled());
        assert!(app
            .toast_text
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("AFMF 2.1")));
    }
    #[cfg(not(windows))]
    {
        assert_eq!(app.frame_interpolation_info_label(), "OpenGL Linear Blend");
        assert!(app.yuv_renderer.lock().unwrap().is_frame_blend_enabled());
        assert!(app
            .toast_text
            .as_ref()
            .is_some_and(|(msg, _)| msg.contains("OpenGL Linear")));
    }

    for size in [vec2(1120.0, 700.0), vec2(560.0, 500.0), vec2(360.0, 360.0)] {
        let _ = ctx.run(make_raw_input(size, Vec::new()), |c| {
            app.run_ui_frame(c);
        });
    }

    app.toggle_frame_interpolation(&ctx);
    assert!(!app.frame_interpolation_enabled);
    assert_eq!(app.frame_interpolation_info_label(), "Off");
    assert!(!app.yuv_renderer.lock().unwrap().is_frame_blend_enabled());
}
