use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;

use anyhow::Result;

use crate::SAMPLE_RATE;
use crate::source::{SoundFile, SourceSound};

const DUCKED_GAIN: f32 = 0.25;
/// Sample pairs between two points of the gain, counted from the start of the timeline.
const GRID: i64 = 128;
// The music falls before the word and comes back slowly, so it does not pump between words.
const ATTACK: i64 = SAMPLE_RATE as i64 / 5;
const HOLD: i64 = SAMPLE_RATE as i64 * 3 / 5;
const RELEASE: i64 = SAMPLE_RATE as i64;
/// 20 ms of sample pairs, counted from the start of the timeline: a seek finds the same blocks.
const BLOCK: i64 = SAMPLE_RATE as i64 / 50;
// -40 dB of full scale.
const SPOKEN_LEVEL: f32 = 0.01;

/// The sound of a voice without a transcript, read a little ahead of the music.
pub(crate) struct Listener<F: SoundFile> {
    path: PathBuf,
    start: i64,
    end: i64,
    source_micros: i64,
    speed_percent: u32,
    gain: f32,
    is_denoised: bool,
    sound: Option<SourceSound<F>>,
    /// How far the voice is heard.
    heard: i64,
    spoken: VecDeque<Range<i64>>,
}

impl<F: SoundFile> Listener<F> {
    pub fn new(
        path: PathBuf,
        (start, end): (i64, i64),
        (source_micros, speed_percent): (i64, u32),
        gain: f32,
        is_denoised: bool,
    ) -> Self {
        Self {
            path,
            start,
            end,
            source_micros,
            speed_percent,
            gain,
            is_denoised,
            sound: None,
            heard: 0,
            spoken: VecDeque::new(),
        }
    }

    fn reset(&mut self) {
        self.sound = None;
        self.spoken.clear();
    }

    /// Finds where the voice speaks between `from` and `to`.
    fn listen(&mut self, from: i64, to: i64, block: &mut Vec<f32>) -> Result<()> {
        let from = from.max(self.start) / BLOCK * BLOCK;
        let to = to.min(self.end);
        if from >= to {
            self.reset();
            return Ok(());
        }

        if self.sound.is_none() || self.heard < from {
            let first = from.max(self.start);
            let at = (self.source_micros, first - self.start);
            self.sound = SourceSound::open(&self.path, self.speed_percent, at, self.is_denoised)?;
            if self.sound.is_none() {
                self.end = self.start;
                return Ok(());
            }
            self.heard = first;
            self.spoken.clear();
        }

        while self.heard < to {
            let until = ((self.heard / BLOCK + 1) * BLOCK).min(self.end);
            block.resize((until - self.heard) as usize * 2, 0.0);
            if let Some(sound) = &mut self.sound {
                sound.read(block)?;
            }
            let power = block.iter().map(|sample| sample * sample).sum::<f32>();
            if (power / block.len() as f32).sqrt() * self.gain > SPOKEN_LEVEL {
                join(&mut self.spoken, self.heard..until);
            }
            self.heard = until;
        }
        while self.spoken.front().is_some_and(|range| range.end < from) {
            self.spoken.pop_front();
        }

        Ok(())
    }
}

fn join(spoken: &mut VecDeque<Range<i64>>, next: Range<i64>) {
    match spoken.back_mut() {
        Some(last) if next.start <= last.end => last.end = last.end.max(next.end),
        _ => spoken.push_back(next),
    }
}

/// Lowers the music that asks for it while somebody speaks.
pub(crate) struct Ducker<F: SoundFile> {
    /// From transcripts, sorted by start and not overlapping.
    words: Vec<Range<i64>>,
    listeners: Vec<Listener<F>>,
    block: Vec<f32>,
}

impl<F: SoundFile> Ducker<F> {
    pub fn new(mut words: Vec<Range<i64>>, listeners: Vec<Listener<F>>) -> Self {
        words.sort_by_key(|word| word.start);
        let mut joined = VecDeque::new();
        for word in words {
            join(&mut joined, word);
        }

        Self {
            words: joined.into(),
            listeners,
            block: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.listeners.iter_mut().for_each(Listener::reset);
    }

    /// Hears what the gain of `from..to` depends on.
    pub fn prepare(&mut self, from: i64, to: i64) -> Result<()> {
        for listener in &mut self.listeners {
            let window = (from - HOLD - RELEASE).max(0);
            listener.listen(window, to.saturating_add(ATTACK), &mut self.block)?;
        }

        Ok(())
    }

    /// Lowers the music that starts at the sample pair `from`. The ramps do not depend on where a
    /// piece of the mix begins, so a seek gives the samples of a whole run.
    pub fn apply(&self, samples: &mut [f32], from: i64) {
        let (mut at, mut rest) = (from, samples);
        while !rest.is_empty() {
            let point = at / GRID * GRID;
            let (start, end) = (self.gain(point), self.gain(point + GRID));
            let pairs = ((point + GRID - at) as usize).min(rest.len() / 2);
            let (now, later) = rest.split_at_mut(pairs * 2);
            for (index, pair) in now.chunks_mut(2).enumerate() {
                let way = (at - point + index as i64) as f32 / GRID as f32;
                let gain = start + (end - start) * way;
                pair.iter_mut().for_each(|sample| *sample *= gain);
            }
            (at, rest) = (at + pairs as i64, later);
        }
    }

    /// What the music is multiplied by at a sample pair.
    fn gain(&self, at: i64) -> f32 {
        let first = self
            .words
            .partition_point(|word| word.end + HOLD + RELEASE <= at);
        let words = self.words[first..]
            .iter()
            .take_while(|word| word.start - ATTACK <= at);
        let heard = self
            .listeners
            .iter()
            .flat_map(|listener| listener.spoken.iter());
        let amount = words
            .chain(heard)
            .map(|range| amount(range, at))
            .fold(0.0, f32::max);

        1.0 - amount * (1.0 - DUCKED_GAIN)
    }
}

/// From 0 away from the voice to 1 inside it.
fn amount(spoken: &Range<i64>, at: i64) -> f32 {
    let amount = if at < spoken.start {
        1.0 - (spoken.start - at) as f32 / ATTACK as f32
    } else {
        1.0 - (at - spoken.end - HOLD) as f32 / RELEASE as f32
    };

    amount.clamp(0.0, 1.0)
}
