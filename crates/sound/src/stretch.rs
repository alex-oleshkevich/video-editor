use std::f32::consts::PI;
use std::path::Path;

use anyhow::Result;

use crate::SAMPLE_RATE;
use crate::source::SoundFile;

// Sample pairs. Windows of two hops (40 ms) follow speech, and the search of 10 ms to each side
// covers a whole period of a low voice.
const HOP: i64 = SAMPLE_RATE as i64 / 50;
const SEARCH: i64 = SAMPLE_RATE as i64 / 100;
// The alignment starts again every second, so a seek gives the same samples as a play from the
// start. `atempo` of FFmpeg does not, which is why this is not it.
const ANCHOR_HOPS: i64 = 50;
// The search looks at every fourth sample first, then around the best one.
const COARSE: i64 = 4;
const CHUNK_PAIRS: usize = 4096;

/// The sound of one source at the speed of its clip, with the pitch kept: windows of the source
/// are laid over each other, each moved a little to where it continues the one before it (WSOLA).
/// Positions count sample pairs after the speed change.
pub(crate) struct Stretched<F> {
    reader: F,
    speed_percent: u32,
    /// Source samples from `input_start` on.
    input: Vec<f32>,
    input_start: i64,
    chunk: Vec<f32>,
    /// The hop that comes next, and where in the source the window before it starts.
    hop: i64,
    previous: i64,
    ready: Vec<f32>,
    /// Where the source ends, once it was read that far.
    source_end: Option<i64>,
}

impl<F: SoundFile> Stretched<F> {
    /// `None` when the file has no sound.
    pub(crate) fn open(path: &Path, speed_percent: u32) -> Result<Option<Self>> {
        Ok(F::open(path)?.map(|reader| Self {
            reader,
            speed_percent,
            input: Vec::new(),
            input_start: 0,
            chunk: vec![0.0; CHUNK_PAIRS * 2],
            hop: 0,
            previous: 0,
            ready: Vec::new(),
            source_end: None,
        }))
    }

    pub(crate) fn position_of(&self, source_micros: i64) -> i64 {
        let position = i128::from(source_micros) * i128::from(SAMPLE_RATE) * 100
            / (1_000_000 * i128::from(self.speed_percent));

        position as i64
    }

    pub(crate) fn seek(&mut self, position: i64) -> Result<()> {
        if self.speed_percent == 100 {
            return self.reader.seek(position);
        }

        let hop = position.div_euclid(HOP);
        let anchor = (hop - 1).div_euclid(ANCHOR_HOPS) * ANCHOR_HOPS;
        // At the end of the source a window starts this much before its nominal place at most.
        let held_back = self.nominal(anchor) - self.nominal(anchor - 1) + HOP;
        self.input_start = self.nominal(anchor) - held_back - SEARCH;
        self.source_end = None;
        self.reader.seek(self.input_start.max(0))?;
        self.input.clear();
        self.input
            .resize((-self.input_start).max(0) as usize * 2, 0.0);
        self.ready.clear();
        for earlier in anchor..hop {
            self.previous = self.place(earlier)?;
        }
        self.hop = hop;

        self.add_hop()?;
        self.ready.drain(..(position - hop * HOP) as usize * 2);

        Ok(())
    }

    /// Fills `samples` with what comes next; silence after the end.
    pub(crate) fn read(&mut self, samples: &mut [f32]) -> Result<()> {
        if self.speed_percent == 100 {
            self.reader.read(samples)?;
            return Ok(());
        }

        while self.ready.len() < samples.len() {
            self.add_hop()?;
        }
        samples.copy_from_slice(&self.ready[..samples.len()]);
        self.ready.drain(..samples.len());

        Ok(())
    }

    /// Where the window of a hop belongs in the source when nothing moves it.
    fn nominal(&self, hop: i64) -> i64 {
        (i128::from(hop + 1) * i128::from(HOP) * i128::from(self.speed_percent) / 100) as i64 - HOP
    }

    /// The latest place for the window of a hop: as long as the source has sound for the hop,
    /// neither the window nor the tail that fades out of it may run into the silence after it.
    fn latest(&self, hop: i64) -> i64 {
        let heard = self.nominal(hop - 1) + HOP;
        match self.source_end {
            Some(end) if heard < end => (end - 2 * HOP).max(0),
            _ => i64::MAX,
        }
    }

    fn add_hop(&mut self) -> Result<()> {
        let current = self.place(self.hop)?;
        for pair in 0..HOP {
            let fade_in = 0.5 - 0.5 * (PI * pair as f32 / HOP as f32).cos();
            for channel in 0..2 {
                let new = self.sample(current + pair, channel);
                let old = self.sample(self.previous + HOP + pair, channel);
                self.ready.push(old + (new - old) * fade_in);
            }
        }
        self.previous = current;
        self.hop += 1;

        Ok(())
    }

    /// Where the window of a hop starts, after the window at `previous`.
    fn place(&mut self, hop: i64) -> Result<i64> {
        let nominal = self.nominal(hop);
        if hop.rem_euclid(ANCHOR_HOPS) == 0 {
            self.load(nominal + 2 * HOP)?;
            return Ok(nominal.min(self.latest(hop)));
        }

        // The last window before an anchor also has to lead into the anchor's window.
        let anchor = ((hop + 1).rem_euclid(ANCHOR_HOPS) == 0).then(|| self.nominal(hop + 1));
        let continuation = self.previous + HOP;
        self.load(
            anchor
                .unwrap_or(0)
                .max(nominal + SEARCH + HOP)
                .max(continuation)
                + HOP,
        )?;
        let latest = self.latest(hop);
        let nominal = nominal.min(latest);
        let anchor = anchor.map(|anchor| anchor.min(self.latest(hop + 1)));
        let end_of_search = (nominal + SEARCH).min(latest);
        self.forget(continuation.min(nominal - SEARCH));
        let score = |start: i64| {
            let into_anchor = anchor.map_or(0.0, |anchor| self.likeness(start + HOP, anchor));
            self.likeness(start, continuation) + into_anchor
        };

        let mut best = (score(nominal), nominal);
        let mut try_start = |start: i64| {
            let score = score(start);
            if score > best.0 {
                best = (score, start);
            }
            best.1
        };
        let mut coarse = nominal;
        for start in (nominal - SEARCH..=end_of_search).step_by(COARSE as usize) {
            coarse = try_start(start);
        }
        let mut fine = coarse;
        let around =
            (coarse - COARSE + 1).max(nominal - SEARCH)..(coarse + COARSE).min(end_of_search + 1);
        for start in around {
            fine = try_start(start);
        }

        Ok(fine)
    }

    /// How alike one hop of the source is at two places, whatever the loudness of the first.
    fn likeness(&self, start: i64, target: i64) -> f32 {
        let mut product = 0.0;
        let mut energy = f32::EPSILON;
        for pair in (0..HOP).step_by(COARSE as usize) {
            let found = self.sample(start + pair, 0) + self.sample(start + pair, 1);
            let wanted = self.sample(target + pair, 0) + self.sample(target + pair, 1);
            product += found * wanted;
            energy += found * found;
        }

        product / energy.sqrt()
    }

    fn sample(&self, pair: i64, channel: usize) -> f32 {
        let index = (pair - self.input_start) as usize * 2 + channel;

        self.input.get(index).copied().unwrap_or(0.0)
    }

    /// Reads the source up to the sample pair `end`.
    fn load(&mut self, end: i64) -> Result<()> {
        while self.input_start + (self.input.len() as i64 / 2) < end {
            let count = self.reader.read(&mut self.chunk)?;
            if count < CHUNK_PAIRS && self.source_end.is_none() {
                let read = self.input.len() / 2 + count;
                self.source_end = Some(self.input_start + read as i64);
            }
            self.input.extend_from_slice(&self.chunk);
        }

        Ok(())
    }

    fn forget(&mut self, before: i64) {
        let pairs = (before - self.input_start).clamp(0, self.input.len() as i64 / 2);
        self.input.drain(..pairs as usize * 2);
        self.input_start += pairs;
    }
}
