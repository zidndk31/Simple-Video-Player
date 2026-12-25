//! FFmpeg integration domain: discovery/GPU enumeration, auto-download, media probing, and MP4 `moov` parsing.

mod discovery;
mod download;
mod mp4_moov;
mod probe;

pub use discovery::{FfmpegTools, HwCandidate};
pub use download::download_and_install_ffmpeg;
pub use probe::{probe_media, MediaInfo};

use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

pub(crate) fn binary_file_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Build an FFmpeg `atempo` filter chain for arbitrary playback speed (since each filter accepts 0.5..=2.0).
pub fn build_atempo_filter(speed: f64) -> String {
    let mut remaining = speed.clamp(0.25, 4.0);
    let mut filters = Vec::new();
    while remaining > 2.0 {
        filters.push("atempo=2.0".to_string());
        remaining /= 2.0;
    }
    while remaining < 0.5 {
        filters.push("atempo=0.5".to_string());
        remaining /= 0.5;
    }
    filters.push(format!("atempo={remaining:.4}"));
    filters.join(",")
}

#[cfg(test)]
#[path = "../../tests/ffmpeg/ffmpeg_tests.rs"]
mod tests;
