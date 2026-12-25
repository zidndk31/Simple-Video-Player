use super::download::managed_ffmpeg_bin_dir;
use super::{binary_file_name, configure_hidden};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) const PCI_VENDOR_NVIDIA: u32 = 0x10DE;
pub(super) const PCI_VENDOR_INTEL: u32 = 0x8086;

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
    /// Locate `ffmpeg` and `ffprobe`, checking beside the executable first, then the app-managed
    /// auto-download directory, then `PATH`.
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

pub(super) fn build_hw_candidates(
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

pub(super) fn short_gpu_name(name: &str) -> String {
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
pub(super) fn sort_gpu_adapters(adapters: &mut [GpuAdapter]) {
    // Largest dedicated VRAM first (discrete GPUs report 4GB+, iGPUs typically 128-512MB).
    adapters.sort_by(|a, b| {
        b.dedicated_vram_bytes
            .cmp(&a.dedicated_vram_bytes)
            .then_with(|| a.index.cmp(&b.index))
    });
}

/// Resolve a candidate binary path without spawning a process yet.
/// Lookup order: beside executable (`.` or `bin/`) → app-managed auto-download dir → `PATH` (with macOS Homebrew/MacPorts fallback).
/// Returns `(path, true)` if a portable binary exists beside the executable, or `(path_or_name, false)` otherwise.
fn candidate_binary(name: &str) -> (PathBuf, bool) {
    let exe_name = binary_file_name(name);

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

    if let Some(managed_dir) = managed_ffmpeg_bin_dir() {
        let managed = managed_dir.join(&exe_name);
        if managed.is_file() {
            return (managed, false);
        }
    }

    #[cfg(target_os = "macos")]
    if !binary_exists_on_path(&exe_name) {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"] {
            let candidate = Path::new(dir).join(&exe_name);
            if candidate.is_file() {
                return (candidate, false);
            }
        }
    }

    (PathBuf::from(exe_name), false)
}

#[cfg(target_os = "macos")]
fn binary_exists_on_path(exe_name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| dir.join(exe_name).is_file())
    })
}

pub(super) fn verify_binary(binary: &Path) -> bool {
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

pub(super) fn parse_ffmpeg_short_version(text: &str) -> Option<String> {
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
