use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result};
use editor_core::MediaId;

use crate::SAMPLE_RATE;
use crate::stretch::Stretched;

/// The filter hears this much before the first sample that is used.
const PREROLL: i64 = SAMPLE_RATE as i64;
// A start on this grid gives the filter the same blocks after a seek as from the beginning.
const GRID: i64 = SAMPLE_RATE as i64 / 10;
const CHUNK_PAIRS: usize = 4096;

/// The decoder of a platform: the sound of one file in stereo at `SAMPLE_RATE`. A position counts
/// sample pairs from the first picture (or first sound).
pub trait SoundFile: Send + Sized {
    type Denoiser: Denoise;

    /// `None` when the file has no sound.
    fn open(path: &Path) -> Result<Option<Self>>;

    fn seek(&mut self, position: i64) -> Result<()>;

    /// Fills `samples` from the current position, with silence after the end, and returns how many
    /// sample pairs the file had.
    fn read(&mut self, samples: &mut [f32]) -> Result<usize>;

    /// When the words of a source are said, in its microseconds. `None` without a transcript.
    fn words(project_dir: &Path, media_id: MediaId, source: &Path) -> Option<Vec<Range<i64>>>;
}

/// Removes steady noise from sound that comes in blocks.
pub trait Denoise: Send + Sized {
    /// The filter gives each sample back this many sample pairs late.
    const DELAY: i64;

    fn new() -> Result<Self>;

    /// Appends what is clean so far to `cleaned`.
    fn filter(&mut self, samples: &[f32], cleaned: &mut Vec<f32>) -> Result<()>;
}

/// The sound of one source from a position on, cleaned of steady noise when asked.
pub(crate) struct SourceSound<F: SoundFile> {
    reader: Stretched<F>,
    cleaner: Option<Cleaner<F::Denoiser>>,
}

struct Cleaner<D> {
    denoiser: D,
    ready: Vec<f32>,
    /// Sample pairs of the warm-up and of the delay that are still to drop.
    skip: i64,
    chunk: Vec<f32>,
}

impl<F: SoundFile> SourceSound<F> {
    /// `None` when the file has no sound. `position` counts like the positions of the reader,
    /// `offset` sample pairs after `source_micros`.
    pub fn open(
        path: &Path,
        speed_percent: u32,
        (source_micros, offset): (i64, i64),
        is_denoised: bool,
    ) -> Result<Option<Self>> {
        let Some(mut reader) = Stretched::open(path, speed_percent)? else {
            return Ok(None);
        };
        let position = reader.position_of(source_micros) + offset;
        if !is_denoised {
            reader.seek(position)?;
            return Ok(Some(Self {
                reader,
                cleaner: None,
            }));
        }

        let start = (position - PREROLL).max(0) / GRID * GRID;
        reader.seek(start)?;

        Ok(Some(Self {
            reader,
            cleaner: Some(Cleaner {
                denoiser: F::Denoiser::new()?,
                ready: Vec::new(),
                skip: position - start + F::Denoiser::DELAY,
                chunk: vec![0.0; CHUNK_PAIRS * 2],
            }),
        }))
    }

    /// Fills `samples` with what comes next; silence after the end.
    pub fn read(&mut self, samples: &mut [f32]) -> Result<()> {
        let Some(cleaner) = &mut self.cleaner else {
            self.reader.read(samples)?;
            return Ok(());
        };

        while cleaner.ready.len() < samples.len() {
            self.reader.read(&mut cleaner.chunk)?;
            cleaner
                .denoiser
                .filter(&cleaner.chunk, &mut cleaner.ready)
                .context("cannot remove noise")?;
            let dropped = cleaner.skip.min(cleaner.ready.len() as i64 / 2);
            cleaner.ready.drain(..dropped as usize * 2);
            cleaner.skip -= dropped;
        }
        samples.copy_from_slice(&cleaner.ready[..samples.len()]);
        cleaner.ready.drain(..samples.len());

        Ok(())
    }
}
