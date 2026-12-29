use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, ensure};
use editor_core::{MediaId, TimeBase, VideoFrame};

use super::cache::MAX_CACHE_BYTES;
use super::{Guide, MASK_SIDE, MaskCache, between, refined};
use crate::decoder::Decoder;
use crate::picture::upright;
use crate::priority::lower_priority;
use crate::raw::Scaler;

// The model sees every third picture of the source; motion fills the two between.
const MODEL_EVERY: usize = 3;
// Finer than any source rate an export asks for, so no frame of the range is stepped over.
const STEPS_PER_SECOND: i64 = 120;
const JOB_NICENESS: i32 = 10;
// Stretches the model may be ahead of the filling, each a few megabytes of pictures.
const FILL_QUEUE: usize = 2;
const PIXELS: usize = MASK_SIDE * MASK_SIDE;

// Two models in memory at once would double the peak, so jobs take turns.
static TURN: Mutex<()> = Mutex::new(());

/// Picture in, mask out.
pub trait Matting {
    /// `rgb` is an upright picture squashed to [`MASK_SIDE`] squared; the mask has that size.
    fn mask(&mut self, rgb: &[u8]) -> Result<Vec<u8>>;
}

/// The part of a source file that a video shows cut out.
pub struct UsedRange {
    pub media_id: MediaId,
    pub path: PathBuf,
    pub time_base: TimeBase,
    /// First and last shown position, in ticks of the source.
    pub from: i64,
    pub to: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct CutOutProgress {
    pub share: f32,
    /// `None` until something was made to measure the speed by.
    pub left: Option<Duration>,
}

struct Small {
    ticks: i64,
    rgb: Vec<u8>,
    guide: Guide,
}

/// The last picture the model or the cache answered for.
struct Key {
    guide: Guide,
    mask: Vec<u8>,
}

/// The pictures between two keys, filled while the model works on the next key.
struct Stretch {
    before: Arc<Key>,
    after: Arc<Key>,
    waiting: Vec<Small>,
}

/// Makes the masks of the ranges that are not in the cache, on a thread of low priority. Runs for
/// minutes; one job works at a time. `false` when it was cancelled; what was made stays.
pub fn make_masks(
    cache: &MaskCache,
    ranges: &[UsedRange],
    model: &mut (dyn Matting + Send),
    cancel: &AtomicBool,
    progress: &mut (dyn FnMut(CutOutProgress) + Send),
) -> Result<bool> {
    thread::scope(|scope| {
        let work = scope.spawn(|| {
            // Threads the model and the filling start inherit it.
            lower_priority(JOB_NICENESS);
            take_turn(cache, ranges, model, cancel, progress)
        });

        work.join()
            .map_err(|_| anyhow!("the cut-out stopped working"))?
    })
}

fn take_turn(
    cache: &MaskCache,
    ranges: &[UsedRange],
    model: &mut dyn Matting,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(CutOutProgress),
) -> Result<bool> {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    // Pictures from the cache and the loading of the model say nothing about the speed.
    let mut measured = None;
    cache.trim(MAX_CACHE_BYTES);

    for (at, range) in ranges.iter().enumerate() {
        let mut report = |share_of_range: f32, has_modelled: bool| {
            let share = (at as f32 + share_of_range) / ranges.len() as f32;
            if has_modelled {
                measured.get_or_insert_with(|| (Instant::now(), share));
            }
            let left =
                measured
                    .filter(|&(_, from)| share > from)
                    .map(|(since, from): (Instant, f32)| {
                        since.elapsed().mul_f32((1.0 - share) / (share - from))
                    });
            progress(CutOutProgress { share, left });
        };
        let (sender, stretches) = mpsc::sync_channel(FILL_QUEUE);
        let media_id = range.media_id;
        let is_walked = thread::scope(|scope| {
            let filler = scope.spawn(move || fill(cache, media_id, stretches, cancel));
            let mut run = Run {
                cache,
                media_id,
                model: &mut *model,
                last: None,
                waiting: Vec::new(),
                filler: sender,
                has_modelled: false,
            };
            let walked = run.walk(range, cancel, &mut report);
            // Closes the channel, so the filler ends once it has emptied it.
            drop(run);
            // Its error says why the walk could not hand a stretch over, so it comes first.
            filler
                .join()
                .map_err(|_| anyhow!("filling the masks failed"))??;
            walked
        })?;
        if !is_walked || cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        report(1.0, false);
    }

    Ok(true)
}

struct Run<'a> {
    cache: &'a MaskCache,
    media_id: MediaId,
    model: &'a mut dyn Matting,
    last: Option<Arc<Key>>,
    filler: SyncSender<Stretch>,
    /// Pictures after the last key, waiting for the next one.
    waiting: Vec<Small>,
    has_modelled: bool,
}

impl Run<'_> {
    fn walk(
        &mut self,
        range: &UsedRange,
        cancel: &AtomicBool,
        report: &mut dyn FnMut(f32, bool),
    ) -> Result<bool> {
        let mut decoder = Decoder::open(&range.path)?;
        let step = range
            .time_base
            .micros_to_ticks(1_000_000 / STEPS_PER_SECOND);
        let length = (range.to - range.from).max(1) as f32;
        let mut scaler = None;
        let mut shown = None;
        let mut count = 0;
        let mut position = range.from;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let picture = decoder.frame_at(position)?;
            if shown != Some(picture.ticks) {
                shown = Some(picture.ticks);
                let small = Small::new(&mut scaler, &picture)?;
                if count % MODEL_EVERY == 0 {
                    self.reach(small)?;
                } else {
                    self.waiting.push(small);
                }
                count += 1;
                report((position - range.from) as f32 / length, self.has_modelled);
            }
            if position >= range.to {
                break;
            }
            position = (position + step.max(1)).min(range.to);
        }
        // The last picture has no later one to move towards, so the model answers for it.
        if let Some(small) = self.waiting.pop() {
            self.reach(small)?;
        }

        Ok(true)
    }

    /// Answers for a key picture, then hands over the pictures between it and the one before.
    fn reach(&mut self, picture: Small) -> Result<()> {
        let mask = match self.cache.load(self.media_id, picture.ticks) {
            Some(mask) => mask.values,
            None => {
                let mask = self.model.mask(&picture.rgb)?;
                self.has_modelled = true;
                ensure!(
                    mask.len() == PIXELS,
                    "the model gave a mask of another size"
                );
                self.cache.save(
                    self.media_id,
                    picture.ticks,
                    &refined(&mask, &picture.guide),
                )?;
                mask
            }
        };
        let key = Arc::new(Key {
            guide: picture.guide,
            mask,
        });

        let waiting = std::mem::take(&mut self.waiting);
        if let Some(before) = self.last.replace(key.clone()) {
            let stretch = Stretch {
                before,
                after: key,
                waiting,
            };
            self.filler.send(stretch).ok().context("filling stopped")?;
        }

        Ok(())
    }
}

fn fill(
    cache: &MaskCache,
    media_id: MediaId,
    stretches: Receiver<Stretch>,
    cancel: &AtomicBool,
) -> Result<()> {
    for stretch in stretches {
        // What is queued after a cancel is dropped, not filled.
        if !cancel.load(Ordering::Relaxed) {
            stretch.fill(cache, media_id)?;
        }
    }

    Ok(())
}

impl Stretch {
    /// Each picture on its own thread.
    fn fill(&self, cache: &MaskCache, media_id: MediaId) -> Result<()> {
        let (before, after) = (&self.before, &self.after);
        let steps = (self.waiting.len() + 1) as f32;

        thread::scope(|scope| {
            let filled: Vec<_> = self
                .waiting
                .iter()
                .enumerate()
                .filter(|(_, small)| cache.load(media_id, small.ticks).is_none())
                .map(|(at, small)| {
                    scope.spawn(move || {
                        let mask = between(
                            &small.guide,
                            (&before.guide, &before.mask),
                            (&after.guide, &after.mask),
                            (at + 1) as f32 / steps,
                        );
                        cache.save(media_id, small.ticks, &mask)
                    })
                })
                .collect();

            filled.into_iter().try_for_each(|thread| {
                thread
                    .join()
                    .map_err(|_| anyhow!("filling a mask failed"))?
            })
        })
    }
}

impl Small {
    fn new(scaler: &mut Option<Scaler>, picture: &VideoFrame) -> Result<Self> {
        let side = MASK_SIDE as u32;
        let bgra = upright(scaler, picture, side, side)?;
        let (pixels, _) = bgra.as_chunks::<4>();
        let rgb = pixels.iter().flat_map(|&[b, g, r, _]| [r, g, b]).collect();
        // Rec. 709 weights in 256ths.
        let luma: Vec<u8> = pixels
            .iter()
            .map(|&[b, g, r, _]| {
                ((54 * u32::from(r) + 183 * u32::from(g) + 19 * u32::from(b)) >> 8) as u8
            })
            .collect();

        Ok(Self {
            ticks: picture.ticks,
            rgb,
            guide: Guide::new(&luma),
        })
    }
}
