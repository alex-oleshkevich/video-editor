mod buffer;
mod duck;
mod mixer;
mod source;
mod stretch;
mod swoosh;
mod waveform;

pub use buffer::SoundBuffer;
pub use mixer::{AudioMixer, Role};
pub use source::{Denoise, SoundFile};
pub use waveform::{PEAKS_PER_SECOND, waveform};

/// Stereo f32, interleaved.
pub const SAMPLE_RATE: u32 = 48_000;
