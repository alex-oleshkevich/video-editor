use std::f64::consts::PI;
use std::ops::Range;
use std::path::Path;

use anyhow::{Result, ensure};
use editor_core::MediaId;
use editor_sound::{SAMPLE_RATE, SoundBuffer, SoundFile};

use crate::denoise::Denoiser;

const MAX_RATE: u32 = 384_000;
/// Source samples to each side of an output sample, at a rate up to that of the output.
const REACH: u32 = 16;
// Decoding starts this far before a seek target, so the first samples are whole.
const PREROLL_MICROS: i64 = 100_000;
/// How loud FFmpeg puts a channel from the middle or the back into both sides.
const SHARED: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// What a decoder says about a block of sound.
pub struct Block {
    /// The time of its first sample from the first picture (or first sound) of the file.
    pub micros: i64,
    pub rate: u32,
    pub channels: usize,
}

/// Sound as the decoder of the phone gives it, in blocks.
pub trait BlockDecoder: Send + Sized {
    /// `None` when the file has no sound.
    fn open(path: &Path) -> Result<Option<Self>>;

    /// The next block starts at `micros` or before.
    fn seek(&mut self, micros: i64) -> Result<()>;

    /// Puts the next block into `samples`, with its channels interleaved. `None` after the last.
    fn next(&mut self, samples: &mut Vec<f32>) -> Result<Option<Block>>;
}

/// The sound of a file from blocks, for the mixer.
pub struct BlockSound<D> {
    decoder: D,
    block: Vec<f32>,
    pairs: Vec<[f32; 2]>,
    resampler: Option<Resampler>,
    buffer: SoundBuffer,
    is_ended: bool,
}

impl<D: BlockDecoder> SoundFile for BlockSound<D> {
    type Denoiser = Denoiser;

    fn open(path: &Path) -> Result<Option<Self>> {
        Ok(D::open(path)?.map(|decoder| Self {
            decoder,
            block: Vec::new(),
            pairs: Vec::new(),
            resampler: None,
            buffer: SoundBuffer::default(),
            is_ended: false,
        }))
    }

    fn seek(&mut self, position: i64) -> Result<()> {
        let micros = (i128::from(position) * 1_000_000 / i128::from(SAMPLE_RATE)) as i64;
        self.decoder.seek((micros - PREROLL_MICROS).max(0))?;
        self.resampler = None;
        self.buffer = SoundBuffer::at(position);
        self.is_ended = false;

        Ok(())
    }

    fn read(&mut self, samples: &mut [f32]) -> Result<usize> {
        while self.buffer.ready() < samples.len() && !self.is_ended {
            self.decode()?;
        }

        Ok(self.buffer.take(samples))
    }

    fn words(_: &Path, _: MediaId, _: &Path) -> Option<Vec<Range<i64>>> {
        None
    }
}

impl<D: BlockDecoder> BlockSound<D> {
    fn decode(&mut self) -> Result<()> {
        self.block.clear();
        let Some(block) = self.decoder.next(&mut self.block)? else {
            self.is_ended = true;
            let Some(resampler) = &mut self.resampler else {
                return Ok(());
            };
            return self.buffer.add(None, |buffer| {
                resampler.finish(buffer);
                Ok(())
            });
        };
        ensure!(
            (1..=MAX_RATE).contains(&block.rate) && block.channels > 0,
            "a sound of an impossible format"
        );

        self.pairs.clear();
        self.pairs
            .extend(self.block.chunks_exact(block.channels).map(as_stereo));
        let resampler = match &mut self.resampler {
            Some(resampler) if resampler.rate == block.rate => resampler,
            slot => slot.insert(Resampler::new(block.rate, SAMPLE_RATE)),
        };

        self.buffer.add(Some(block.micros), |buffer| {
            resampler.convert(&self.pairs, buffer);
            Ok(())
        })
    }
}

/// Mixes as FFmpeg does. The bass channel is left out.
fn as_stereo(channels: &[f32]) -> [f32; 2] {
    match *channels {
        [middle] => [middle * SHARED; 2],
        [left, right, middle] => [left + middle * SHARED, right + middle * SHARED],
        [left, right, back_left, back_right] => {
            [left + back_left * SHARED, right + back_right * SHARED]
        }
        [left, right, middle, _, back_left, back_right] => [
            left + (middle + back_left) * SHARED,
            right + (middle + back_right) * SHARED,
        ],
        [
            left,
            right,
            middle,
            _,
            back_left,
            back_right,
            side_left,
            side_right,
        ] => [
            left + (middle + back_left + side_left) * SHARED,
            right + (middle + back_right + side_right) * SHARED,
        ],
        [left, right, ..] => [left, right],
        [] => [0.0; 2],
    }
}

/// Changes the sample rate with a windowed sinc.
pub(crate) struct Resampler {
    rate: u32,
    /// One output sample is `step` source samples of `phases` parts each.
    step: usize,
    phases: usize,
    /// For each phase the weights of the source samples around an output sample.
    weights: Vec<f32>,
    taps: usize,
    /// Source samples from the first one that the next output sample needs.
    input: Vec<[f32; 2]>,
    /// The part of a source sample at which the next output sample is.
    phase: usize,
}

impl Resampler {
    pub(crate) fn new(rate: u32, output_rate: u32) -> Self {
        let shared = greatest_common_divisor(rate, output_rate);
        let phases = output_rate / shared;
        // A lower rate cannot hold the highest tones, so they go before they turn into others.
        let cutoff = (f64::from(output_rate) / f64::from(rate)).min(1.0);
        let reach = if rate == output_rate {
            0
        } else {
            REACH * rate.div_ceil(output_rate)
        };
        let taps = 2 * reach as usize + 1;

        let mut weights = Vec::with_capacity(phases as usize * taps);
        for phase in 0..phases {
            let past = f64::from(phase) / f64::from(phases);
            let row =
                (0..taps).map(|tap| weight(tap as f64 - f64::from(reach) - past, reach, cutoff));
            let sum: f64 = row.clone().sum();
            weights.extend(row.map(|weight| (weight / sum) as f32));
        }

        Self {
            rate,
            step: (rate / shared) as usize,
            phases: phases as usize,
            weights,
            taps,
            input: vec![[0.0; 2]; reach as usize],
            phase: 0,
        }
    }

    pub(crate) fn convert(&mut self, pairs: &[[f32; 2]], output: &mut Vec<f32>) {
        self.input.extend_from_slice(pairs);

        let mut first = 0;
        while first + self.taps <= self.input.len() {
            let weights = &self.weights[self.phase * self.taps..][..self.taps];
            let mut sum = [0.0; 2];
            for (pair, weight) in self.input[first..].iter().zip(weights) {
                sum[0] += pair[0] * weight;
                sum[1] += pair[1] * weight;
            }
            output.extend(sum);

            let next = self.phase + self.step;
            first += next / self.phases;
            self.phase = next % self.phases;
        }
        self.input.drain(..first);
    }

    /// The last samples, which waited for those after them.
    pub(crate) fn finish(&mut self, output: &mut Vec<f32>) {
        self.convert(&vec![[0.0; 2]; self.taps / 2], output);
    }
}

/// The weight of a source sample `at` samples from the output sample.
fn weight(at: f64, reach: u32, cutoff: f64) -> f64 {
    let sinc = |x: f64| {
        if x == 0.0 {
            1.0
        } else {
            (PI * x).sin() / (PI * x)
        }
    };
    let window = (PI * at / (2.0 * f64::from(reach) + 2.0)).cos();

    sinc(at * cutoff) * window * window
}

fn greatest_common_divisor(left: u32, right: u32) -> u32 {
    if right == 0 {
        left
    } else {
        greatest_common_divisor(right, left % right)
    }
}
