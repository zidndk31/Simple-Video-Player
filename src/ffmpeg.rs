use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PCI_VENDOR_NVIDIA: u32 = 0x10DE;
const PCI_VENDOR_INTEL: u32 = 0x8086;

/// Hardware GPU adapter discovered via DXGI on Windows (ordered by dedicated VRAM descending).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAdapter {
    pub index: u32,
    pub vendor_id: u32,
    pub name: String,
    pub dedicated_vram_bytes: u64,
}

/// Ordered candidate passed to FFmpeg (`-hwaccel <backend> [-hwaccel_device <device>]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HwCandidate {
    pub backend: String,
    pub device: Option<String>,
    pub display_name: String,
}

/// Resolved paths to the `ffmpeg` and `ffprobe` binaries.
#[derive(Clone, Debug)]
pub struct FfmpegTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub version: Option<String>,
    pub hwaccels: Vec<String>,
    pub gpu_adapters: Vec<GpuAdapter>,
}

impl FfmpegTools {
    /// Locate `ffmpeg` and `ffprobe`, checking beside the executable first, then `PATH`.
    /// Runs binary verification, `-hwaccels`, and GPU discovery concurrently to minimize cold-start time.
    pub fn discover() -> Option<Self> {
        let (ffmpeg_cand, _) = candidate_binary("ffmpeg");
        let (ffprobe_cand, ffprobe_is_local) = candidate_binary("ffprobe");

        let (ffmpeg_info, ffprobe_ok, gpu_adapters) = std::thread::scope(|s| {
            let ff_job = s.spawn(|| probe_ffmpeg_info(&ffmpeg_cand));
            let probe_job = s.spawn(|| {
                if ffprobe_is_local {
                    true
                } else {
                    verify_binary(&ffprobe_cand)
                }
            });
            let adapters = probe_gpu_adapters();

            (
                ff_job.join().ok().flatten(),
                probe_job.join().unwrap_or(false),
                adapters,
            )
        });

        let (version, hwaccels) = ffmpeg_info?;
        if !ffprobe_ok {
            return None;
        }

        Some(Self {
            ffmpeg: ffmpeg_cand,
            ffprobe: ffprobe_cand,
            version,
            hwaccels,
            gpu_adapters,
        })
    }

    /// Return ordered hardware-acceleration candidates, preferring discrete GPUs over iGPUs.
    pub fn ordered_hw_candidates(&self) -> Vec<HwCandidate> {
        build_hw_candidates(&self.hwaccels, preferred_hwaccel_order(), &self.gpu_adapters)
    }

    pub fn command_ffmpeg(&self) -> Command {
        let mut cmd = Command::new(&self.ffmpeg);
        configure_hidden(&mut cmd);
        cmd
    }

    pub fn command_ffprobe(&self) -> Command {
        let mut cmd = Command::new(&self.ffprobe);
        configure_hidden(&mut cmd);
        cmd
    }
}

fn preferred_hwaccel_order() -> &'static [&'static str] {
    if cfg!(windows) {
        // Prefer discrete GPU paths first (NVIDIA CUDA, then D3D11VA/DXVA2 ordered by VRAM),
        // leaving Intel QSV as a fallback.
        &["cuda", "d3d11va", "dxva2", "qsv"]
    } else if cfg!(target_os = "macos") {
        &["videotoolbox"]
    } else {
        &["vaapi", "cuda", "qsv", "vulkan"]
    }
}

fn build_hw_candidates(
    available: &[String],
    preferred: &[&str],
    adapters: &[GpuAdapter],
) -> Vec<HwCandidate> {
    let has_vendor_info = adapters.iter().any(|a| a.vendor_id != 0);
    let has_nvidia = adapters.iter().any(|a| a.vendor_id == PCI_VENDOR_NVIDIA);
    let has_intel = adapters.iter().any(|a| a.vendor_id == PCI_VENDOR_INTEL);

    let mut candidates = Vec::new();
    for &name in preferred {
        if !available.iter().any(|a| a.eq_ignore_ascii_case(name)) {
            continue;
        }
        if has_vendor_info {
            if name.eq_ignore_ascii_case("cuda") && !has_nvidia {
                continue;
            }
            if name.eq_ignore_ascii_case("qsv") && !has_intel {
                continue;
            }
        }
        let upper = name.to_ascii_uppercase();
        if (name == "d3d11va" || name == "dxva2") && !adapters.is_empty() {
            for adapter in adapters {
                let short = short_gpu_name(&adapter.name);
                candidates.push(HwCandidate {
                    backend: name.to_string(),
                    device: Some(adapter.index.to_string()),
                    display_name: format!("{upper} · {short}"),
                });
            }
        } else {
            candidates.push(HwCandidate {
                backend: name.to_string(),
                device: None,
                display_name: upper,
            });
        }
    }
    candidates
}

fn short_gpu_name(name: &str) -> String {
    let mut s = name.trim();
    for prefix in ["NVIDIA GeForce ", "NVIDIA ", "AMD ", "Intel(R) "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    s.trim().to_string()
}

pub fn parse_hwaccels(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.to_ascii_lowercase().starts_with("hardware acceleration")
        })
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

#[cfg(windows)]
fn probe_gpu_adapters() -> Vec<GpuAdapter> {
    use std::ffi::c_void;
    use std::ptr;

    const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // IID_IDXGIFactory1: {770aae78-f26f-4dba-a829-253c83d1b387}
    const IID_IDXGI_FACTORY1: Guid = Guid {
        data1: 0x770a_ae78,
        data2: 0xf26f,
        data3: 0x4dba,
        data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
    };

    #[repr(C)]
    struct DxgiAdapterDesc1 {
        description: [u16; 128],
        vendor_id: u32,
        device_id: u32,
        sub_sys_id: u32,
        revision: u32,
        dedicated_video_memory: usize,
        dedicated_system_memory: usize,
        shared_system_memory: usize,
        adapter_luid: [u8; 8],
        flags: u32,
    }

    #[repr(C)]
    struct IDXGIFactory1 {
        vtbl: *const IDXGIFactory1Vtbl,
    }

    #[repr(C)]
    struct IDXGIFactory1Vtbl {
        // IUnknown (0..2)
        query_interface: *const c_void,
        add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut IDXGIFactory1) -> u32,
        // IDXGIObject (3..6)
        _idxgi_object: [*const c_void; 4],
        // IDXGIFactory (7..11)
        _idxgi_factory: [*const c_void; 5],
        // IDXGIFactory1 (12..13)
        enum_adapters1:
            unsafe extern "system" fn(*mut IDXGIFactory1, u32, *mut *mut IDXGIAdapter1) -> i32,
        _is_current: *const c_void,
    }

    #[repr(C)]
    struct IDXGIAdapter1 {
        vtbl: *const IDXGIAdapter1Vtbl,
    }

    #[repr(C)]
    struct IDXGIAdapter1Vtbl {
        // IUnknown (0..2)
        query_interface: *const c_void,
        add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut IDXGIAdapter1) -> u32,
        // IDXGIObject (3..6)
        _idxgi_object: [*const c_void; 4],
        // IDXGIAdapter (7..9)
        _idxgi_adapter: [*const c_void; 3],
        // IDXGIAdapter1 (10)
        get_desc1: unsafe extern "system" fn(*mut IDXGIAdapter1, *mut DxgiAdapterDesc1) -> i32,
    }

    #[link(name = "dxgi")]
    extern "system" {
        fn CreateDXGIFactory1(riid: *const Guid, pp_factory: *mut *mut IDXGIFactory1) -> i32;
    }

    let mut adapters = Vec::new();
    // Safety: COM interface layouts match Windows dxgi.h verbatim, and all pointers are released before return.
    unsafe {
        let mut factory: *mut IDXGIFactory1 = ptr::null_mut();
        if CreateDXGIFactory1(&IID_IDXGI_FACTORY1, &mut factory) < 0 || factory.is_null() {
            return adapters;
        }

        let mut index = 0_u32;
        loop {
            let mut adapter: *mut IDXGIAdapter1 = ptr::null_mut();
            let hr = ((*(*factory).vtbl).enum_adapters1)(factory, index, &mut adapter);
            if hr < 0 || adapter.is_null() {
                break;
            }

            let mut desc: DxgiAdapterDesc1 = std::mem::zeroed();
            let desc_hr = ((*(*adapter).vtbl).get_desc1)(adapter, &mut desc);
            ((*(*adapter).vtbl).release)(adapter);

            if desc_hr >= 0 && (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) == 0 {
                let len = desc
                    .description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.description.len());
                let name = String::from_utf16_lossy(&desc.description[..len]);
                adapters.push(GpuAdapter {
                    index,
                    vendor_id: desc.vendor_id,
                    name,
                    dedicated_vram_bytes: desc.dedicated_video_memory as u64,
                });
            }

            index += 1;
        }

        ((*(*factory).vtbl).release)(factory);
    }

    sort_gpu_adapters(&mut adapters);
    adapters
}

#[cfg(not(windows))]
fn probe_gpu_adapters() -> Vec<GpuAdapter> {
    Vec::new()
}

#[cfg(any(windows, test))]
fn sort_gpu_adapters(adapters: &mut [GpuAdapter]) {
    // Largest dedicated VRAM first (discrete GPUs report 4GB+, iGPUs typically 128-512MB).
    adapters.sort_by(|a, b| {
        b.dedicated_vram_bytes
            .cmp(&a.dedicated_vram_bytes)
            .then_with(|| a.index.cmp(&b.index))
    });
}

/// Resolve a candidate binary path without spawning a process yet.
/// Returns `(path, true)` if a portable binary exists next to the executable, or `(exe_name, false)` for `PATH`.
fn candidate_binary(name: &str) -> (PathBuf, bool) {
    let exe_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            let candidate = dir.join(&exe_name);
            if candidate.is_file() {
                return (candidate, true);
            }
            let bin_candidate = dir.join("bin").join(&exe_name);
            if bin_candidate.is_file() {
                return (bin_candidate, true);
            }
        }
    }

    (PathBuf::from(exe_name), false)
}

fn verify_binary(binary: &Path) -> bool {
    let mut cmd = Command::new(binary);
    cmd.arg("-version");
    configure_hidden(&mut cmd);
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Verify `ffmpeg`, extract its short version string from the startup banner, and list `-hwaccels`
/// in a single subprocess invocation (with `-version` fallback for stripped builds).
fn probe_ffmpeg_info(ffmpeg: &Path) -> Option<(Option<String>, Vec<String>)> {
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-hwaccels");
    configure_hidden(&mut cmd);
    if let Ok(output) = cmd.output() {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let version = parse_ffmpeg_short_version(&stderr)
                .or_else(|| parse_ffmpeg_short_version(&stdout));
            let hwaccels = parse_hwaccels(&stdout);
            return Some((version, hwaccels));
        }
    }

    // Fallback for custom FFmpeg builds without `-hwaccels`.
    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-version");
    configure_hidden(&mut cmd);
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let version = parse_ffmpeg_short_version(&String::from_utf8_lossy(&output.stdout));
    Some((version, Vec::new()))
}

fn parse_ffmpeg_short_version(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("ffmpeg version "))?;
    let short = line
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    (!short.is_empty()).then_some(short)
}

fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// Extracted container, video, and audio metadata for a media file.
#[derive(Clone, Debug)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub file_name: String,
    pub container: String,
    pub file_size: u64,
    pub duration: f64,
    pub bit_rate: Option<u64>,

    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    pub video_profile: Option<String>,
    pub pix_fmt: Option<String>,
    pub color_space: Option<String>,
    pub color_range: Option<String>,
    pub video_bitrate: Option<u64>,

    pub has_audio: bool,
    pub audio_codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub audio_bitrate: Option<u64>,
}

impl MediaInfo {
    /// Short resolution badge text like `4K`, `1080p`, or `720p` without heap allocation for standard tiers.
    pub fn resolution_badge(&self) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        if self.height >= 4320 || self.width >= 7680 {
            Cow::Borrowed("8K")
        } else if self.height >= 2160 || self.width >= 3840 {
            Cow::Borrowed("4K")
        } else {
            match self.height {
                1440..=2159 => Cow::Borrowed("1440p"),
                1000..=1439 => Cow::Borrowed("1080p"),
                700..=999 => Cow::Borrowed("720p"),
                480..=699 => Cow::Borrowed("480p"),
                _ => Cow::Owned(format!("{}p", self.height)),
            }
        }
    }

    /// Return native video dimensions when they fit within `max_w x max_h` (e.g. GPU max texture limit),
    /// only scaling down proportionally when the source exceeds hardware limits.
    pub fn decode_dimensions(&self, max_w: u32, max_h: u32) -> (u32, u32) {
        if self.width == 0 || self.height == 0 {
            return (640, 360);
        }
        if self.width <= max_w && self.height <= max_h {
            return (self.width, self.height);
        }
        let scale_w = max_w as f64 / self.width as f64;
        let scale_h = max_h as f64 / self.height as f64;
        let scale = scale_w.min(scale_h).min(1.0);
        let mut w = (self.width as f64 * scale).round() as u32;
        let mut h = (self.height as f64 * scale).round() as u32;
        // Ensure even dimensions when downscaling via FFmpeg scale filter
        w = (w & !1).max(2);
        h = (h & !1).max(2);
        (w, h)
    }
}

#[derive(Deserialize)]
struct FfprobeOutput {
    format: Option<FfprobeFormat>,
    streams: Option<Vec<FfprobeStream>>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    format_name: Option<String>,
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    pix_fmt: Option<String>,
    color_space: Option<String>,
    color_range: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    r_frame_rate: Option<String>,
    avg_frame_rate: Option<String>,
    bit_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u32>,
    duration: Option<String>,
}

/// Inspect a media file with `ffprobe`.
pub fn probe_media(tools: &FfmpegTools, path: &Path) -> Result<MediaInfo, String> {
    if !path.is_file() {
        return Err(format!("File not found: {}", path.display()));
    }

    let output = tools
        .command_ffprobe()
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {e}"))?;

    if !output.status.success() {
        return Err("ffprobe could not read this file. It may be corrupted or unsupported.".into());
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Failed to parse ffprobe metadata: {e}"))?;

    let streams = parsed.streams.unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"))
        .ok_or_else(|| "No video stream found in this file.".to_string())?;
    let audio = streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"));

    let format = parsed.format.as_ref();
    let duration = format
        .and_then(|f| f.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| video.duration.as_deref().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(0.0)
        .max(0.0);

    let file_size = format
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))
        .unwrap_or(0);

    let bit_rate = format
        .and_then(|f| f.bit_rate.as_deref())
        .and_then(|s| s.parse::<u64>().ok());

    let fps = video
        .avg_frame_rate
        .as_deref()
        .and_then(parse_fraction)
        .filter(|&v| v > 0.5 && v <= 240.0)
        .or_else(|| video.r_frame_rate.as_deref().and_then(parse_fraction))
        .filter(|&v| v > 0.5 && v <= 240.0)
        .unwrap_or(30.0);

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".to_string());

    let container = format
        .and_then(|f| f.format_name.as_deref())
        .map(|s| s.to_uppercase())
        .unwrap_or_else(|| "UNKNOWN".to_string());

    Ok(MediaInfo {
        path: path.to_path_buf(),
        file_name,
        container,
        file_size,
        duration,
        bit_rate,
        width: video.width.unwrap_or(0),
        height: video.height.unwrap_or(0),
        fps,
        video_codec: video
            .codec_name
            .clone()
            .unwrap_or_else(|| "unknown".into())
            .to_uppercase(),
        video_profile: video.profile.clone(),
        pix_fmt: video.pix_fmt.clone(),
        color_space: video.color_space.clone(),
        color_range: video.color_range.clone(),
        video_bitrate: video
            .bit_rate
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok()),
        has_audio: audio.is_some(),
        audio_codec: audio
            .and_then(|a| a.codec_name.clone())
            .map(|s| s.to_uppercase()),
        sample_rate: audio
            .and_then(|a| a.sample_rate.as_deref())
            .and_then(|s| s.parse::<u32>().ok()),
        channels: audio.and_then(|a| a.channels),
        audio_bitrate: audio
            .and_then(|a| a.bit_rate.as_deref())
            .and_then(|s| s.parse::<u64>().ok()),
    })
}

fn parse_fraction(s: &str) -> Option<f64> {
    if let Some((num, den)) = s.split_once('/') {
        let n = num.parse::<f64>().ok()?;
        let d = den.parse::<f64>().ok()?;
        if d > 0.0 {
            Some(n / d)
        } else {
            None
        }
    } else {
        s.parse::<f64>().ok()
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

/// Format seconds as `MM:SS` or `H:MM:SS`.
pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Format bytes into a readable string (`KB`, `MB`, `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Format bits-per-second as `kbps` or `Mbps`.
pub fn format_bitrate(bps: u64) -> String {
    if bps >= 1_000_000 {
        format!("{:.2} Mbps", bps as f64 / 1_000_000.0)
    } else {
        format!("{:.0} kbps", bps as f64 / 1_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_fraction() {
        assert_eq!(parse_fraction("30000/1001").map(|v| (v * 100.0).round()), Some(2997.0));
        assert_eq!(parse_fraction("24/1"), Some(24.0));
        assert_eq!(parse_fraction("60"), Some(60.0));
        assert_eq!(parse_fraction("30/0"), None);
    }

    #[test]
    fn test_build_atempo_filter() {
        assert_eq!(build_atempo_filter(1.0), "atempo=1.0000");
        assert_eq!(build_atempo_filter(1.5), "atempo=1.5000");
        assert_eq!(build_atempo_filter(0.25), "atempo=0.5,atempo=0.5000");
        assert_eq!(build_atempo_filter(3.0), "atempo=2.0,atempo=1.5000");
    }

    #[test]
    fn test_format_helpers() {
        assert_eq!(format_time(0.0), "00:00");
        assert_eq!(format_time(75.4), "01:15");
        assert_eq!(format_time(3661.0), "1:01:01");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bitrate(256_000), "256 kbps");
        assert_eq!(format_bitrate(4_500_000), "4.50 Mbps");
    }

    #[test]
    fn test_decode_dimensions_preserves_aspect_and_even() {
        let info = MediaInfo {
            path: PathBuf::from("test.mp4"),
            file_name: "test.mp4".into(),
            container: "MP4".into(),
            file_size: 0,
            duration: 10.0,
            bit_rate: None,
            width: 1920,
            height: 1080,
            fps: 30.0,
            video_codec: "H264".into(),
            video_profile: None,
            pix_fmt: None,
            color_space: None,
            color_range: None,
            video_bitrate: None,
            has_audio: true,
            audio_codec: Some("AAC".into()),
            sample_rate: Some(48000),
            channels: Some(2),
            audio_bitrate: None,
        };
        assert_eq!(info.decode_dimensions(1280, 720), (1280, 720));
        assert_eq!(info.decode_dimensions(640, 360), (640, 360));
        assert_eq!(info.decode_dimensions(2560, 1440), (1920, 1080));
        assert_eq!(info.resolution_badge(), "1080p");
    }

    #[test]
    fn test_ffmpeg_probe_and_decode_sample_mp4() {
        let Some(tools) = FfmpegTools::discover() else {
            return;
        };
        let sample = std::env::temp_dir().join("simple_video_player_test.mp4");

        // Generate a 1-second 320x180 24fps H.264 + AAC test MP4
        let status = tools
            .command_ffmpeg()
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=320x180:rate=24",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&sample)
            .status()
            .expect("ffmpeg failed to generate test mp4");
        assert!(status.success());

        let info = probe_media(&tools, &sample).expect("probe_media failed");
        assert_eq!(info.width, 320);
        assert_eq!(info.height, 180);
        assert_eq!(info.video_codec, "H264");
        assert!(info.has_audio);
        assert_eq!(info.audio_codec.as_deref(), Some("AAC"));
        assert!(info.duration > 0.8 && info.duration < 1.3);

        // Verify raw RGBA frame extraction matches expected size
        let out = tools
            .command_ffmpeg()
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&sample)
            .args(["-frames:v", "1", "-an", "-vf", "scale=160:90:flags=bilinear", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .output()
            .expect("ffmpeg raw frame decode failed");
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 160 * 90 * 4);

        // Verify audio PCM extraction with atempo speed filter
        let audio = tools
            .command_ffmpeg()
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&sample)
            .args(["-vn", "-af", &build_atempo_filter(1.5), "-f", "s16le", "-ac", "2", "-ar", "48000", "-"])
            .output()
            .expect("ffmpeg audio decode failed");
        assert!(audio.status.success());
        assert!(audio.stdout.len() > 10_000);

        let _ = std::fs::remove_file(&sample);
    }

    #[test]
    fn test_parse_and_order_hw_candidates_prefers_discrete_gpu_and_filters_vendors() {
        let sample = "\
Hardware acceleration methods:
vdpau
cuda
dxva2
d3d11va
qsv

";
        let parsed = parse_hwaccels(sample);
        assert_eq!(parsed, vec!["vdpau", "cuda", "dxva2", "d3d11va", "qsv"]);

        // All-AMD system (0x1002): CUDA and QSV are skipped completely; dGPU (16 GB) comes first.
        let mut amd_adapters = vec![
            GpuAdapter {
                index: 0,
                vendor_id: 0x1002,
                name: "AMD Radeon(TM) Graphics".into(),
                dedicated_vram_bytes: 512 * 1024 * 1024,
            },
            GpuAdapter {
                index: 1,
                vendor_id: 0x1002,
                name: "AMD Radeon RX 9070 XT".into(),
                dedicated_vram_bytes: 16 * 1024 * 1024 * 1024,
            },
        ];
        sort_gpu_adapters(&mut amd_adapters);
        assert_eq!(amd_adapters[0].index, 1);

        let amd_candidates =
            build_hw_candidates(&parsed, &["cuda", "d3d11va", "dxva2", "qsv"], &amd_adapters);
        assert_eq!(amd_candidates.len(), 4);
        assert_eq!(amd_candidates[0].backend, "d3d11va");
        assert_eq!(amd_candidates[0].device.as_deref(), Some("1"));
        assert_eq!(amd_candidates[0].display_name, "D3D11VA · Radeon RX 9070 XT");
        assert_eq!(amd_candidates[1].backend, "d3d11va");
        assert_eq!(amd_candidates[1].device.as_deref(), Some("0"));
        assert_eq!(amd_candidates[2].backend, "dxva2");
        assert_eq!(amd_candidates[2].device.as_deref(), Some("1"));
        assert_eq!(amd_candidates[3].backend, "dxva2");
        assert_eq!(amd_candidates[3].device.as_deref(), Some("0"));

        // Hybrid NVIDIA (0x10DE) + Intel (0x8086) system: CUDA and QSV are both retained.
        let hybrid_adapters = vec![
            GpuAdapter {
                index: 1,
                vendor_id: PCI_VENDOR_NVIDIA,
                name: "NVIDIA GeForce RTX 4070".into(),
                dedicated_vram_bytes: 12 * 1024 * 1024 * 1024,
            },
            GpuAdapter {
                index: 0,
                vendor_id: PCI_VENDOR_INTEL,
                name: "Intel(R) UHD Graphics".into(),
                dedicated_vram_bytes: 128 * 1024 * 1024,
            },
        ];
        let hybrid_candidates = build_hw_candidates(
            &parsed,
            &["cuda", "d3d11va", "dxva2", "qsv"],
            &hybrid_adapters,
        );
        assert_eq!(hybrid_candidates[0].backend, "cuda");
        assert_eq!(hybrid_candidates.last().map(|c| c.backend.as_str()), Some("qsv"));
    }
}
