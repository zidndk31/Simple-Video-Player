#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ffmpeg;
mod gui;
mod platform;
mod playback;

use eframe::egui;
use gui::{apply_dark_mint_theme, VideoPlayerApp};
use platform::single_instance;
#[cfg(windows)]
use platform::window::extract_win32_hwnd;
use std::path::PathBuf;

// Hint Windows hybrid GPU drivers (AMD PowerXpress / Hybrid Graphics & NVIDIA Optimus) to bind
// the OpenGL context consistently to the high-performance discrete GPU.
#[cfg(windows)]
#[no_mangle]
pub static AmdPowerXpressRequestHighPerformance: i32 = 1;

#[cfg(windows)]
#[no_mangle]
pub static NvOptimusEnablement: u32 = 0x0000_0001;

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
            .with_min_inner_size([360.0, 360.0])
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
            #[cfg(windows)]
            let win_hwnd = extract_win32_hwnd(cc);
            #[cfg(not(windows))]
            let win_hwnd = 0_isize;
            Ok(Box::new(VideoPlayerApp::new(
                initial_file,
                instance_guard,
                cc.egui_ctx.clone(),
                cc.gl.as_ref(),
                win_hwnd,
            )))
        }),
    )
}
