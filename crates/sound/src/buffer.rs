use anyhow::Result;

use crate::SAMPLE_RATE;

// A break in the timestamps longer than this is not filled with silence.
const MAX_GAP: i64 = 60 * SAMPLE_RATE as i64;
// Smaller differences are rounding in the timestamps.
const MIN_GAP: i64 = SAMPLE_RATE as i64 / 50;

/// Decoded sound that waits to be read, with every sample at its time. Positions count sample
/// pairs from the first picture (or first sound).
#[derive(Default)]
pub struct SoundBuffer {
    /// Samples from `position` on.
    samples: Vec<f32>,
    position: i64,
    /// Sample pairs still to drop from what is decoded next.
    skip: i64,
    /// Whether the timestamps have placed the buffer since the last seek.
    is_placed: bool,
}

impl SoundBuffer {
    /// Empty, for sound from a position on.
    pub fn at(position: i64) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }

    /// How many samples can be read.
    pub fn ready(&self) -> usize {
        self.samples.len()
    }

    /// Adds a decoded block that starts at `micros`, if its time is known. `append` writes its
    /// samples at the end of the buffer.
    pub fn add(
        &mut self,
        micros: Option<i64>,
        append: impl FnOnce(&mut Vec<f32>) -> Result<()>,
    ) -> Result<()> {
        if let Some(micros) = micros {
            let start = (i128::from(micros) * i128::from(SAMPLE_RATE) / 1_000_000) as i64;
            let expected = self.position + self.samples.len() as i64 / 2 - self.skip;
            let gap = start.saturating_sub(expected);

            if !self.is_placed {
                // The first sound after a seek is placed exactly; a late start is silence.
                let silence = start.saturating_sub(self.position).clamp(0, MAX_GAP);
                self.samples.resize(silence as usize * 2, 0.0);
                self.skip = self.position.saturating_sub(start).max(0);
                self.is_placed = true;
            } else if gap > MIN_GAP && gap <= MAX_GAP {
                self.samples
                    .resize(self.samples.len() + gap as usize * 2, 0.0);
            }
        }

        let start = self.samples.len();
        append(&mut self.samples)?;

        let skipped = (self.skip as usize).min((self.samples.len() - start) / 2);
        self.samples.drain(start..start + skipped * 2);
        self.skip -= skipped as i64;

        Ok(())
    }

    /// Fills `samples`, with silence where nothing is left, and returns how many sample pairs it
    /// had.
    pub fn take(&mut self, samples: &mut [f32]) -> usize {
        let count = samples.len().min(self.samples.len());
        samples[..count].copy_from_slice(&self.samples[..count]);
        samples[count..].fill(0.0);
        self.samples.drain(..count);
        self.position += count as i64 / 2;

        count / 2
    }
}
