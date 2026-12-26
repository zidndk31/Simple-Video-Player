//! Video and audio playback domain: engine lifecycle, A/V clock & frame pool, decoders, seeking, and OpenGL rendering.

mod clock;
mod decoder;
mod engine;
mod frame_blend;
mod fsr;
mod gl_shaders;
mod memc;
mod memc_shaders;
mod seek;
mod video_gl;
mod yuv_color;

#[cfg(test)]
pub use clock::yuv420p_frame_len;
pub use engine::PlayerEngine;
#[cfg(test)]
pub use frame_blend::compute_linear_blend_alpha;
pub use frame_blend::InterpolationStatus;
pub use fsr::FsrStatus;
pub use video_gl::{build_paint_callback, YuvGlRenderer};

#[cfg(test)]
#[path = "../../tests/playback/engine_tests.rs"]
mod tests;
