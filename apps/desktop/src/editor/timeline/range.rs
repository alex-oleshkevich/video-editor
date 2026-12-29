//! The range of the video: drawn with the mouse, dragged by its edges, shown over the rows.

use gpui::{App, Bounds, Context, CursorStyle, Div, Pixels, Window, div, fill, prelude::*, px};

use super::{DRAG_START, Drag, HEADS_WIDTH, ROWS_TOP, RULER_TOP, Scale, TimelineView, area};
use crate::parts::span_text;
use crate::session::range_within;
use crate::theme;

const EDGE_REACH: f32 = 6.0;
pub(super) const BAR_HEIGHT: f32 = 18.0;
const BAR_RADIUS: f32 = 4.0;
const LINE_WIDTH: f32 = 2.0;
const GRIP_WIDTH: f32 = 2.0;
const GRIP_HEIGHT: f32 = 10.0;
const GRIP_INSET: f32 = 4.0;
/// The room one character of the times takes, and what the grips take beside them.
const TEXT_CHAR: f32 = 6.5;
const TEXT_ROOM: f32 = 24.0;
const DIMMED: f32 = 0.6;

/// What the view over the timeline needs to show the range.
#[derive(Clone, Copy, Default)]
pub(super) struct RangeMarks {
    pub range: Option<(i64, i64)>,
    pub video_end: i64,
    /// The next press on the timeline draws a range.
    pub is_ranging: bool,
}

impl TimelineView {
    pub fn toggle_range_tool(&mut self, cx: &mut Context<Self>) {
        self.is_ranging = !self.is_ranging;
        cx.notify();
    }

    /// Disarms the tool, or else clears the range. Whether there was either.
    pub fn drop_range(&mut self, cx: &mut Context<Self>) -> bool {
        if std::mem::take(&mut self.is_ranging) {
            cx.notify();
            return true;
        }

        self.session
            .update(cx, |session, cx| session.clear_range(cx))
    }

    /// Starts to draw a range, or to drag an edge of the one there is. `true` when the press is
    /// taken.
    pub(super) fn press_range(
        &mut self,
        (x, y): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if x < HEADS_WIDTH || y < RULER_TOP {
            return false;
        }
        let session = self.session.read(cx);
        let scale = self.scale(session.video());
        let away = |frame| (x - scale.x(frame)).abs();
        let other_edge = session.range().and_then(|(from, to)| {
            let (near, fixed) = if away(from) < away(to) {
                (from, to)
            } else {
                (to, from)
            };
            (away(near) <= EDGE_REACH).then_some(fixed)
        });
        if other_edge.is_none() && !self.is_ranging {
            return false;
        }
        let fixed = other_edge.unwrap_or_else(|| self.range_frame(x, &scale, cx));
        // An edge cannot snap to a playhead that runs.
        let playback = session.playback.clone();
        if playback.read(cx).is_playing() {
            playback.update(cx, |playback, cx| playback.toggle(window, cx));
        }
        self.drag = Some(Drag::Range {
            fixed,
            moving: fixed,
            from_x: x,
            has_started: false,
        });
        cx.notify();

        true
    }

    fn range_frame(&self, x: f32, scale: &Scale, cx: &App) -> i64 {
        let video = self.session.read(cx).video();
        let frame = scale.frame(x).clamp(0, video.duration());

        frame + self.snapped(&[frame], 0, &[], video, scale, cx)
    }

    /// Only the view over the timeline draws this: the session hears of the range on release.
    pub(super) fn drag_range(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(Drag::Range {
            fixed,
            from_x,
            has_started,
            ..
        }) = self.drag
        else {
            return;
        };
        if !has_started && (x - from_x).abs() < DRAG_START {
            return;
        }
        let video = self.session.read(cx).video();
        let duration = video.duration();
        let moving = self.range_frame(x, &self.scale(video), cx);
        self.drag = Some(Drag::Range {
            fixed,
            moving,
            from_x,
            has_started: true,
        });
        self.playhead.update(cx, |playhead, cx| {
            playhead.drawn_range = range_within(fixed, moving, duration);
            cx.notify();
        });
    }

    /// The tool works once: the release disarms it.
    pub(super) fn end_range(&mut self, range: Option<(i64, i64)>, cx: &mut Context<Self>) {
        self.is_ranging = false;
        self.playhead.update(cx, |playhead, cx| {
            playhead.drawn_range = None;
            cx.notify();
        });
        if let Some((fixed, moving)) = range {
            self.session
                .update(cx, |session, cx| session.select_range(fixed, moving, cx));
        }
    }
}

/// The rows outside the range are dimmed, and two lines go down from its ends.
pub(super) fn paint_range(
    bounds: Bounds<Pixels>,
    scale: &Scale,
    (from, to): (i64, i64),
    video_end: i64,
    window: &mut Window,
) {
    let height = f32::from(bounds.size.height);
    let rows_height = height - ROWS_TOP;
    let (left, right) = (scale.x(from), scale.x(to));
    for (start, end) in [(scale.x(0), left), (right, scale.x(video_end))] {
        let outside = area(bounds, start, ROWS_TOP, (end - start).max(0.0), rows_height);
        window.paint_quad(fill(outside, theme::background().opacity(DIMMED)));
    }

    let line_top = RULER_TOP + BAR_HEIGHT;
    for x in [left, right] {
        let line = area(
            bounds,
            x - LINE_WIDTH / 2.0,
            line_top,
            LINE_WIDTH,
            height - line_top,
        );
        window.paint_quad(fill(line, theme::accent()));
    }
}

/// The bar in the ruler, with the times when they fit and a grip at each end.
pub(super) fn range_bar(scale: &Scale, (from, to): (i64, i64)) -> Div {
    let left = scale.x(from) - LINE_WIDTH / 2.0;
    let width = scale.x(to) + LINE_WIDTH / 2.0 - left;
    let times = span_text(scale.frame_rate, from, to);
    let is_worded = times.chars().count() as f32 * TEXT_CHAR + TEXT_ROOM <= width;
    let grip = || {
        div()
            .absolute()
            .top_0()
            .h_full()
            .w(px(GRIP_INSET * 2.0 + GRIP_WIDTH))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                div()
                    .w(px(GRIP_WIDTH))
                    .h(px(GRIP_HEIGHT))
                    .bg(theme::white()),
            )
    };

    div()
        .absolute()
        .left(px(left))
        .top(px(RULER_TOP))
        .w(px(width))
        .h(px(BAR_HEIGHT))
        .rounded(px(BAR_RADIUS))
        .bg(theme::accent())
        .child(grip().left_0())
        .child(grip().right_0())
        .when(is_worded, |bar| {
            bar.flex()
                .items_center()
                .pl(px(TEXT_ROOM / 2.0))
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme::white())
                .whitespace_nowrap()
                .child(times)
        })
}
