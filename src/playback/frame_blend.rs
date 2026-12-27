use std::time::Instant;

/// Live frame interpolation state reported to the GUI (tooltip & Info panel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpolationStatus {
    Off,
    Ready,
    Active,
}

impl InterpolationStatus {
    pub fn info_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Ready => "OpenGL Linear (Ready)",
            Self::Active => "OpenGL Linear (Blending)",
        }
    }
}

pub(super) const SCENE_THUMB_W: usize = 32;
pub(super) const SCENE_THUMB_H: usize = 18;
pub(super) const SCENE_THUMB_LEN: usize = SCENE_THUMB_W * SCENE_THUMB_H;

/// Extract a center-aligned `32x18` luma thumbnail from a Y plane for fast scene-cut detection.
pub(super) fn extract_luma_thumb(
    y_plane: &[u8],
    width: u32,
    height: u32,
) -> Option<[u8; SCENE_THUMB_LEN]> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let needed = w.checked_mul(h)?;
    if y_plane.len() < needed {
        return None;
    }
    let mut thumb = [0_u8; SCENE_THUMB_LEN];
    for ty in 0..SCENE_THUMB_H {
        let sy = (((ty * 2 + 1) * h) / (2 * SCENE_THUMB_H)).min(h - 1);
        let row = sy * w;
        for tx in 0..SCENE_THUMB_W {
            let sx = (((tx * 2 + 1) * w) / (2 * SCENE_THUMB_W)).min(w - 1);
            thumb[ty * SCENE_THUMB_W + tx] = y_plane[row + sx];
        }
    }
    Some(thumb)
}

/// Return `true` when two consecutive `32x18` luma thumbnails indicate a global scene cut.
pub(super) fn detect_scene_cut(
    prev: &[u8; SCENE_THUMB_LEN],
    curr: &[u8; SCENE_THUMB_LEN],
) -> bool {
    let mut abs_sum: u32 = 0;
    let mut changed: usize = 0;
    for (&a, &b) in prev.iter().zip(curr.iter()) {
        let diff = a.abs_diff(b);
        abs_sum += diff as u32;
        if diff >= 36 {
            changed += 1;
        }
    }
    let mad = abs_sum as f32 / (SCENE_THUMB_LEN as f32 * 255.0_f32);
    let changed_ratio = changed as f32 / SCENE_THUMB_LEN as f32;
    mad >= 0.18_f32 || (mad >= 0.13_f32 && changed_ratio >= 0.55_f32)
}

/// Rolling-window meter tracking actual OpenGL video frames presented per second.
pub struct RenderFpsMeter {
    last_fps: f32,
    window_start: Option<Instant>,
    window_frames: u32,
    last_present_at: Option<Instant>,
}

impl Default for RenderFpsMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderFpsMeter {
    pub fn new() -> Self {
        Self {
            last_fps: 0.0,
            window_start: None,
            window_frames: 0,
            last_present_at: None,
        }
    }

    /// Record one completed video frame render call at timestamp `now`.
    pub fn record_present(&mut self, now: Instant) {
        self.last_present_at = Some(now);
        let start = *self.window_start.get_or_insert(now);
        self.window_frames = self.window_frames.saturating_add(1);
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        if elapsed >= 0.4 {
            let sample = self.window_frames as f32 / elapsed;
            self.last_fps = if self.last_fps > 0.0 {
                self.last_fps * 0.35 + sample * 0.65
            } else {
                sample
            };
            self.window_start = Some(now);
            self.window_frames = 0;
        } else if self.last_fps == 0.0 && self.window_frames >= 2 && elapsed >= 0.15 {
            self.last_fps = self.window_frames as f32 / elapsed;
        }
    }

    /// Return the most recent smoothed render FPS, or `0.0` if idle for more than 1 second.
    pub fn current_fps(&self, now: Instant) -> f32 {
        match self.last_present_at {
            Some(ts) if now.saturating_duration_since(ts).as_secs_f32() <= 1.0 => self.last_fps,
            _ => 0.0,
        }
    }

    /// Clear accumulated counters when resetting media or pausing playback.
    pub fn reset(&mut self) {
        self.last_fps = 0.0;
        self.window_start = None;
        self.window_frames = 0;
        self.last_present_at = None;
    }
}

/// True when a render pass produced a new decoded or interpolated video frame
/// (excluding redundant UI-only repaints from mouse movement, toasts, or timers).
pub fn should_record_render_fps(
    uploaded_new_frame: bool,
    has_prev_frame: bool,
    alpha_changed: bool,
) -> bool {
    uploaded_new_frame || (has_prev_frame && alpha_changed)
}

/// Maximum elapsed gap (relative to nominal frame interval) before assuming a discontinuity
/// such as a seek, resume from pause, or severe stall and dropping the previous blend frame.
const MAX_CONTINUOUS_GAP_MULTIPLIER: f32 = 3.0;
const MIN_DISCONTINUITY_THRESHOLD_SECS: f32 = 0.25;
const DEFAULT_FRAME_INTERVAL_SECS: f32 = 1.0 / 24.0;
const MIN_FRAME_INTERVAL_SECS: f32 = 1.0 / 240.0;
const MAX_FRAME_INTERVAL_SECS: f32 = 1.0;

/// Compute the linear blend factor in `[0.0, 1.0]` between the previous (`0.0`) and current (`1.0`)
/// video frame. Returns `1.0` whenever blending is inactive, paused, or has no continuous history.
pub fn compute_linear_blend_alpha(
    blend_enabled: bool,
    has_prev_frame: bool,
    is_playing: bool,
    elapsed_secs: f32,
    frame_interval_secs: f32,
) -> f32 {
    if !blend_enabled
        || !has_prev_frame
        || !is_playing
        || !frame_interval_secs.is_finite()
        || frame_interval_secs <= 1e-6
    {
        return 1.0;
    }
    if !elapsed_secs.is_finite() {
        return 1.0;
    }
    (elapsed_secs / frame_interval_secs).clamp(0.0, 1.0)
}

/// Tracks frame timing and continuity for GPU linear frame blending inside `YuvGlRenderer`.
pub(super) struct FrameBlendState {
    enabled: bool,
    is_playing: bool,
    has_prev_frame: bool,
    frame_interval_secs: f32,
    last_frame_at: Option<Instant>,
    last_rendered_alpha: f32,
}

impl FrameBlendState {
    pub(super) fn new() -> Self {
        Self {
            enabled: false,
            is_playing: false,
            has_prev_frame: false,
            frame_interval_secs: DEFAULT_FRAME_INTERVAL_SECS,
            last_frame_at: None,
            last_rendered_alpha: 1.0,
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn has_prev_frame(&self) -> bool {
        self.has_prev_frame
    }

    /// Enable or disable shader frame blending. Returns `true` if the visual output may change.
    pub(super) fn set_enabled(&mut self, enabled: bool) -> bool {
        if self.enabled == enabled {
            return false;
        }
        self.enabled = enabled;
        self.has_prev_frame = false;
        self.last_frame_at = None;
        self.last_rendered_alpha = 1.0;
        true
    }

    /// Clear previous-frame history on media load, seek, or stop so stale frames never ghost.
    pub(super) fn reset(&mut self) {
        self.has_prev_frame = false;
        self.last_frame_at = None;
        self.last_rendered_alpha = 1.0;
    }

    /// Update current playback state and nominal frame duration (`1 / (fps * speed)`).
    /// Returns `true` when transitioning to paused while a blended frame was on screen.
    pub(super) fn set_playback_state(&mut self, is_playing: bool, fps: f64, speed: f64) -> bool {
        let clamped_fps = if fps.is_finite() && fps > 0.0 {
            fps.clamp(1.0, 60.0)
        } else {
            24.0
        };
        let clamped_speed = if speed.is_finite() && speed > 0.0 {
            speed.clamp(0.3, 4.0)
        } else {
            1.0
        };
        self.frame_interval_secs = (1.0 / (clamped_fps * clamped_speed))
            .clamp(MIN_FRAME_INTERVAL_SECS as f64, MAX_FRAME_INTERVAL_SECS as f64)
            as f32;

        let was_playing = self.is_playing;
        self.is_playing = is_playing;

        if was_playing && !is_playing {
            // Snap cleanly to the current frame while paused so pause stills stay crisp.
            self.has_prev_frame = false;
            self.last_frame_at = None;
            if self.last_rendered_alpha < 0.999 {
                self.last_rendered_alpha = 1.0;
                return true;
            }
        }
        false
    }

    /// Called right before uploading a newly decoded frame to GPU textures.
    /// Returns `true` when the previously uploaded frame should be preserved in the ping-pong
    /// previous slot for linear blending.
    pub(super) fn on_frame_upload(
        &mut self,
        now: Instant,
        same_dimensions: bool,
        had_uploaded_frame: bool,
    ) -> bool {
        let max_gap = (self.frame_interval_secs * MAX_CONTINUOUS_GAP_MULTIPLIER)
            .max(MIN_DISCONTINUITY_THRESHOLD_SECS);
        let continuous = self.enabled
            && self.is_playing
            && had_uploaded_frame
            && same_dimensions
            && self
                .last_frame_at
                .is_some_and(|prev_at| now.saturating_duration_since(prev_at).as_secs_f32() <= max_gap);

        self.has_prev_frame = continuous;
        self.last_frame_at = Some(now);
        continuous
    }

    /// Compute the blend alpha for the current draw call and report whether it changed since the
    /// previous draw call (so downstream passes like FSR can mark their cache dirty).
    pub(super) fn sample_alpha(&mut self, now: Instant) -> (f32, bool) {
        let elapsed = self
            .last_frame_at
            .map(|t| now.saturating_duration_since(t).as_secs_f32())
            .unwrap_or(self.frame_interval_secs);
        let alpha = compute_linear_blend_alpha(
            self.enabled,
            self.has_prev_frame,
            self.is_playing,
            elapsed,
            self.frame_interval_secs,
        );
        let changed = (alpha - self.last_rendered_alpha).abs() > 1e-4;
        self.last_rendered_alpha = alpha;
        (alpha, changed)
    }

    /// True while playback is actively interpolating between two frames and needs continuous repaints.
    pub(super) fn needs_continuous_repaint(&self) -> bool {
        self.enabled && self.is_playing
    }
}

#[cfg(test)]
#[path = "../../tests/playback/frame_blend_tests.rs"]
mod tests;
