use super::clock::{acquire_frame_buffer, yuv420p_frame_len, FramePool, SharedClock, VideoFrame};
use super::engine::{reap_child_slot, register_child, ChildSlot, HwProbeCache};
use crate::ffmpeg::{build_atempo_filter, FfmpegTools, HwCandidate};
use rodio::{buffer::SamplesBuffer, Sink};
use std::io::{BufRead, BufReader, Read};
use std::process::Stdio;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const AUDIO_SAMPLE_RATE: u32 = 48_000;
const AUDIO_CHANNELS: u16 = 2;
const AUDIO_CHUNK_FRAMES: usize = 2_048; // ~42.7 ms per chunk

pub(super) fn build_video_filter(
    width: u32,
    height: u32,
    needs_scale: bool,
    target_fps: f64,
) -> String {
    // Place `format=yuv420p` before `fps=` so hardware-decoded GPU surfaces (D3D11VA/DXVA2/CUDA/QSV)
    // are immediately downloaded to system RAM and returned to the decoder surface pool instead of
    // being retained in `vf_fps`'s sliding frame buffer (which otherwise stalls after frame 1).
    if needs_scale {
        format!("scale={width}:{height}:flags=bilinear,format=yuv420p,fps={target_fps:.6}")
    } else {
        format!("format=yuv420p,fps={target_fps:.6}")
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_video_ffmpeg(
    tools: &FfmpegTools,
    path: &std::path::Path,
    start_pos: f64,
    fast_keyframe: bool,
    width: u32,
    height: u32,
    needs_scale: bool,
    target_fps: f64,
    candidate: Option<&HwCandidate>,
) -> std::io::Result<std::process::Child> {
    let vf = build_video_filter(width, height, needs_scale, target_fps);
    let mut cmd = tools.command_ffmpeg();
    let pipe_stderr = candidate.is_some();
    cmd.args([
        "-hide_banner",
        "-loglevel",
        if pipe_stderr { "warning" } else { "error" },
    ]);
    if let Some(hw) = candidate {
        cmd.args(["-hwaccel", &hw.backend]);
        if let Some(dev) = &hw.device {
            cmd.args(["-hwaccel_device", dev]);
        }
    }
    if fast_keyframe {
        // Add +2ms past the keyframe's PTS so FFmpeg's backward index seek lands directly on
        // this exact I-frame without decoding dozens/hundreds of preceding GOP frames.
        let seek_arg = if start_pos <= 0.001 {
            "0".to_string()
        } else {
            format!("{:.6}", start_pos + 0.002)
        };
        cmd.args(["-noaccurate_seek", "-ss", &seek_arg]);
    } else {
        cmd.args(["-ss", &format!("{start_pos:.6}")]);
    }
    cmd.args(["-noautorotate", "-i"])
        .arg(path)
        .args([
            "-an",
            "-sn",
            "-dn",
            "-vf",
            &vf,
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if pipe_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
}

pub fn stderr_indicates_hw_fallback(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("device creation failed")
        || lower.contains("no device available")
        || lower.contains("hardware device setup failed")
        || lower.contains("failed setup for format")
        || lower.contains("falling back to software")
        || lower.contains("auto hwaccel disabled")
        || lower.contains("hwaccel initialisation returned error")
        || lower.contains("cannot load libcuda")
        || lower.contains("cannot load nvcuda")
}

fn spawn_stderr_monitor(
    stderr: std::process::ChildStderr,
) -> (Arc<AtomicBool>, Arc<Mutex<Option<String>>>, JoinHandle<()>) {
    let hw_failed = Arc::new(AtomicBool::new(false));
    let first_err = Arc::new(Mutex::new(None));
    let hw_failed_cl = Arc::clone(&hw_failed);
    let first_err_cl = Arc::clone(&first_err);

    let handle = thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if stderr_indicates_hw_fallback(trimmed) {
                hw_failed_cl.store(true, Ordering::Relaxed);
                if let Ok(mut slot) = first_err_cl.lock() {
                    let replace = slot
                        .as_deref()
                        .is_none_or(|existing: &str| existing.to_ascii_lowercase().contains("warning:"));
                    if replace {
                        *slot = Some(trimmed.to_string());
                    }
                }
            } else {
                let is_warning = trimmed.to_ascii_lowercase().contains("warning:");
                if let Ok(mut slot) = first_err_cl.lock() {
                    let should_store = match slot.as_deref() {
                        None => true,
                        Some(existing) => {
                            !is_warning && existing.to_ascii_lowercase().contains("warning:")
                        }
                    };
                    if should_store {
                        *slot = Some(trimmed.to_string());
                    }
                }
            }
        }
    });

    (hw_failed, first_err, handle)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_video_decoder(
    tools: FfmpegTools,
    path: std::path::PathBuf,
    start_pos: f64,
    fast_keyframe: bool,
    width: u32,
    height: u32,
    needs_scale: bool,
    target_fps: f64,
    hw_accel: bool,
    audio_drives_clock: bool,
    hw_cache: Arc<Mutex<HwProbeCache>>,
    hw_backend: Arc<Mutex<Option<String>>>,
    hw_error: Arc<Mutex<Option<String>>>,
    hw_status_toast: Arc<Mutex<Option<String>>>,
    cancel: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    video_child: ChildSlot,
    clock: Arc<Mutex<SharedClock>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    frame_pool: FramePool,
    ctx: egui::Context,
) {
    let cached_probe = hw_cache
        .lock()
        .ok()
        .map(|c| c.clone())
        .unwrap_or(HwProbeCache::Unprobed);

    let (candidates, is_fresh_probe): (Vec<Option<HwCandidate>>, bool) = if !hw_accel {
        (vec![None], false)
    } else {
        match cached_probe {
            HwProbeCache::Resolved(Some(hw)) => (vec![Some(hw), None], false),
            HwProbeCache::Resolved(None) => (vec![None], false),
            HwProbeCache::Unprobed => {
                let mut list: Vec<Option<HwCandidate>> = tools
                    .ordered_hw_candidates()
                    .into_iter()
                    .map(Some)
                    .collect();
                list.push(None);
                (list, true)
            }
        }
    };

    let frame_interval = 1.0 / target_fps;
    let mut failures: Vec<String> = Vec::new();
    let frame_len = yuv420p_frame_len(width, height);
    let mut probe_buf = acquire_frame_buffer(&frame_pool, frame_len);

    let mut active: Option<(
        std::process::ChildStdout,
        Option<JoinHandle<()>>,
        Vec<u8>,
        Option<HwCandidate>,
    )> = None;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let cand_ref = candidate.as_ref();
        let mut child = match spawn_video_ffmpeg(
            &tools,
            &path,
            start_pos,
            fast_keyframe,
            width,
            height,
            needs_scale,
            target_fps,
            cand_ref,
        ) {
            Ok(c) => c,
            Err(err) => {
                if let Some(hw) = cand_ref {
                    failures.push(format!("{}: {err}", hw.display_name));
                }
                continue;
            }
        };

        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(hw) = cand_ref {
                failures.push(format!("{}: no stdout pipe", hw.display_name));
            }
            continue;
        };

        let (stderr_failed, first_err, stderr_handle) = match child.stderr.take() {
            Some(err_pipe) => {
                let (f, e, h) = spawn_stderr_monitor(err_pipe);
                (f, e, Some(h))
            }
            None => (
                Arc::new(AtomicBool::new(false)),
                Arc::new(Mutex::new(None)),
                None,
            ),
        };

        if !register_child(&video_child, &cancel, child) {
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return;
        }

        let read_ok = read_exact_cancelable(&mut stdout, &mut probe_buf, &cancel).is_ok();

        if !read_ok || (cand_ref.is_some() && stderr_failed.load(Ordering::Relaxed)) {
            reap_child_slot(&video_child);
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            if let Some(hw) = cand_ref {
                let reason = first_err
                    .lock()
                    .ok()
                    .and_then(|s| s.clone())
                    .unwrap_or_else(|| "initialization failed".to_string());
                failures.push(format!("{}: {reason}", hw.display_name));
                continue;
            }
            // CPU fallback also failed — nothing left to try.
            break;
        }

        // On initial probe only, wait briefly to catch asynchronous fallback warnings after frame 1.
        if cand_ref.is_some() && is_fresh_probe {
            thread::sleep(Duration::from_millis(15));
            if cancel.load(Ordering::Acquire) {
                reap_child_slot(&video_child);
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return;
            }
            if stderr_failed.load(Ordering::Relaxed) {
                reap_child_slot(&video_child);
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                if let Some(hw) = cand_ref {
                    let reason = first_err
                        .lock()
                        .ok()
                        .and_then(|s| s.clone())
                        .unwrap_or_else(|| "fell back to software".to_string());
                    failures.push(format!("{}: {reason}", hw.display_name));
                }
                continue;
            }
        }

        active = Some((stdout, stderr_handle, probe_buf, candidate));
        break;
    }

    let Some((mut stdout, stderr_handle, first_buf, chosen_backend)) = active else {
        reap_child_slot(&video_child);
        if !cancel.load(Ordering::Acquire) {
            ended.store(true, Ordering::Release);
            ctx.request_repaint();
        }
        return;
    };

    // Publish confirmed decoder state and cache the resolved HW backend for fast subsequent seeks.
    if !cancel.load(Ordering::Acquire) {
        if hw_accel && (is_fresh_probe || chosen_backend.is_none()) {
            if let Ok(mut cache) = hw_cache.lock() {
                *cache = HwProbeCache::Resolved(chosen_backend.clone());
            }
        }

        match chosen_backend {
            Some(hw) => {
                let label = hw.display_name;
                if let Ok(mut b) = hw_backend.lock() {
                    *b = Some(label.clone());
                }
                if let Ok(mut e) = hw_error.lock() {
                    *e = None;
                }
                if hw_accel && is_fresh_probe {
                    if let Ok(mut t) = hw_status_toast.lock() {
                        *t = Some(format!("HW Accel active: {label}"));
                    }
                }
            }
            None => {
                if let Ok(mut b) = hw_backend.lock() {
                    *b = None;
                }
                if hw_accel {
                    if is_fresh_probe || !failures.is_empty() {
                        let reason = if failures.is_empty() {
                            "No compatible HW backend found".to_string()
                        } else {
                            failures.join(" | ")
                        };
                        if let Ok(mut e) = hw_error.lock() {
                            *e = Some(reason);
                        }
                    }
                    if is_fresh_probe {
                        if let Ok(mut t) = hw_status_toast.lock() {
                            *t = Some("HW Accel unavailable — using CPU".to_string());
                        }
                    }
                } else if let Ok(mut e) = hw_error.lock() {
                    *e = None;
                }
            }
        }
    }

    // Show the very first decoded frame immediately (even when paused/stopped).
    let mut frame_index: u64 = 1;
    let mut spare_buf: Option<Vec<u8>> = None;
    if let Ok(mut slot) = latest_frame.lock() {
        if !cancel.load(Ordering::Acquire) {
            if let Some(prev) = slot.replace(VideoFrame {
                width,
                height,
                data: first_buf,
            }) {
                if prev.data.len() == frame_len {
                    spare_buf = Some(prev.data);
                }
            }
        }
    }
    if !audio_drives_clock && !cancel.load(Ordering::Acquire) {
        if let Ok(mut c) = clock.lock() {
            if c.playing {
                c.base_pos = start_pos;
                c.anchor = Instant::now();
            }
        }
    }
    ctx.request_repaint();
    let mut last_presented = Instant::now();

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }

        let mut buf = spare_buf
            .take()
            .unwrap_or_else(|| acquire_frame_buffer(&frame_pool, frame_len));
        if read_exact_cancelable(&mut stdout, &mut buf, &cancel).is_err() {
            break;
        }

        let pts = start_pos + (frame_index as f64) * frame_interval;
        frame_index += 1;

        // Synchronize frame presentation against the shared playback clock.
        let mut drop_frame = false;
        loop {
            if cancel.load(Ordering::Acquire) {
                reap_child_slot(&video_child);
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return;
            }
            let (is_playing, now_pos, speed) = match clock.lock() {
                Ok(c) => (c.playing, c.current_pos(), c.speed),
                Err(_) => break,
            };

            if !is_playing {
                thread::sleep(Duration::from_millis(20));
                continue;
            }

            let diff = pts - now_pos;
            if diff > 0.004 {
                let sleep_secs = (diff / speed.max(0.25)).min(0.025);
                thread::sleep(Duration::from_secs_f64(sleep_secs));
            } else {
                // Skip late frames to catch up with audio, but never starve the screen:
                // if the decoder can't keep up, still present at least one frame every 100 ms.
                if diff < -(frame_interval * 2.5)
                    && last_presented.elapsed() < Duration::from_millis(100)
                {
                    drop_frame = true;
                }
                break;
            }
        }

        if drop_frame {
            spare_buf = Some(buf);
        } else {
            let mut notify = false;
            if let Ok(mut slot) = latest_frame.lock() {
                if !cancel.load(Ordering::Acquire) {
                    notify = true;
                    if let Some(prev) = slot.replace(VideoFrame {
                        width,
                        height,
                        data: buf,
                    }) {
                        if prev.data.len() == frame_len {
                            spare_buf = Some(prev.data);
                        }
                    }
                }
            }
            if notify {
                last_presented = Instant::now();
                ctx.request_repaint();
            }
        }
    }

    reap_child_slot(&video_child);
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }
    if !cancel.load(Ordering::Acquire) {
        ended.store(true, Ordering::Release);
        ctx.request_repaint();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_audio_decoder(
    tools: FfmpegTools,
    path: std::path::PathBuf,
    start_pos: f64,
    speed: f64,
    cancel: Arc<AtomicBool>,
    audio_child: ChildSlot,
    clock: Arc<Mutex<SharedClock>>,
    sink: Arc<Sink>,
) {
    let mut cmd = tools.command_ffmpeg();
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(["-ss", &format!("{start_pos:.6}")])
        .arg("-i")
        .arg(&path)
        .args(["-vn", "-sn", "-dn"]);

    if (speed - 1.0).abs() > 0.001 {
        cmd.args(["-af", &build_atempo_filter(speed)]);
    }

    cmd.args([
        "-f",
        "s16le",
        "-ac",
        &AUDIO_CHANNELS.to_string(),
        "-ar",
        &AUDIO_SAMPLE_RATE.to_string(),
        "-",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return,
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };

    if !register_child(&audio_child, &cancel, child) {
        return;
    }

    let byte_chunk_len = AUDIO_CHUNK_FRAMES * (AUDIO_CHANNELS as usize) * 2;
    let mut byte_buf = vec![0u8; byte_chunk_len];
    let mut anchored_clock = false;

    loop {
        if cancel.load(Ordering::Acquire) {
            break;
        }

        // Keep the audio queue short (~200ms) so pause and seek feel instantaneous.
        while sink.len() >= 5 {
            if cancel.load(Ordering::Acquire) {
                reap_child_slot(&audio_child);
                return;
            }
            thread::sleep(Duration::from_millis(12));
        }

        let mut total_read = 0;
        while total_read < byte_buf.len() {
            if cancel.load(Ordering::Acquire) {
                reap_child_slot(&audio_child);
                return;
            }
            match stdout.read(&mut byte_buf[total_read..]) {
                Ok(0) => break,
                Ok(n) => total_read += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    total_read = 0;
                    break;
                }
            }
        }

        if total_read < 4 {
            break;
        }

        let sample_count = total_read / 2;
        let samples: Vec<i16> = byte_buf[..sample_count * 2]
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();

        if !anchored_clock {
            anchored_clock = true;
            if !cancel.load(Ordering::Acquire) {
                if let Ok(mut c) = clock.lock() {
                    if c.playing {
                        c.base_pos = start_pos;
                        c.anchor = Instant::now();
                    }
                }
            }
        }

        let source = SamplesBuffer::new(AUDIO_CHANNELS, AUDIO_SAMPLE_RATE, samples);
        sink.append(source);

        if total_read < byte_buf.len() {
            break;
        }
    }

    reap_child_slot(&audio_child);
}

pub(super) fn read_exact_cancelable(
    reader: &mut impl Read,
    buf: &mut [u8],
    cancel: &AtomicBool,
) -> Result<(), ()> {
    let mut offset = 0;
    while offset < buf.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(());
        }
        match reader.read(&mut buf[offset..]) {
            Ok(0) => return Err(()),
            Ok(n) => offset += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(()),
        }
    }
    Ok(())
}
