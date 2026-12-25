//! Dedicated FFmpeg auto-download and installation module.
//! Skips downloading immediately whenever a working `ffmpeg` + `ffprobe` installation already exists.

use super::discovery::verify_binary;
use super::{binary_file_name, configure_hidden, FfmpegTools};
use crate::platform::format::format_bytes;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Directory where one-click auto-downloaded `ffmpeg` and `ffprobe` binaries are stored.
pub fn managed_ffmpeg_bin_dir() -> Option<PathBuf> {
    managed_ffmpeg_bin_dir_from(
        std::env::consts::OS,
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn managed_ffmpeg_bin_dir_from(
    os: &str,
    local_app_data: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let base = match os {
        "windows" => local_app_data.filter(|p| !p.as_os_str().is_empty())?,
        "macos" => home
            .filter(|p| !p.as_os_str().is_empty())?
            .join("Library")
            .join("Application Support"),
        _ => xdg_data_home
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| {
                home.filter(|p| !p.as_os_str().is_empty())
                    .map(|h| h.join(".local").join("share"))
            })?,
    };
    Some(base.join("simple-video-player").join("bin"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DownloadPlan {
    /// Single archive containing both `ffmpeg` and `ffprobe`.
    SingleArchive { urls: &'static [&'static str] },
    /// Separate archives for `ffmpeg` and `ffprobe`.
    SeparateArchives {
        ffmpeg_urls: &'static [&'static str],
        ffprobe_urls: &'static [&'static str],
    },
}

fn download_plan_for(os: &str, arch: &str) -> Result<DownloadPlan, String> {
    match (os, arch) {
        ("windows", "x86_64") => Ok(DownloadPlan::SingleArchive {
            urls: &[
                "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
                "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
            ],
        }),
        ("macos", "aarch64") => Ok(DownloadPlan::SeparateArchives {
            ffmpeg_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/macos/arm64/release/ffmpeg.zip",
            ],
            ffprobe_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/macos/arm64/release/ffprobe.zip",
            ],
        }),
        ("macos", "x86_64") => Ok(DownloadPlan::SeparateArchives {
            ffmpeg_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/macos/amd64/release/ffmpeg.zip",
            ],
            ffprobe_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/macos/amd64/release/ffprobe.zip",
            ],
        }),
        ("linux", "x86_64") => Ok(DownloadPlan::SeparateArchives {
            ffmpeg_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/linux/amd64/release/ffmpeg.zip",
            ],
            ffprobe_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/linux/amd64/release/ffprobe.zip",
            ],
        }),
        ("linux", "aarch64") => Ok(DownloadPlan::SeparateArchives {
            ffmpeg_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/linux/arm64/release/ffmpeg.zip",
            ],
            ffprobe_urls: &[
                "https://ffmpeg.martin-riedl.de/redirect/latest/linux/arm64/release/ffprobe.zip",
            ],
        }),
        _ => Err(format!(
            "Automatic download is not supported on {os}/{arch}. Please install FFmpeg manually."
        )),
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Download static `ffmpeg` and `ffprobe` binaries for the current OS/architecture using OS built-in
/// tools (`curl` + `ditto`/`tar`/`unzip`), verify both executables, and install them into
/// [`managed_ffmpeg_bin_dir`].
///
/// If a working `ffmpeg` + `ffprobe` pair is already installed, downloads are skipped and the
/// existing [`FfmpegTools`] instance is returned immediately.
pub fn download_and_install_ffmpeg<F>(
    cancel: &AtomicBool,
    on_status: F,
) -> Result<FfmpegTools, String>
where
    F: FnMut(String),
{
    download_and_install_ffmpeg_with(cancel, on_status, FfmpegTools::discover)
}

fn download_and_install_ffmpeg_with<F, D>(
    cancel: &AtomicBool,
    mut on_status: F,
    mut discover: D,
) -> Result<FfmpegTools, String>
where
    F: FnMut(String),
    D: FnMut() -> Option<FfmpegTools>,
{
    if cancel.load(Ordering::Acquire) {
        return Err("Download cancelled.".to_string());
    }

    on_status("Checking existing FFmpeg installation…".to_string());
    if let Some(existing) = discover() {
        on_status("FFmpeg already installed; skipping download.".to_string());
        return Ok(existing);
    }

    let plan = download_plan_for(std::env::consts::OS, std::env::consts::ARCH)?;
    let target_dir = managed_ffmpeg_bin_dir()
        .ok_or_else(|| "Could not resolve user data directory for FFmpeg.".to_string())?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let work_dir = std::env::temp_dir().join(format!(
        "svp-ffmpeg-dl-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&work_dir)
        .map_err(|e| format!("Failed to create temporary download folder: {e}"))?;
    let _cleanup = TempDirGuard(work_dir.clone());

    let extract_dir = work_dir.join("extracted");
    std::fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed to create extraction folder: {e}"))?;

    match plan {
        DownloadPlan::SingleArchive { urls } => {
            let archive = work_dir.join("ffmpeg.zip");
            download_with_fallback(urls, &archive, "Downloading FFmpeg", cancel, &mut on_status)?;
            if cancel.load(Ordering::Acquire) {
                return Err("Download cancelled.".to_string());
            }
            on_status("Extracting FFmpeg archive…".to_string());
            extract_zip_archive(&archive, &extract_dir)?;
        }
        DownloadPlan::SeparateArchives {
            ffmpeg_urls,
            ffprobe_urls,
        } => {
            let ffmpeg_zip = work_dir.join("ffmpeg.zip");
            download_with_fallback(
                ffmpeg_urls,
                &ffmpeg_zip,
                "Downloading ffmpeg (1/2)",
                cancel,
                &mut on_status,
            )?;
            if cancel.load(Ordering::Acquire) {
                return Err("Download cancelled.".to_string());
            }

            let ffprobe_zip = work_dir.join("ffprobe.zip");
            download_with_fallback(
                ffprobe_urls,
                &ffprobe_zip,
                "Downloading ffprobe (2/2)",
                cancel,
                &mut on_status,
            )?;
            if cancel.load(Ordering::Acquire) {
                return Err("Download cancelled.".to_string());
            }

            on_status("Extracting FFmpeg binaries…".to_string());
            extract_zip_archive(&ffmpeg_zip, &extract_dir)?;
            extract_zip_archive(&ffprobe_zip, &extract_dir)?;
        }
    }

    if cancel.load(Ordering::Acquire) {
        return Err("Download cancelled.".to_string());
    }

    let ffmpeg_name = binary_file_name("ffmpeg");
    let ffprobe_name = binary_file_name("ffprobe");
    let extracted_ffmpeg = find_file_recursive(&extract_dir, &ffmpeg_name, 4)
        .ok_or_else(|| format!("Downloaded archive did not contain `{ffmpeg_name}`."))?;
    let extracted_ffprobe = find_file_recursive(&extract_dir, &ffprobe_name, 4)
        .ok_or_else(|| format!("Downloaded archive did not contain `{ffprobe_name}`."))?;

    on_status("Verifying downloaded binaries…".to_string());
    prepare_executable(&extracted_ffmpeg)?;
    prepare_executable(&extracted_ffprobe)?;

    if !verify_binary(&extracted_ffmpeg) || !verify_binary(&extracted_ffprobe) {
        return Err("Downloaded FFmpeg binaries failed verification.".to_string());
    }

    on_status("Installing FFmpeg…".to_string());
    install_binary_file(&extracted_ffmpeg, &target_dir.join(&ffmpeg_name))?;
    install_binary_file(&extracted_ffprobe, &target_dir.join(&ffprobe_name))?;

    discover().ok_or_else(|| {
        "FFmpeg was installed, but could not be initialized. Click Retry Detection.".to_string()
    })
}

fn download_with_fallback<F>(
    urls: &[&str],
    dest: &Path,
    label: &str,
    cancel: &AtomicBool,
    on_status: &mut F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    let mut last_err = "No download URLs configured.".to_string();
    for &url in urls {
        if cancel.load(Ordering::Acquire) {
            return Err("Download cancelled.".to_string());
        }
        let _ = std::fs::remove_file(dest);
        match download_file_via_curl(url, dest, label, cancel, on_status) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    return Err("Download cancelled.".to_string());
                }
                last_err = err;
            }
        }
    }
    Err(last_err)
}

fn download_file_via_curl<F>(
    url: &str,
    dest: &Path,
    label: &str,
    cancel: &AtomicBool,
    on_status: &mut F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    on_status(format!("{label}…"));
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    configure_hidden(&mut cmd);
    cmd.args([
        "-fSL",
        "--connect-timeout",
        "15",
        "--retry",
        "2",
        "--retry-delay",
        "1",
        "-o",
    ])
    .arg(dest)
    .arg(url)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start `{curl_bin}`: {e}"))?;

    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Download cancelled.".to_string());
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() && dest.is_file() {
                    let len = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                    if len > 1024 {
                        return Ok(());
                    }
                    return Err("Downloaded file was empty or incomplete.".to_string());
                }
                return Err(format!(
                    "Download failed (exit code {:?}). Check your internet connection.",
                    status.code()
                ));
            }
            Ok(None) => {
                if let Ok(meta) = std::fs::metadata(dest) {
                    let bytes = meta.len();
                    if bytes > 0 {
                        on_status(format!("{label}… {}", format_bytes(bytes)));
                    }
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Download interrupted: {e}"));
            }
        }
    }
}

fn extract_zip_archive(archive: &Path, dest_dir: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mut tar_cmd = Command::new("tar.exe");
        configure_hidden(&mut tar_cmd);
        let tar_ok = tar_cmd
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if tar_ok {
            return Ok(());
        }

        let ps_arc = archive.to_string_lossy().replace('\'', "''");
        let ps_dst = dest_dir.to_string_lossy().replace('\'', "''");
        let script = format!(
            "Expand-Archive -LiteralPath '{ps_arc}' -DestinationPath '{ps_dst}' -Force"
        );
        let mut ps_cmd = Command::new("powershell.exe");
        configure_hidden(&mut ps_cmd);
        let ps_ok = ps_cmd
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ps_ok {
            return Ok(());
        }
        Err("Failed to extract zip archive using tar.exe or PowerShell.".to_string())
    }

    #[cfg(target_os = "macos")]
    {
        let ditto_ok = Command::new("ditto")
            .args(["-x", "-k"])
            .arg(archive)
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ditto_ok {
            return Ok(());
        }

        let unzip_ok = Command::new("unzip")
            .args(["-o", "-q"])
            .arg(archive)
            .arg("-d")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if unzip_ok {
            return Ok(());
        }
        Err("Failed to extract zip archive using ditto or unzip.".to_string())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let unzip_ok = Command::new("unzip")
            .args(["-o", "-q"])
            .arg(archive)
            .arg("-d")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if unzip_ok {
            return Ok(());
        }

        let tar_ok = Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if tar_ok {
            return Ok(());
        }

        let py_ok = Command::new("python3")
            .args(["-m", "zipfile", "-e"])
            .arg(archive)
            .arg(dest_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if py_ok {
            return Ok(());
        }

        Err("Failed to extract zip archive (tried unzip, tar, and python3).".to_string())
    }
}

fn find_file_recursive(dir: &Path, target_name: &str, max_depth: usize) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_file() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
            {
                return Some(path);
            }
        } else if ft.is_dir() && max_depth > 0 {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_file_recursive(&sub, target_name, max_depth - 1) {
            return Some(found);
        }
    }
    None
}

fn prepare_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Failed to set executable permissions: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("xattr")
            .args(["-d", "com.apple.quarantine"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Atomically copy `src` into `dst` (safe across filesystem boundaries) and mark it executable.
fn install_binary_file(src: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst
        .parent()
        .ok_or_else(|| "Invalid installation destination path.".to_string())?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create FFmpeg install directory: {e}"))?;

    let tmp_name = format!(
        ".{}.tmp.{}",
        dst.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("binary"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    std::fs::copy(src, &tmp_path)
        .map_err(|e| format!("Failed to stage binary into {}: {e}", parent.display()))?;
    prepare_executable(&tmp_path)?;

    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    std::fs::rename(&tmp_path, dst).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Failed to finalize installed binary: {e}")
    })
}

#[cfg(test)]
#[path = "../../tests/ffmpeg/download_tests.rs"]
mod tests;
