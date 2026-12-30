use std::sync::Arc;

use editor_core::{Item, Operation};
use gpui::{Context, Window};

use super::Session;

/// Both ends in their order, inside the video and at least a frame apart.
pub fn range_within(one: i64, other: i64, duration: i64) -> Option<(i64, i64)> {
    if duration <= 0 {
        return None;
    }
    let start = one.min(other).clamp(0, duration - 1);

    Some((start, one.max(other).clamp(start + 1, duration)))
}

impl Session {
    /// The stretch of the video picked on the timeline, the end left out.
    pub fn range(&self) -> Option<(i64, i64)> {
        self.range
    }

    pub fn select_range(&mut self, from: i64, to: i64, cx: &mut Context<Self>) {
        if let Some(range) = range_within(from, to, self.video().duration()) {
            self.select(None, cx);
            self.range = Some(range);
            cx.notify();
        }
    }

    /// Whether there was a range to clear.
    pub fn clear_range(&mut self, cx: &mut Context<Self>) -> bool {
        let had_range = self.range.take().is_some();
        if had_range {
            cx.notify();
        }

        had_range
    }

    pub fn start_range_at_playhead(&mut self, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        let kept = self.range.map(|(_, end)| end).filter(|end| *end > frame);
        let end = kept.unwrap_or_else(|| self.video().duration());

        self.select_range(frame, end, cx);
    }

    pub fn end_range_at_playhead(&mut self, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        let start = self
            .range
            .map(|(start, _)| start)
            .filter(|start| *start < frame);

        self.select_range(start.unwrap_or(0), frame, cx);
    }

    /// Cuts the clips at both edges and selects what is between them.
    pub fn split_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, to)) = self.range else {
            return;
        };
        if let Some(operation) = self.video().split_at_edges(from, to) {
            let before = self.project().clone();
            self.apply(operation, window, cx);
            // A refused cut keeps the range.
            if Arc::ptr_eq(&before, self.project()) {
                return;
            }
        }
        let inside = self
            .video()
            .placed_clips()
            .filter(|placed| placed.start >= from && placed.end() <= to)
            .map(|placed| Item::Clip(placed.clip.clip_id))
            .collect();
        self.pick(inside, cx);
    }

    /// Takes the range out of the video. The playhead goes to where it began.
    pub fn delete_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, to)) = self.range else {
            return;
        };
        let before = self.project().clone();
        let operation = Operation::CutRanges {
            video_id: self.video_id(),
            ranges: vec![(from, to)],
        };
        self.apply(operation, window, cx);
        if Arc::ptr_eq(&before, self.project()) {
            return;
        }
        self.range = None;
        self.playback
            .update(cx, |playback, cx| playback.seek(from, window, cx));
    }
}
