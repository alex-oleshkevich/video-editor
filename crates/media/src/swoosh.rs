use editor_core::TransitionKind;

use crate::audio::SAMPLE_RATE;

const RESONANCE: f32 = 0.7;
const STEREO_SPREAD: i64 = 7919;

/// The sound of a transition: filtered noise that rises and falls in pitch and loudness. It is
/// made, not read from a file. Positions count sample pairs on the timeline.
pub(crate) struct Swoosh {
    pub start: i64,
    pub end: i64,
    from_hertz: f32,
    to_hertz: f32,
    gain: f32,
    channels: [Filter; 2],
}

#[derive(Clone, Copy, Default)]
struct Filter {
    low: f32,
    band: f32,
}

impl Swoosh {
    pub(crate) fn new(kind: TransitionKind, start: i64, end: i64) -> Self {
        let (from_hertz, to_hertz, gain) = match kind {
            TransitionKind::Dissolve => (300.0, 900.0, 0.12),
            TransitionKind::Push => (500.0, 2800.0, 0.22),
            TransitionKind::ThroughBlack => (900.0, 150.0, 0.14),
            TransitionKind::ThroughWhite => (400.0, 3000.0, 0.16),
            TransitionKind::SlideOver => (500.0, 2000.0, 0.2),
            TransitionKind::ZoomOut => (3500.0, 200.0, 0.28),
            TransitionKind::Whip => (600.0, 4500.0, 0.3),
            TransitionKind::Rotate => (300.0, 2200.0, 0.22),
            TransitionKind::Glitch => (1500.0, 4000.0, 0.2),
            TransitionKind::Pixels => (900.0, 1800.0, 0.16),
            TransitionKind::Circle => (350.0, 1500.0, 0.16),
            TransitionKind::Wipe => (400.0, 2000.0, 0.2),
            TransitionKind::Zoom => (200.0, 3500.0, 0.28),
            TransitionKind::Blur => (250.0, 1200.0, 0.16),
            TransitionKind::Flash => (3000.0, 200.0, 0.28),
        };

        Self {
            start,
            end,
            from_hertz,
            to_hertz,
            gain,
            channels: [Filter::default(); 2],
        }
    }

    pub(crate) fn reset(&mut self) {
        self.channels = [Filter::default(); 2];
    }

    /// Adds the sound to stereo samples that begin at `position` on the timeline.
    pub(crate) fn add_to(&mut self, samples: &mut [f32], position: i64) {
        let length = (self.end - self.start) as f32;

        for (pair, at) in samples.as_chunks_mut::<2>().0.iter_mut().zip(position..) {
            if !(self.start..self.end).contains(&at) {
                continue;
            }

            let progress = (at - self.start) as f32 / length;
            let hertz = self.from_hertz * (self.to_hertz / self.from_hertz).powf(progress);
            let loudness = (std::f32::consts::PI * progress).sin().powi(2) * self.gain;
            let speed = 2.0 * (std::f32::consts::PI * hertz / SAMPLE_RATE as f32).sin();

            for ((sample, filter), channel) in pair.iter_mut().zip(&mut self.channels).zip(0..) {
                let noise = noise(at + channel * STEREO_SPREAD);
                filter.low += speed * filter.band;
                let high = noise - filter.low - RESONANCE * filter.band;
                filter.band += speed * high;
                *sample += filter.band * loudness;
            }
        }
    }
}

/// From -1 to 1, the same for the same position, so the preview sounds like the export.
fn noise(position: i64) -> f32 {
    let mixed = (position as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mixed = (mixed ^ (mixed >> 32)).wrapping_mul(0xD6E8_FEB8_6659_FD93);

    (mixed >> 40) as f32 / (1 << 23) as f32 - 1.0
}
