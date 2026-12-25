use crate::ffmpeg::{build_atempo_filter, FfmpegTools, MediaInfo};
use rodio::{buffer::SamplesBuffer, OutputStream, OutputStreamHandle, Sink};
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
const MAX_POOLED_FRAMES: usize = 4;

type ChildSlot = Arc<Mutex<Option<std::process::Child>>>;

/// Recycled planar frame allocations shared between the decoder thread and the GPU renderer.
pub type FramePool = Arc<Mutex<Vec<Vec<u8>>>>;

/// Cached hardware-acceleration probe result for the currently loaded media stream.
#[derive(Clone, Debug)]
enum HwProbeCache {
    Unprobed,
    Resolved(Option<crate::ffmpeg::HwCandidate>),
}

/// Latest decoded frame in planar YUV 4:2:0 (`yuv420p`) layout: Y plane, then U, then V.
/// Color conversion to RGB happens on the GPU, which keeps 4K pipes ~2.7x smaller than RGBA.
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Byte length of one tightly packed `yuv420p` frame (chroma planes round odd sizes up).
pub fn yuv420p_frame_len(width: u32, height: u32) -> usize {
    let (w, h) = (width as usize, height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    w * h + 2 * cw * ch
}

fn acquire_frame_buffer(pool: &Mutex<Vec<Vec<u8>>>, len: usize) -> Vec<u8> {
    if let Ok(mut list) = pool.lock() {
        list.retain(|buf| buf.len() == len);
        if let Some(buf) = list.pop() {
            return buf;
        }
    }
    vec![0u8; len]
}

pub(crate) fn release_frame_buffer(pool: &Mutex<Vec<Vec<u8>>>, buf: Vec<u8>) {
    if let Ok(mut list) = pool.lock() {
        if list.len() < MAX_POOLED_FRAMES {
            list.push(buf);
        }
    }
}

fn register_child(
    slot: &ChildSlot,
    cancel: &AtomicBool,
    mut child: std::process::Child,
) -> bool {
    if let Ok(mut guard) = slot.lock() {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        if let Some(mut prev) = guard.take() {
            let _ = prev.kill();
            let _ = prev.wait();
        }
        *guard = Some(child);
        true
    } else {
        let _ = child.kill();
        let _ = child.wait();
        false
    }
}

fn signal_kill_child_slot(slot: &ChildSlot) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(child) = guard.as_mut() {
            let _ = child.kill();
        }
    }
}

fn reap_child_slot(slot: &ChildSlot) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Shared playback clock synchronized across video, audio, and UI threads.
struct SharedClock {
    playing: bool,
    base_pos: f64,
    anchor: Instant,
    speed: f64,
    duration: f64,
}

impl SharedClock {
    fn new(duration: f64, speed: f64) -> Self {
        Self {
            playing: false,
            base_pos: 0.0,
            anchor: Instant::now(),
            speed,
            duration,
        }
    }

    fn current_pos(&self) -> f64 {
        let pos = if self.playing {
            self.base_pos + self.anchor.elapsed().as_secs_f64() * self.speed
        } else {
            self.base_pos
        };
        if self.duration > 0.0 {
            pos.clamp(0.0, self.duration)
        } else {
            pos.max(0.0)
        }
    }

    fn pause(&mut self) {
        if self.playing {
            self.base_pos = self.current_pos();
            self.playing = false;
        }
    }

    fn play(&mut self) {
        if !self.playing {
            self.anchor = Instant::now();
            self.playing = true;
        }
    }

    fn reset_to(&mut self, pos: f64, playing: bool) {
        self.base_pos = if self.duration > 0.0 {
            pos.clamp(0.0, self.duration)
        } else {
            pos.max(0.0)
        };
        self.anchor = Instant::now();
        self.playing = playing;
    }

    fn set_speed(&mut self, speed: f64) {
        self.base_pos = self.current_pos();
        self.anchor = Instant::now();
        self.speed = speed;
    }
}

/// Active decoding session tied to a single seek/speed origin.
struct DecodeSession {
    cancel: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    video_child: ChildSlot,
    audio_child: ChildSlot,
    video_handle: Option<JoinHandle<()>>,
    audio_handle: Option<JoinHandle<()>>,
    sink: Option<Arc<Sink>>,
}

impl DecodeSession {
    /// Signal cancellation, immediately terminate FFmpeg subprocesses to unblock pipe reads,
    /// and reap worker threads either asynchronously (for UI responsiveness) or synchronously (on exit).
    fn stop(mut self, blocking: bool) {
        self.cancel.store(true, Ordering::Release);
        if let Some(sink) = self.sink.take() {
            sink.stop();
        }
        signal_kill_child_slot(&self.video_child);
        signal_kill_child_slot(&self.audio_child);

        let video_handle = self.video_handle.take();
        let audio_handle = self.audio_handle.take();
        let video_child = self.video_child;
        let audio_child = self.audio_child;

        let reap_all = move || {
            if let Some(handle) = video_handle {
                let _ = handle.join();
            }
            if let Some(handle) = audio_handle {
                let _ = handle.join();
            }
            reap_child_slot(&video_child);
            reap_child_slot(&audio_child);
        };

        if blocking {
            reap_all();
        } else {
            let _ = thread::Builder::new()
                .name("svp-reaper".into())
                .spawn(reap_all);
        }
    }
}

const SEEK_COOLDOWN: Duration = Duration::from_millis(85);
const MAX_RELATIVE_KEYFRAME_SNAP_SECS: f64 = 4.0;
const MAX_ABSOLUTE_KEYFRAME_SNAP_SECS: f64 = 1.5;

#[derive(Clone, Copy, Debug)]
struct PendingSeek {
    pos: f64,
    keep_playing: bool,
    fast_keyframe: bool,
}

/// FFmpeg-backed audio/video playback engine.
pub struct PlayerEngine {
    tools: FfmpegTools,
    media: Option<Arc<MediaInfo>>,
    clock: Arc<Mutex<SharedClock>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    frame_pool: FramePool,
    session: Option<DecodeSession>,
    last_seek_spawn: Option<Instant>,
    pending_seek: Option<PendingSeek>,

    // Persistent audio output stream initialized lazily on first media with audio,
    // avoiding cold-start WASAPI / Bluetooth / HDMI device wake-up stalls before the window opens.
    audio_init_attempted: bool,
    _audio_stream: Option<OutputStream>,
    audio_handle: Option<OutputStreamHandle>,
    pub audio_available: bool,

    // User playback settings.
    playing: bool,
    volume: f32,
    muted: bool,
    speed: f64,
    looping: bool,
    hw_accel: bool,
    hw_cache: Arc<Mutex<HwProbeCache>>,
    hw_backend: Arc<Mutex<Option<String>>>,
    hw_error: Arc<Mutex<Option<String>>>,
    hw_status_toast: Arc<Mutex<Option<String>>>,
}

impl PlayerEngine {
    pub fn new(tools: FfmpegTools) -> Self {
        Self {
            tools,
            media: None,
            clock: Arc::new(Mutex::new(SharedClock::new(0.0, 1.0))),
            latest_frame: Arc::new(Mutex::new(None)),
            frame_pool: Arc::new(Mutex::new(Vec::with_capacity(MAX_POOLED_FRAMES))),
            session: None,
            last_seek_spawn: None,
            pending_seek: None,
            audio_init_attempted: false,
            _audio_stream: None,
            audio_handle: None,
            audio_available: true,
            playing: false,
            volume: 0.85,
            muted: false,
            speed: 1.0,
            looping: false,
            hw_accel: false,
            hw_cache: Arc::new(Mutex::new(HwProbeCache::Unprobed)),
            hw_backend: Arc::new(Mutex::new(None)),
            hw_error: Arc::new(Mutex::new(None)),
            hw_status_toast: Arc::new(Mutex::new(None)),
        }
    }

    fn ensure_audio_output(&mut self) {
        if self.audio_init_attempted {
            return;
        }
        self.audio_init_attempted = true;
        match OutputStream::try_default() {
            Ok((stream, handle)) => {
                self._audio_stream = Some(stream);
                self.audio_handle = Some(handle);
                self.audio_available = true;
            }
            Err(_) => {
                self.audio_available = false;
            }
        }
    }

    pub fn tools(&self) -> &FfmpegTools {
        &self.tools
    }

    pub fn media(&self) -> Option<&Arc<MediaInfo>> {
        self.media.as_ref()
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn has_pending_seek(&self) -> bool {
        self.pending_seek.is_some()
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn is_looping(&self) -> bool {
        self.looping
    }

    pub fn is_hw_accel(&self) -> bool {
        self.hw_accel
    }

    pub fn hw_backend(&self) -> Option<String> {
        self.hw_backend.lock().ok()?.clone()
    }

    pub fn hw_error(&self) -> Option<String> {
        self.hw_error.lock().ok()?.clone()
    }

    pub fn take_hw_status_toast(&self) -> Option<String> {
        self.hw_status_toast.lock().ok()?.take()
    }

    pub fn position(&self) -> f64 {
        self.clock.lock().map(|c| c.current_pos()).unwrap_or(0.0)
    }

    pub fn duration(&self) -> f64 {
        self.media.as_ref().map(|m| m.duration).unwrap_or(0.0)
    }

    /// Take the newest decoded frame if one arrived since the last UI tick.
    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.latest_frame.lock().ok()?.take()
    }

    /// Shared handle to the recycled frame buffer pool (used by the GPU uploader after texture upload).
    pub fn frame_pool(&self) -> FramePool {
        Arc::clone(&self.frame_pool)
    }

    /// Load a probed media file and immediately begin playback.
    pub fn load(&mut self, media: MediaInfo, ctx: egui::Context) {
        self.pending_seek = None;
        self.last_seek_spawn = None;
        self.stop_session(false);
        if let Ok(mut slot) = self.latest_frame.lock() {
            *slot = None;
        }
        if let Ok(mut pool) = self.frame_pool.lock() {
            pool.clear();
        }
        if let Ok(mut cache) = self.hw_cache.lock() {
            *cache = HwProbeCache::Unprobed;
        }
        if let Ok(mut b) = self.hw_backend.lock() {
            *b = None;
        }
        if let Ok(mut e) = self.hw_error.lock() {
            *e = None;
        }
        if let Ok(mut clock) = self.clock.lock() {
            *clock = SharedClock::new(media.duration, self.speed);
        }
        let fast_start = !media.keyframes.is_empty();
        self.media = Some(Arc::new(media));
        self.playing = true;
        self.start_session_at_with_mode(0.0, true, fast_start, ctx);
    }

    /// Toggle between playing and paused states.
    pub fn toggle_play_pause(&mut self, ctx: egui::Context) {
        if self.media.is_none() {
            return;
        }
        if self.playing {
            self.pause();
        } else {
            // If we reached the end, restart cleanly from 0.
            let pos = self.position();
            let dur = self.duration();
            if dur > 0.0 && pos >= dur - 0.15 {
                self.seek(0.0, true, ctx);
            } else {
                self.play();
            }
        }
    }

    pub fn play(&mut self) {
        if self.media.is_none() || self.playing {
            return;
        }
        self.playing = true;
        if let Some(pending) = self.pending_seek.as_mut() {
            pending.keep_playing = true;
            return;
        }
        if let Ok(mut clock) = self.clock.lock() {
            clock.play();
        }
        if let Some(session) = &self.session {
            if let Some(sink) = &session.sink {
                sink.play();
            }
        }
    }

    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        self.playing = false;
        if let Some(pending) = self.pending_seek.as_mut() {
            pending.keep_playing = false;
        }
        if let Ok(mut clock) = self.clock.lock() {
            clock.pause();
        }
        if let Some(session) = &self.session {
            if let Some(sink) = &session.sink {
                sink.pause();
            }
        }
    }

    /// Stop playback and rewind to the beginning.
    pub fn stop(&mut self, ctx: egui::Context) {
        let Some(media) = &self.media else {
            return;
        };
        self.pending_seek = None;
        self.playing = false;
        let fast = !media.keyframes.is_empty();
        self.start_session_at_with_mode(0.0, false, fast, ctx);
    }

    /// Seek to an absolute timestamp in seconds (timeline click/scrub).
    pub fn seek(&mut self, target_secs: f64, keep_playing: bool, ctx: egui::Context) {
        let current = self.position();
        self.dispatch_seek(current, target_secs, None, keep_playing, ctx);
    }

    /// Seek forward or backward relative to the current timestamp (`← / →` or `<< / >>`).
    pub fn seek_relative(&mut self, delta_secs: f64, ctx: egui::Context) {
        let current = self.position();
        let target = current + delta_secs;
        let keep_playing = self.playing;
        self.dispatch_seek(current, target, Some(delta_secs), keep_playing, ctx);
    }

    fn dispatch_seek(
        &mut self,
        current_pos: f64,
        target_secs: f64,
        direction_hint: Option<f64>,
        keep_playing: bool,
        ctx: egui::Context,
    ) {
        let Some(media) = &self.media else {
            return;
        };
        let dur = media.duration;
        let clamped = if dur > 0.0 {
            target_secs.clamp(0.0, (dur - 0.05).max(0.0))
        } else {
            target_secs.max(0.0)
        };
        let (effective_pos, fast_keyframe) =
            resolve_seek_target(&media.keyframes, current_pos, clamped, direction_hint, dur);

        self.playing = keep_playing;

        let can_spawn_now = self
            .last_seek_spawn
            .is_none_or(|t| t.elapsed() >= SEEK_COOLDOWN);

        if can_spawn_now {
            self.pending_seek = None;
            self.last_seek_spawn = Some(Instant::now());
            self.start_session_at_with_mode(effective_pos, keep_playing, fast_keyframe, ctx);
        } else {
            // Coalesce rapid consecutive key taps: update the timeline position immediately
            // and silence stale audio while waiting a few ms for the final target.
            if let Ok(mut clock) = self.clock.lock() {
                clock.reset_to(effective_pos, false);
                clock.speed = self.speed;
            }
            if let Some(session) = &self.session {
                if let Some(sink) = &session.sink {
                    sink.pause();
                }
            }
            self.pending_seek = Some(PendingSeek {
                pos: effective_pos,
                keep_playing,
                fast_keyframe,
            });
            ctx.request_repaint();
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if self.volume > 0.0 && self.muted {
            self.muted = false;
        }
        self.apply_volume();
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.apply_volume();
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    /// Enable or disable FFmpeg hardware-accelerated decoding with explicit backend probing.
    pub fn set_hw_accel(&mut self, enabled: bool, ctx: egui::Context) {
        if self.hw_accel == enabled {
            return;
        }
        self.hw_accel = enabled;
        self.pending_seek = None;
        if let Ok(mut cache) = self.hw_cache.lock() {
            *cache = HwProbeCache::Unprobed;
        }
        if let Ok(mut b) = self.hw_backend.lock() {
            *b = None;
        }
        if let Ok(mut e) = self.hw_error.lock() {
            *e = None;
        }
        if let Ok(mut t) = self.hw_status_toast.lock() {
            *t = None;
        }
        if self.media.is_some() {
            let current_pos = self.position();
            let keep_playing = self.playing;
            self.start_session_at_with_mode(current_pos, keep_playing, false, ctx);
        }
    }

    pub fn set_speed(&mut self, speed: f64, ctx: egui::Context) {
        let clamped = speed.clamp(0.25, 4.0);
        if (self.speed - clamped).abs() < 0.001 {
            return;
        }
        let current_pos = self.position();
        self.speed = clamped;
        self.pending_seek = None;
        if let Ok(mut clock) = self.clock.lock() {
            clock.set_speed(clamped);
        }
        if self.media.is_some() {
            let keep_playing = self.playing;
            self.start_session_at_with_mode(current_pos, keep_playing, false, ctx);
        }
    }

    /// Flush any coalesced seek and check for end-of-stream looping / auto-pause.
    pub fn update(&mut self, ctx: egui::Context) {
        if let Some(pending) = self.pending_seek {
            let ready = self
                .last_seek_spawn
                .is_none_or(|t| t.elapsed() >= SEEK_COOLDOWN);
            if ready {
                self.pending_seek = None;
                self.last_seek_spawn = Some(Instant::now());
                self.start_session_at_with_mode(
                    pending.pos,
                    pending.keep_playing,
                    pending.fast_keyframe,
                    ctx,
                );
            }
            return;
        }

        if !self.playing {
            return;
        }
        let ended = self
            .session
            .as_ref()
            .is_some_and(|s| s.ended.load(Ordering::Relaxed));
        let dur = self.duration();
        let pos = self.position();

        if ended || (dur > 0.0 && pos >= dur - 0.05) {
            if self.looping {
                self.seek(0.0, true, ctx);
            } else {
                self.pause();
                if let Ok(mut clock) = self.clock.lock() {
                    clock.base_pos = dur;
                }
            }
        }
    }

    fn apply_volume(&self) {
        let gain = if self.muted { 0.0 } else { self.volume };
        if let Some(session) = &self.session {
            if let Some(sink) = &session.sink {
                sink.set_volume(gain);
            }
        }
    }

    fn stop_session(&mut self, blocking: bool) {
        if let Some(session) = self.session.take() {
            session.stop(blocking);
        }
    }

    fn start_session_at_with_mode(
        &mut self,
        start_pos: f64,
        should_play: bool,
        fast_keyframe: bool,
        ctx: egui::Context,
    ) {
        self.stop_session(false);

        let Some(media) = self.media.as_ref().map(Arc::clone) else {
            return;
        };

        if let Ok(mut clock) = self.clock.lock() {
            clock.reset_to(start_pos, should_play);
            clock.speed = self.speed;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let video_child: ChildSlot = Arc::new(Mutex::new(None));
        let audio_child: ChildSlot = Arc::new(Mutex::new(None));

        // Decode at the video's native coded resolution, clamped only to the GPU's maximum texture dimension.
        let gpu_max_side = ctx.input(|i| i.max_texture_side) as u32;
        let max_tex_side = if gpu_max_side > 0 { gpu_max_side } else { 8192 };
        let (decode_w, decode_h) = media.decode_dimensions(max_tex_side, max_tex_side);
        let src_w = if media.coded_width > 0 {
            media.coded_width
        } else {
            media.width
        };
        let src_h = if media.coded_height > 0 {
            media.coded_height
        } else {
            media.height
        };
        let needs_scale = decode_w != src_w || decode_h != src_h;
        let target_fps = media.fps.clamp(1.0, 60.0);
        let speed = self.speed;
        let hw_accel = self.hw_accel;

        let is_unprobed = self
            .hw_cache
            .lock()
            .is_ok_and(|c| matches!(*c, HwProbeCache::Unprobed));
        if !hw_accel || is_unprobed {
            if let Ok(mut b) = self.hw_backend.lock() {
                *b = None;
            }
            if let Ok(mut e) = self.hw_error.lock() {
                *e = None;
            }
        }

        // Spawn audio decoding thread first (if media has audio and host has audio output)
        // so we know whether the first audio chunk or the first video frame anchors the clock.
        if media.has_audio {
            self.ensure_audio_output();
        }
        let (audio_handle, sink) = if media.has_audio {
            if let Some(handle) = &self.audio_handle {
                if let Ok(new_sink) = Sink::try_new(handle) {
                    let gain = if self.muted { 0.0 } else { self.volume };
                    new_sink.set_volume(gain);
                    if !should_play {
                        new_sink.pause();
                    }
                    let sink_arc = Arc::new(new_sink);
                    let sink_for_thread = Arc::clone(&sink_arc);
                    let tools = self.tools.clone();
                    let path = media.path.clone();
                    let cancel = Arc::clone(&cancel);
                    let audio_child = Arc::clone(&audio_child);
                    let clock = Arc::clone(&self.clock);

                    let join = thread::spawn(move || {
                        run_audio_decoder(
                            tools,
                            path,
                            start_pos,
                            speed,
                            cancel,
                            audio_child,
                            clock,
                            sink_for_thread,
                        );
                    });

                    (Some(join), Some(sink_arc))
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        let audio_drives_clock = sink.is_some();

        // Spawn video decoding thread
        let video_handle = {
            let tools = self.tools.clone();
            let path = media.path.clone();
            let cancel = Arc::clone(&cancel);
            let ended = Arc::clone(&ended);
            let video_child = Arc::clone(&video_child);
            let clock = Arc::clone(&self.clock);
            let latest_frame = Arc::clone(&self.latest_frame);
            let frame_pool = Arc::clone(&self.frame_pool);
            let hw_cache = Arc::clone(&self.hw_cache);
            let hw_backend = Arc::clone(&self.hw_backend);
            let hw_error = Arc::clone(&self.hw_error);
            let hw_status_toast = Arc::clone(&self.hw_status_toast);
            let ctx = ctx.clone();

            thread::spawn(move || {
                run_video_decoder(
                    tools,
                    path,
                    start_pos,
                    fast_keyframe,
                    decode_w,
                    decode_h,
                    needs_scale,
                    target_fps,
                    hw_accel,
                    audio_drives_clock,
                    hw_cache,
                    hw_backend,
                    hw_error,
                    hw_status_toast,
                    cancel,
                    ended,
                    video_child,
                    clock,
                    latest_frame,
                    frame_pool,
                    ctx,
                );
            })
        };

        self.session = Some(DecodeSession {
            cancel,
            ended,
            video_child,
            audio_child,
            video_handle: Some(video_handle),
            audio_handle,
            sink,
        });
    }
}

impl Drop for PlayerEngine {
    fn drop(&mut self) {
        self.stop_session(true);
    }
}

/// Snap a seek target to a nearby video keyframe (if available) so FFmpeg can jump directly to an
/// I-frame with `-noaccurate_seek` while keeping audio and the UI clock 100% synchronized.
fn resolve_seek_target(
    keyframes: &[f64],
    current_pos: f64,
    target_secs: f64,
    direction_hint: Option<f64>,
    duration: f64,
) -> (f64, bool) {
    if keyframes.is_empty() {
        return (target_secs, false);
    }
    if target_secs <= 0.05 {
        return (0.0, true);
    }
    let max_valid = if duration > 0.0 {
        (duration - 0.05).max(0.0)
    } else {
        f64::INFINITY
    };

    match direction_hint {
        Some(delta) if delta > 0.0 => {
            // Forward relative seek (`→` / `>>`): pick the closest keyframe strictly ahead of `current_pos`.
            let min_forward = current_pos + 0.20;
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf > min_forward && kf <= max_valid)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_RELATIVE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
        Some(delta) if delta < 0.0 => {
            // Backward relative seek (`←` / `<<`): pick the closest keyframe strictly behind `current_pos`.
            let max_backward = (current_pos - 0.20).max(0.0);
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf <= max_backward)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_RELATIVE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
        _ => {
            // Timeline click/scrub: snap only when a keyframe is close to the clicked timestamp.
            let best = keyframes
                .iter()
                .copied()
                .filter(|&kf| kf <= max_valid)
                .min_by(|a, b| {
                    (a - target_secs)
                        .abs()
                        .partial_cmp(&(b - target_secs).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            if let Some(kf) = best {
                if (kf - target_secs).abs() <= MAX_ABSOLUTE_KEYFRAME_SNAP_SECS {
                    return (kf, true);
                }
            }
            (target_secs, false)
        }
    }
}

fn build_video_filter(width: u32, height: u32, needs_scale: bool, target_fps: f64) -> String {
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
    candidate: Option<&crate::ffmpeg::HwCandidate>,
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
fn run_video_decoder(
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

    let (candidates, is_fresh_probe): (Vec<Option<crate::ffmpeg::HwCandidate>>, bool) =
        if !hw_accel {
            (vec![None], false)
        } else {
            match cached_probe {
                HwProbeCache::Resolved(Some(hw)) => (vec![Some(hw), None], false),
                HwProbeCache::Resolved(None) => (vec![None], false),
                HwProbeCache::Unprobed => {
                    let mut list: Vec<Option<crate::ffmpeg::HwCandidate>> = tools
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
        Option<crate::ffmpeg::HwCandidate>,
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
fn run_audio_decoder(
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

fn read_exact_cancelable(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stderr_indicates_hw_fallback() {
        assert!(stderr_indicates_hw_fallback("Device creation failed: -542398533."));
        assert!(stderr_indicates_hw_fallback(
            "No device available for decoder: device type d3d11va needed for codec h264."
        ));
        assert!(stderr_indicates_hw_fallback(
            "[vist#0:0/h264] Hardware device setup failed for decoder: Generic error"
        ));
        assert!(stderr_indicates_hw_fallback("Auto hwaccel disabled: no device found."));
        assert!(stderr_indicates_hw_fallback("Cannot load nvcuda.dll"));
        assert!(!stderr_indicates_hw_fallback("frame= 120 fps=30 q=-0.0"));
        assert!(!stderr_indicates_hw_fallback("deprecated pixel format used"));
    }

    #[test]
    fn test_build_video_filter_skips_scale_at_native_resolution() {
        assert_eq!(
            build_video_filter(3840, 2160, false, 60.0),
            "format=yuv420p,fps=60.000000"
        );
        assert_eq!(
            build_video_filter(8192, 4608, true, 29.97),
            "scale=8192:4608:flags=bilinear,format=yuv420p,fps=29.970000"
        );
    }

    #[test]
    fn test_frame_buffer_pool_reuses_matching_allocations() {
        let pool: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
        let len = yuv420p_frame_len(320, 180);
        assert_eq!(len, 320 * 180 + 2 * 160 * 90);

        let first = acquire_frame_buffer(&pool, len);
        let first_ptr = first.as_ptr();
        release_frame_buffer(&pool, first);

        let reused = acquire_frame_buffer(&pool, len);
        assert_eq!(reused.as_ptr(), first_ptr);

        // Changing resolution discards stale buffer sizes cleanly.
        release_frame_buffer(&pool, reused);
        let larger_len = yuv420p_frame_len(640, 360);
        let larger = acquire_frame_buffer(&pool, larger_len);
        assert_eq!(larger.len(), larger_len);
    }

    #[test]
    fn test_resolve_seek_target_keyframe_alignment() {
        // 8-second GOP (like x264 default keyint=250 at ~30fps)
        let kfs = vec![0.0, 7.766_667, 15.533_333, 23.3];

        // Forward +5s from 1.0s (raw target 6.0s): strictly advances to 7.766667s instead of rewinding to 0.0s!
        let (pos, fast) = resolve_seek_target(&kfs, 1.0, 6.0, Some(5.0), 30.0);
        assert!(fast);
        assert!((pos - 7.766_667).abs() < 1e-5);

        // Backward -5s from 7.766667s (raw target 2.766667s): snaps back to 0.0s keyframe.
        let (pos, fast) = resolve_seek_target(&kfs, 7.766_667, 2.766_667, Some(-5.0), 30.0);
        assert!(fast);
        assert!((pos - 0.0).abs() < 1e-5);

        // Ultra-wide 30s GOP: falls back to accurate seek when no keyframe is within 4s.
        let sparse = vec![0.0, 30.0];
        let (pos, fast) = resolve_seek_target(&sparse, 1.0, 6.0, Some(5.0), 60.0);
        assert!(!fast);
        assert!((pos - 6.0).abs() < 1e-5);

        // Absolute scrubber click snaps only when close (<= 1.5s), otherwise stays exact.
        let (pos_near, fast_near) = resolve_seek_target(&kfs, 0.0, 8.5, None, 30.0);
        assert!(fast_near);
        assert!((pos_near - 7.766_667).abs() < 1e-5);

        let (pos_mid, fast_mid) = resolve_seek_target(&kfs, 0.0, 4.0, None, 30.0);
        assert!(!fast_mid);
        assert!((pos_mid - 4.0).abs() < 1e-5);
    }
}
