use super::clock::{FramePool, SharedClock, VideoFrame, MAX_POOLED_FRAMES};
use super::decoder::{run_audio_decoder, run_video_decoder};
use super::seek::{resolve_seek_target, SEEK_COOLDOWN};
use crate::ffmpeg::{FfmpegTools, HwCandidate, MediaInfo};
use rodio::{OutputStream, OutputStreamHandle, Sink};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::Instant;

pub(super) type ChildSlot = Arc<Mutex<Option<std::process::Child>>>;

/// Cached hardware-acceleration probe result for the currently loaded media stream.
#[derive(Clone, Debug)]
pub(super) enum HwProbeCache {
    Unprobed,
    Resolved(Option<HwCandidate>),
}

pub(super) fn register_child(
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

pub(super) fn reap_child_slot(slot: &ChildSlot) {
    if let Ok(mut guard) = slot.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Active decoding session tied to a single seek/speed origin.
pub(super) struct DecodeSession {
    cancel: Arc<AtomicBool>,
    pub(super) ended: Arc<AtomicBool>,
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
    pub(super) clock: Arc<Mutex<SharedClock>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    frame_pool: FramePool,
    pub(super) session: Option<DecodeSession>,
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
            // If we reached the end (including containers with unknown duration=0), restart cleanly from 0.
            let ended = self
                .session
                .as_ref()
                .is_some_and(|s| s.ended.load(Ordering::Relaxed));
            let pos = self.position();
            let dur = self.duration();
            if ended || (dur > 0.0 && pos >= dur - 0.15) {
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
