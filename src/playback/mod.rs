//! Video and audio playback domain: engine lifecycle, A/V clock & frame pool, decoders, seeking, and OpenGL rendering.

mod clock;
mod decoder;
mod engine;
mod fsr;
mod gl_shaders;
mod seek;
mod video_gl;
mod yuv_color;

#[cfg(test)]
pub use clock::yuv420p_frame_len;
pub use engine::PlayerEngine;
pub use fsr::FsrStatus;
pub use video_gl::{build_paint_callback, YuvGlRenderer};

#[cfg(test)]
#[path = "../../tests/playback/engine_tests.rs"]
mod tests;
