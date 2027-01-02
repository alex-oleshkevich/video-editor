use std::f32::consts::PI;
use std::sync::Arc;

use anyhow::Result;
use editor_sound::Denoise;
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// Sample pairs. Windows of 20 ms; the pre-roll of the mixer holds a whole number of steps.
const WINDOW: usize = 960;
const STEP: usize = WINDOW / 4;
/// How often the squared windows cover each sample.
const COVERAGE: f32 = 2.0;
/// The power of the noise. This one takes away as much as the filter of the desktop does, within
/// 1 dB on speech.
const NOISE: f32 = 0.0005;
/// Noise goes down by 20 dB at most.
const MIN_GAIN: f32 = 0.1;
/// How much of the last step stays in the measure of a tone, against a noise that twitters.
const MEMORY: f32 = 0.98;

/// Keeps the tones that are louder than steady noise and turns the others down.
pub struct Denoiser {
    forward: Arc<dyn RealToComplex<f32>>,
    backward: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    input: Vec<[f32; 2]>,
    sides: [Side; 2],
    block: Vec<f32>,
    tones: Vec<Complex32>,
}

/// The left or the right channel.
struct Side {
    /// How far each tone stood out of the noise in the last step.
    kept: Vec<f32>,
    /// The windows laid over each other so far.
    output: Vec<f32>,
}

impl Denoise for Denoiser {
    const DELAY: i64 = (WINDOW - STEP) as i64;

    fn new() -> Result<Self> {
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(WINDOW);
        let side = || Side {
            kept: vec![0.0; WINDOW / 2 + 1],
            output: vec![0.0; WINDOW],
        };

        Ok(Self {
            backward: planner.plan_fft_inverse(WINDOW),
            window: (0..WINDOW)
                .map(|at| (PI * at as f32 / WINDOW as f32).sin())
                .collect(),
            input: vec![[0.0; 2]; WINDOW - STEP],
            sides: [side(), side()],
            block: vec![0.0; WINDOW],
            tones: forward.make_output_vec(),
            forward,
        })
    }

    fn filter(&mut self, samples: &[f32], cleaned: &mut Vec<f32>) -> Result<()> {
        self.input.extend_from_slice(samples.as_chunks::<2>().0);

        let mut start = 0;
        while start + WINDOW <= self.input.len() {
            for channel in 0..2 {
                self.clean(start, channel)?;
            }
            let [left, right] = &mut self.sides;
            for (left, right) in left.output.iter().zip(&right.output).take(STEP) {
                cleaned.extend([left, right]);
            }
            for side in [left, right] {
                side.output.drain(..STEP);
                side.output.resize(WINDOW, 0.0);
            }
            start += STEP;
        }
        self.input.drain(..start);

        Ok(())
    }
}

impl Denoiser {
    fn clean(&mut self, start: usize, channel: usize) -> Result<()> {
        let side = &mut self.sides[channel];
        let pairs = &self.input[start..];
        for ((value, pair), window) in self.block.iter_mut().zip(pairs).zip(&self.window) {
            *value = pair[channel] * window;
        }
        self.forward.process(&mut self.block, &mut self.tones)?;

        let noise = NOISE * WINDOW as f32 / 2.0;
        for (tone, kept) in self.tones.iter_mut().zip(&mut side.kept) {
            let power = tone.norm_sqr() / noise;
            let signal = MEMORY * *kept + (1.0 - MEMORY) * (power - 1.0).max(0.0);
            let gain = (signal / (1.0 + signal)).max(MIN_GAIN);
            *kept = gain * gain * power;
            *tone *= gain;
        }

        self.backward.process(&mut self.tones, &mut self.block)?;
        let scale = 1.0 / (WINDOW as f32 * COVERAGE);
        for ((sum, value), window) in side.output.iter_mut().zip(&self.block).zip(&self.window) {
            *sum += value * window * scale;
        }

        Ok(())
    }
}
