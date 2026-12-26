use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use ebur128::{EbuR128, Mode};

use crate::audio::SAMPLE_RATE;
use crate::mixer::AudioMixer;

const TARGET_LUFS: f64 = -14.0;
// Under -1 dBTP with room for what a lossy encoder adds.
const CEILING_DB: f64 = -1.5;
// Silence with a little noise must not turn into a roar.
const MAX_GAIN_DB: f64 = 30.0;
// Five milliseconds of sample pairs share one limiter step.
const BLOCK_PAIRS: usize = SAMPLE_RATE as usize / 200;
// Gain change per block: a fall takes 10 ms, a recovery 100 ms.
const ATTACK_STEP: f32 = 0.5;
const RELEASE_STEP: f32 = 0.05;

/// One gain for the whole mix, and a limiter that knows every peak in advance.
pub struct Leveler {
    gain: f32,
    /// The limiter's gain at the start of each block.
    envelope: Vec<f32>,
    position: usize,
}

impl Leveler {
    /// Mixes the first `pairs` sample pairs to measure them and leaves the mixer at the start.
    /// `None` for silence, which has no loudness to change.
    pub fn measure(
        mixer: &mut AudioMixer,
        pairs: i64,
        is_cancelled: &AtomicBool,
    ) -> Result<Option<Self>> {
        let mut meter = meter(Mode::I | Mode::TRUE_PEAK)?;
        let mut peaks = Vec::new();
        for_each_block(mixer, pairs, is_cancelled, |block| {
            meter.add_frames_f32(block)?;
            let peak = meter.prev_true_peak(0)?.max(meter.prev_true_peak(1)?);
            peaks.push(peak as f32);
            Ok(())
        })?;
        let loudness = meter.loudness_global()?;
        if !loudness.is_finite() {
            return Ok(None);
        }

        let gain_db = (TARGET_LUFS - loudness).min(MAX_GAIN_DB);
        let mut leveler = Self::new(decibels(gain_db), &peaks);
        if leveler.envelope.iter().all(|&gain| gain >= 1.0) {
            return Ok(Some(leveler));
        }

        // The limiter takes some loudness away: measure what is left and make up for it.
        let mut meter = self::meter(Mode::I)?;
        let mut limited = Vec::new();
        for_each_block(mixer, pairs, is_cancelled, |block| {
            limited.clear();
            limited.extend_from_slice(block);
            leveler.apply(&mut limited);
            meter.add_frames_f32(&limited)?;
            Ok(())
        })?;
        let lost = TARGET_LUFS - meter.loudness_global()?;
        let gain_db = (gain_db + lost.max(0.0)).min(MAX_GAIN_DB);

        Ok(Some(Self::new(decibels(gain_db), &peaks)))
    }

    fn new(gain: f32, peaks: &[f32]) -> Self {
        let ceiling = decibels(CEILING_DB);
        let mut needed: Vec<f32> = peaks
            .iter()
            .map(|&peak| (ceiling / (peak * gain)).min(1.0))
            .collect();
        for index in 1..needed.len() {
            needed[index] = needed[index].min(needed[index - 1] + RELEASE_STEP);
        }
        for index in (1..needed.len()).rev() {
            needed[index - 1] = needed[index - 1].min(needed[index] + ATTACK_STEP);
        }

        // A point between two blocks takes the lower one, so the ramp inside a block never
        // rises above what that block allows.
        let envelope = (0..=needed.len())
            .map(|index| {
                let before = needed[index.saturating_sub(1).min(needed.len().saturating_sub(1))];
                before.min(*needed.get(index).unwrap_or(&before))
            })
            .collect();

        Self {
            gain,
            envelope,
            position: 0,
        }
    }

    /// Changes the next stretch of the mix, in the order it was measured.
    pub fn apply(&mut self, samples: &mut [f32]) {
        let last = self.envelope.len() - 1;
        for pair in samples.as_chunks_mut::<2>().0 {
            let block = self.position / BLOCK_PAIRS;
            let fraction = (self.position % BLOCK_PAIRS) as f32 / BLOCK_PAIRS as f32;
            let from = self.envelope[block.min(last)];
            let to = self.envelope[(block + 1).min(last)];
            let gain = self.gain * (from + (to - from) * fraction);
            pair[0] *= gain;
            pair[1] *= gain;
            self.position += 1;
        }
    }
}

fn meter(mode: Mode) -> Result<EbuR128> {
    Ok(EbuR128::new(2, SAMPLE_RATE, mode)?)
}

fn decibels(value: f64) -> f32 {
    10f64.powf(value / 20.0) as f32
}

fn for_each_block(
    mixer: &mut AudioMixer,
    pairs: i64,
    is_cancelled: &AtomicBool,
    mut read: impl FnMut(&[f32]) -> Result<()>,
) -> Result<()> {
    let mut block = vec![0.0; BLOCK_PAIRS * 2];
    let mut left = usize::try_from(pairs)?;

    mixer.seek(0)?;
    while left > 0 {
        if is_cancelled.load(Ordering::Relaxed) {
            bail!("the export was cancelled");
        }
        let count = left.min(BLOCK_PAIRS);
        mixer.fill(&mut block[..count * 2])?;
        read(&block[..count * 2])?;
        left -= count;
    }
    mixer.seek(0)
}
