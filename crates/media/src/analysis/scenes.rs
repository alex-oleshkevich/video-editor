use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use editor_core::MediaKind;
use editor_speech::{Span, check_cancel};

use super::Scene;
use super::measure::{PictureSums, Sample};
use crate::decoder::Decoder;
use crate::probe::ProbedMedia;

// Finer than any frame interval up to 240 fps, so no picture is stepped over.
const STEP_MICROS: i64 = 4_000;
// Past the stated length, this long without a new picture is the end.
const END_MICROS: i64 = 10_000_000;
// A day; a file that lies about its length cannot ask for more.
const MAX_MICROS: i64 = 24 * 3600 * 1_000_000;
// Frames on each side a change is compared with.
const WINDOW: usize = 8;
// A picture that comes back within this many frames was a flash, not a cut.
const FLASH_FRAMES: usize = 4;
// Mean change of a cell, the sum of its three channels.
const MIN_CHANGE: f32 = 30.0;
// A cut changes this many times more than the frames around it; a fast pan does not.
const CHANGE_RATIO: f32 = 3.0;

pub(super) fn find(
    path: &Path,
    media: &ProbedMedia,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<Scene>> {
    let mut decoder = Decoder::open(path)?;
    let mut detector = Detector::default();
    let time_base = media.time_base;

    if media.kind == MediaKind::Image {
        detector.push(0, Sample::new(&*decoder.frame_at(0)?));
        return Ok(detector.finish(0));
    }

    let step = time_base.micros_to_ticks(STEP_MICROS).max(1);
    let end_wait = time_base.micros_to_ticks(END_MICROS);
    let limit = time_base.micros_to_ticks(MAX_MICROS);
    let duration = media.duration.min(limit);
    let (mut position, mut last_ticks, mut last_new) = (0, None, 0);
    let mut interval = step;

    while position <= limit && (position <= duration || position - last_new <= end_wait) {
        check_cancel(cancel)?;
        let picture = decoder.frame_at(position)?;

        if last_ticks != Some(picture.ticks) {
            if let Some(last) = last_ticks {
                interval = picture.ticks.saturating_sub(last).max(1);
            }
            last_ticks = Some(picture.ticks);
            last_new = position;
            detector.push(picture.ticks, Sample::new(&picture));
            progress((position as f32 / duration.max(1) as f32).min(1.0));
        }
        position += step;
    }

    let last = last_ticks.unwrap_or(0);

    Ok(detector.finish(duration.max(last.saturating_add(interval))))
}

#[derive(Default)]
struct Detector {
    frames: VecDeque<(i64, Sample)>,
    /// The next frame of `frames` to judge.
    next: usize,
    scenes: Vec<Scene>,
    start: i64,
    sums: PictureSums,
}

impl Detector {
    fn push(&mut self, ticks: i64, sample: Sample) {
        self.frames.push_back((ticks, sample));
        while self.next + WINDOW < self.frames.len() {
            self.judge();
        }
    }

    fn finish(mut self, end: i64) -> Vec<Scene> {
        while self.next < self.frames.len() {
            self.judge();
        }
        self.close(end);

        self.scenes
    }

    fn judge(&mut self) {
        let is_cut = self.is_cut(self.next);
        let ticks = self.frames[self.next].0;
        if is_cut {
            self.close(ticks);
        }

        let previous = (!is_cut && self.next > 0).then(|| &self.frames[self.next - 1].1);
        self.sums.add(&self.frames[self.next].1, previous);
        self.next += 1;

        if self.next > WINDOW {
            self.frames.pop_front();
            self.next -= 1;
        }
    }

    fn close(&mut self, end: i64) {
        self.scenes.push(Scene {
            span: Span {
                start: self.start,
                end,
            },
            picture: std::mem::take(&mut self.sums).measures(),
            sound: None,
        });
        self.start = end;
    }

    fn change(&self, from: usize, to: usize) -> f32 {
        self.frames[from].1.difference(&self.frames[to].1)
    }

    fn is_cut(&self, at: usize) -> bool {
        if at == 0 || self.change(at - 1, at) < MIN_CHANGE {
            return false;
        }

        let count = self.frames.len();
        let around: Vec<f32> = (at.saturating_sub(WINDOW).max(1)..count.min(at + WINDOW))
            .filter(|&other| other != at)
            .map(|other| self.change(other - 1, other))
            .collect();
        let usual = around.iter().sum::<f32>() / around.len().max(1) as f32;
        if self.change(at - 1, at) < usual * CHANGE_RATIO {
            return false;
        }

        let comes_back =
            (at..count.min(at + FLASH_FRAMES)).any(|after| self.change(at - 1, after) < MIN_CHANGE);
        let came_back = (at.saturating_sub(FLASH_FRAMES)..at)
            .any(|before| self.change(before, at) < MIN_CHANGE);

        !comes_back && !came_back
    }
}
