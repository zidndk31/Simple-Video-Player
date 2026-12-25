use std::sync::{Arc, Mutex};
use std::time::Instant;

pub(super) const MAX_POOLED_FRAMES: usize = 4;

/// Recycled planar frame allocations shared between the decoder thread and the GPU renderer.
pub type FramePool = Arc<Mutex<Vec<Vec<u8>>>>;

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

pub(super) fn acquire_frame_buffer(pool: &Mutex<Vec<Vec<u8>>>, len: usize) -> Vec<u8> {
    if let Ok(mut list) = pool.lock() {
        list.retain(|buf| buf.len() == len);
        if let Some(buf) = list.pop() {
            return buf;
        }
    }
    vec![0u8; len]
}

pub(super) fn release_frame_buffer(pool: &Mutex<Vec<Vec<u8>>>, buf: Vec<u8>) {
    if let Ok(mut list) = pool.lock() {
        if list.len() < MAX_POOLED_FRAMES {
            list.push(buf);
        }
    }
}

/// Shared playback clock synchronized across video, audio, and UI threads.
pub(super) struct SharedClock {
    pub(super) playing: bool,
    pub(super) base_pos: f64,
    pub(super) anchor: Instant,
    pub(super) speed: f64,
    pub(super) duration: f64,
}

impl SharedClock {
    pub(super) fn new(duration: f64, speed: f64) -> Self {
        Self {
            playing: false,
            base_pos: 0.0,
            anchor: Instant::now(),
            speed,
            duration,
        }
    }

    pub(super) fn current_pos(&self) -> f64 {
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

    pub(super) fn pause(&mut self) {
        if self.playing {
            self.base_pos = self.current_pos();
            self.playing = false;
        }
    }

    pub(super) fn play(&mut self) {
        if !self.playing {
            self.anchor = Instant::now();
            self.playing = true;
        }
    }

    pub(super) fn reset_to(&mut self, pos: f64, playing: bool) {
        self.base_pos = if self.duration > 0.0 {
            pos.clamp(0.0, self.duration)
        } else {
            pos.max(0.0)
        };
        self.anchor = Instant::now();
        self.playing = playing;
    }

    pub(super) fn set_speed(&mut self, speed: f64) {
        self.base_pos = self.current_pos();
        self.anchor = Instant::now();
        self.speed = speed;
    }
}
