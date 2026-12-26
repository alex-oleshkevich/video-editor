use std::sync::Arc;

use editor_core::TimeBase;
use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use serde::{Deserialize, Serialize};

use super::measure::{BLOCK, BLOCK_MICROS};

const WINDOW: usize = 1024;
// Bins below this carry the kick drum, about 200 Hz.
const LOW_BINS: usize = 5;
// Raises soft onsets before the logarithm.
const COMPRESSION: f32 = 100.0;
// Beats per minute, as blocks between two beats.
const MIN_PERIOD: usize = 6000 / 200;
const MAX_PERIOD: usize = 6000 / 60;
// Tempos near this are preferred over their half and double.
const USUAL_PERIOD: f32 = 6000.0 / 120.0;
// An onset counts by how far it stands out of this many blocks around it.
const AROUND: usize = 50;
// Below this self-similarity the sound has no steady beat.
const MIN_CONFIDENCE: f32 = 0.3;
// How much a beat off the tempo costs.
const TIGHTNESS: f32 = 100.0;
const BEATS_PER_BAR: usize = 4;

/// Times in ticks of the analysis time base.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Beats {
    pub tempo_bpm: f32,
    pub beats: Vec<i64>,
    /// The first beat of each bar of four: a guess from the bass.
    pub downbeats: Vec<i64>,
}

/// How much new sound starts in each block.
pub(super) struct Onsets {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    previous: Vec<f32>,
    all: Vec<f32>,
    low: Vec<f32>,
}

impl Onsets {
    pub(super) fn new() -> Self {
        let fft = RealFftPlanner::new().plan_fft_forward(WINDOW);

        Self {
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            previous: vec![0.0; WINDOW / 2 + 1],
            window: vec![0.0; WINDOW],
            all: Vec::new(),
            low: Vec::new(),
            fft,
        }
    }

    pub(super) fn push(&mut self, block: &[f32]) {
        self.window.copy_within(BLOCK.., 0);
        self.window[WINDOW - BLOCK..].copy_from_slice(block);
        for (index, (input, sample)) in self.input.iter_mut().zip(&self.window).enumerate() {
            let phase = std::f32::consts::TAU * index as f32 / WINDOW as f32;
            *input = sample * (0.5 - 0.5 * phase.cos());
        }
        // The buffers come from the plan, so the sizes match.
        if self.fft.process(&mut self.input, &mut self.output).is_err() {
            return;
        }

        let (mut all, mut low) = (0.0, 0.0);
        for (bin, (value, previous)) in self.output.iter().zip(&mut self.previous).enumerate() {
            let magnitude = (1.0 + COMPRESSION * value.norm() / WINDOW as f32).ln();
            let rise = (magnitude - *previous).max(0.0);
            *previous = magnitude;
            all += rise;
            if bin < LOW_BINS {
                low += rise;
            }
        }
        self.all.push(all);
        self.low.push(low);
    }

    pub(super) fn beats(self, time_base: TimeBase) -> Option<Beats> {
        let onsets = normalized(&self.all)?;
        let period = period(&onsets)?;
        let blocks = track(&onsets, period);
        let (&first, &last) = (blocks.first()?, blocks.last()?);
        if blocks.len() < BEATS_PER_BAR {
            return None;
        }

        // An onset is in the newest block of its window, on average in the middle of it.
        let ticks = |block: usize| {
            time_base.micros_to_ticks(block as i64 * BLOCK_MICROS + BLOCK_MICROS / 2)
        };
        let bass = |phase: usize| -> f32 {
            blocks
                .iter()
                .skip(phase)
                .step_by(BEATS_PER_BAR)
                .map(|&block| self.low[block])
                .sum()
        };
        let downbeat = (0..BEATS_PER_BAR)
            .max_by(|&a, &b| bass(a).total_cmp(&bass(b)))
            .unwrap_or(0);

        Some(Beats {
            tempo_bpm: 6000.0 * (blocks.len() - 1) as f32 / (last - first) as f32,
            beats: blocks.iter().map(|&block| ticks(block)).collect(),
            downbeats: blocks
                .iter()
                .skip(downbeat)
                .step_by(BEATS_PER_BAR)
                .map(|&block| ticks(block))
                .collect(),
        })
    }
}

/// What stands out of its surroundings, smoothed so a tempo between two whole blocks still
/// lines up, in units of the spread.
fn normalized(onsets: &[f32]) -> Option<Vec<f32>> {
    let mean = onsets.iter().sum::<f32>() / onsets.len().max(1) as f32;
    let spread = (onsets.iter().map(|x| (x - mean).powi(2)).sum::<f32>()
        / onsets.len().max(1) as f32)
        .sqrt();
    if spread <= f32::EPSILON {
        return None;
    }

    let at = |index: usize| {
        let around = &onsets[index.saturating_sub(AROUND)..onsets.len().min(index + AROUND)];
        let usual = around.iter().sum::<f32>() / around.len() as f32;
        (onsets[index] - usual).max(0.0) / spread
    };
    let smoothed = (0..onsets.len())
        .map(|index| {
            let before = at(index.saturating_sub(1));
            let after = at((index + 1).min(onsets.len() - 1));
            0.25 * before + 0.5 * at(index) + 0.25 * after
        })
        .collect();

    Some(smoothed)
}

fn period(onsets: &[f32]) -> Option<usize> {
    if onsets.len() < MAX_PERIOD * BEATS_PER_BAR {
        return None;
    }

    // Without the mean taken off, any two stretches of positive numbers look alike.
    let mean = onsets.iter().sum::<f32>() / onsets.len() as f32;
    let energy: f32 = onsets.iter().map(|x| (x - mean).powi(2)).sum();
    let similarity = |lag: usize| {
        onsets[lag..]
            .iter()
            .zip(onsets)
            .map(|(a, b)| (a - mean) * (b - mean))
            .sum::<f32>()
            / energy
    };
    let preference = |lag: usize| (-0.5 * (lag as f32 / USUAL_PERIOD).log2().powi(2)).exp();
    let (period, similar) = (MIN_PERIOD..=MAX_PERIOD)
        .map(|lag| (lag, similarity(lag)))
        .max_by(|a, b| (a.1 * preference(a.0)).total_cmp(&(b.1 * preference(b.0))))?;

    (similar >= MIN_CONFIDENCE).then_some(period)
}

/// The chain of blocks with strong onsets that stays closest to `period` apart.
fn track(onsets: &[f32], period: usize) -> Vec<usize> {
    let mut score = onsets.to_vec();
    let mut from = vec![None; onsets.len()];
    for at in 0..onsets.len() {
        let earliest = at.saturating_sub(period * 2);
        let latest = at.saturating_sub(period / 2);
        let best = (earliest..latest)
            .map(|before| {
                let stretch = ((at - before) as f32 / period as f32).ln();
                (before, score[before] - TIGHTNESS * stretch * stretch)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((before, value)) = best
            && value > 0.0
        {
            score[at] += value;
            from[at] = Some(before);
        }
    }

    let tail = onsets.len().saturating_sub(period);
    let mut at = (tail..onsets.len()).max_by(|&a, &b| score[a].total_cmp(&score[b]));
    let mut blocks = Vec::new();
    while let Some(block) = at {
        blocks.push(block);
        at = from[block];
    }
    blocks.reverse();

    // The chain runs on through silence at both ends; those beats are not heard.
    let heard = |block: &usize| onsets[*block] > 1.0;
    let start = blocks.iter().position(heard).unwrap_or(blocks.len());
    let end = blocks
        .iter()
        .rposition(heard)
        .map_or(start, |last| last + 1);

    blocks[start..end].to_vec()
}
