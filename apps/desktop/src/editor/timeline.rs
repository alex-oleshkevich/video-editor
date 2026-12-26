mod blocks;
mod drag;
mod pointing;
mod rows;

use std::sync::Arc;

use editor_core::{
    ClipId, Edge, FrameRate, Item, Media, MediaKind, Operation, Overlay, TimeBase, TrackKind, Video,
};
use gpui::{
    App, Bounds, ContentMask, Context, Corners, CursorStyle, Div, DragMoveEvent, Entity,
    ExternalPaths, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, canvas, div, point,
    prelude::*, px, size,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::ContextMenuExt;

use super::EditText;
use super::crop;
use super::dragged::{DraggedFile, DraggedMedia};
use super::menus;
use super::track_heads;
use super::{CHAT_WIDTH, PANEL_RIGHT, RAIL_WIDTH};
use crate::language::tr;
use crate::parts::{
    BUTTON_SIZE, Slider, button, clock_text, icon, icon_button, plain_button, window_room,
};
use crate::playback::Playback;
use crate::session::{Panel, Session, loudest};
use crate::theme;
use drag::Dragged;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::tooltip::Tooltip;
use rows::{FILM_HEIGHT, Rows, RowsScroll};
pub use rows::{Row, Toward};

const GUTTER: f32 = 24.0;
const TOOLS_LEFT: f32 = 14.0;
/// A tool button without its label (paddings, icon, the gap to the next one) and the room one
/// letter of a label takes. The letter is the Russian one, the wider of the two.
const TOOL_CHROME: f32 = 48.0;
const TOOL_LETTER: f32 = 7.5;
/// Where time zero is: the heads of the tracks are left of it.
const START: f32 = 208.0;
const HEADS_WIDTH: f32 = START - 6.0;
const CONTROLS_TOP: f32 = 7.0;
const RULER_TOP: f32 = 42.0;
/// The rows of the tracks scroll under the tools and the ruler.
const ROWS_TOP: f32 = 70.0;
/// A selection frame and the drop mark reach a little over their row.
const MARK_OVERHANG: f32 = 4.0;
const OVERLAY_HANDLE: f32 = 10.0;
const PLAYHEAD_TOP: f32 = 43.0;
const MARKER_TOP: f32 = 56.0;
const HEAD_WIDTH: f32 = 10.0;
const HALF_GAP: f32 = 1.5;
const THUMBNAIL_WIDTH: f32 = 40.5;
const HANDLE_WIDTH: f32 = 10.0;
const MARK_SIZE: f32 = 22.0;
const MAX_NAME_CHARS: usize = 40;
const FRAME_BORDER: f32 = 2.0;
const BAR_STEP: f32 = 4.0;
/// A shorter piece of sound has room for its name only.
const NARROWEST_WAVE: f32 = 96.0;
const DRAG_START: f32 = 4.0;
const MIN_LABEL_GAP: f32 = 150.0;
const LABEL_WIDTH: f32 = 32.0;
const LABEL_SECONDS: [i64; 10] = [1, 2, 5, 10, 15, 30, 60, 300, 600, 1800];
const FIT_ZOOM: f32 = 0.42;
const ZOOM_RANGE: f32 = 64.0;
const ZOOM_STEP: f32 = 0.05;
const DEFAULT_SECONDS: f32 = 24.0;

/// Where time is on the screen.
#[derive(Clone, Copy)]
struct Scale {
    pixels_per_second: f32,
    scroll: f32,
    frame_rate: FrameRate,
}

impl Scale {
    fn x(&self, frame: i64) -> f32 {
        self.x_of_micros(self.frame_rate.frames_to_micros(frame))
    }

    fn x_of_micros(&self, micros: i64) -> f32 {
        START + micros as f32 / 1e6 * self.pixels_per_second - self.scroll
    }

    fn micros(&self, x: f32) -> i64 {
        (f64::from((x - START + self.scroll) / self.pixels_per_second) * 1e6) as i64
    }

    fn frame(&self, x: f32) -> i64 {
        self.frame_rate.micros_to_frames(self.micros(x))
    }

    fn frames_in(&self, width: f32) -> i64 {
        let micros = f64::from(width / self.pixels_per_second) * 1e6;
        self.frame_rate.nearest_frame(micros as i64)
    }
}

/// The video that filled the window at the default zoom. An edit does not change the scale under
/// the mouse, only a new clip that does not fit does.
#[derive(Default)]
struct Fitted {
    clips: usize,
    frames: i64,
}

enum Drag {
    Playhead,
    Trim {
        clip_id: ClipId,
        edge: Edge,
        from_x: f32,
        has_started: bool,
    },
    Clip {
        clip_id: ClipId,
        from_x: f32,
        x: f32,
    },
    /// A title or music: along time, and onto another track of its kind.
    Item {
        dragged: Dragged,
        /// The other selected ones of the kind.
        others: Vec<Dragged>,
        /// The rows as they were, so that a new track does not move them under the pointer.
        rows: Rows,
        edge: Option<Edge>,
        from: (f32, f32),
        has_started: bool,
    },
    /// A frame drawn over the empty timeline to select several.
    Frame {
        from: (f32, f32),
        to: (f32, f32),
    },
    /// `edge` is `None` while the whole overlay moves.
    Overlay {
        overlay: Box<Overlay>,
        /// The other selected overlays, as they were when the drag started.
        others: Vec<Overlay>,
        edge: Option<Edge>,
        from_x: f32,
        has_started: bool,
    },
}

struct Renaming {
    kind: TrackKind,
    track: u32,
    input: Entity<InputState>,
    _typed: Subscription,
}

pub struct TimelineView {
    session: Entity<Session>,
    playhead: Entity<PlayheadView>,
    play_controls: Entity<PlayControls>,
    zoom: f32,
    fitted: Fitted,
    scroll: f32,
    /// How far the rows are scrolled down.
    rows_scroll: RowsScroll,
    /// Where a drag has got to since the last frame.
    pointer: Option<Point<Pixels>>,
    width: f32,
    height: f32,
    /// The track whose name is being typed.
    renaming: Option<Renaming>,
    origin: Point<Pixels>,
    drag: Option<Drag>,
    /// A press on one of several selected, with where it was.
    pressed: Option<(Item, f32)>,
    /// Where a dragged file would land.
    dropping: Option<f32>,
    is_snapping: bool,
    _session_changed: Subscription,
}

impl TimelineView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();
        let timeline = cx.entity();

        Self {
            playhead: cx.new(|cx| PlayheadView::new(playback.clone(), &timeline, cx)),
            play_controls: cx.new(|cx| PlayControls::new(playback, cx)),
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            zoom: FIT_ZOOM,
            fitted: Fitted::default(),
            scroll: 0.0,
            rows_scroll: RowsScroll::default(),
            pointer: None,
            width: 0.0,
            height: 0.0,
            renaming: None,
            origin: Point::default(),
            drag: None,
            pressed: None,
            dropping: None,
            is_snapping: true,
        }
    }

    pub(super) fn rename_track(
        &mut self,
        kind: TrackKind,
        track: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = track_heads::track_name(self.session.read(cx).video(), kind, track);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let typed = cx.subscribe_in(&input, window, |timeline, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                timeline.end_rename(window, cx);
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some(Renaming {
            kind,
            track,
            input,
            _typed: typed,
        });
        cx.notify();
    }

    fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let written = renaming.input.read(cx).value();
        self.session.update(cx, |session, cx| {
            let video = session.video();
            let (kind, index) = (renaming.kind, renaming.track);
            let mut track = video.tracks.get(kind, index);
            let shown = track_heads::track_name(video, kind, index);
            let written: String = written.trim().chars().take(MAX_NAME_CHARS).collect();
            if written == shown.as_ref() {
                return;
            }
            track.name = written;
            let operation = Operation::SetTrack {
                video_id: session.video_id(),
                kind,
                index,
                track,
            };
            session.apply(operation, window, cx);
        });
        cx.notify();
    }

    fn rows(&self, cx: &App) -> Rows {
        Rows::of(self.session.read(cx).video())
    }

    /// From a point of the timeline to the rows.
    fn content_y(&self, y: f32) -> f32 {
        y - ROWS_TOP + self.rows_scroll.offset.get()
    }

    fn screen_y(&self, row: Row) -> f32 {
        ROWS_TOP + row.top - self.rows_scroll.offset.get()
    }

    fn max_scroll_y(&self, rows: &Rows) -> f32 {
        (rows.height - (self.height - ROWS_TOP)).max(0.0)
    }

    fn wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let (mut across, mut down) = (f32::from(delta.x), f32::from(delta.y));
        if event.modifiers.secondary(cx) {
            let distance = if down == 0.0 { across } else { down };
            self.zoom_by(if distance > 0.0 { 1 } else { -1 }, cx);
            return;
        }
        if event.modifiers.shift && across == 0.0 {
            (across, down) = (down, 0.0);
        }
        if across != 0.0 {
            self.scroll_by(-across, cx);
        }
        let before = self.rows_scroll.offset.get();
        let scroll_y = (before - down).clamp(0.0, self.max_scroll_y(&self.rows(cx)));
        if scroll_y != before {
            self.rows_scroll.offset.set(scroll_y);
            cx.notify();
        }
    }

    /// Moves the selection with the keys, and scrolls to what it lands on. With nothing selected
    /// it takes the clip under the playhead.
    pub fn move_selection(&mut self, toward: Toward, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let rows = self.rows(cx);
        let item = match session.picked().first() {
            Some(from) => rows.neighbor(video, *from, toward),
            None => {
                let frame = session.playback.read(cx).frame();
                video.items().into_iter().find(|item| {
                    matches!(item, Item::Clip(_))
                        && video.span(*item).is_some_and(|(_, end)| frame < end)
                })
            }
        };
        let Some(item) = item else {
            return;
        };

        let scale = self.scale(video);
        if let Some((start, _)) = video.span(item) {
            let x = scale.x(start);
            if !(START..self.width - GUTTER).contains(&x) {
                self.scroll = (self.scroll + x - START).clamp(0.0, self.max_scroll(video));
            }
        }
        if let Some(row) = rows.of_item(video, item) {
            let lowest = row.top + row.height - (self.height - ROWS_TOP);
            let offset = self.rows_scroll.offset.get();
            self.rows_scroll.offset.set(offset.min(row.top).max(lowest));
        }

        self.session
            .update(cx, |session, cx| session.select_item(item, cx));
        cx.notify();
    }

    pub fn toggle_snapping(&mut self, cx: &mut Context<Self>) {
        self.is_snapping = !self.is_snapping;
        cx.notify();
    }

    /// Shows the whole video again.
    pub fn fit(&mut self, cx: &mut Context<Self>) {
        let video = self.session.read(cx).video();
        self.fitted = Fitted {
            clips: video.clips.len(),
            frames: video.duration(),
        };
        self.zoom = FIT_ZOOM;
        self.scroll = 0.0;
        cx.notify();
    }

    fn scale(&self, video: &Video) -> Scale {
        let seconds = video.frame_rate.frames_to_micros(self.fitted.frames) as f32 / 1e6;
        let seconds = if seconds > 0.0 {
            seconds
        } else {
            DEFAULT_SECONDS
        };
        let fitting = (self.width - START - GUTTER).max(1.0) / seconds;

        Scale {
            pixels_per_second: fitting * ZOOM_RANGE.powf(self.zoom - FIT_ZOOM),
            scroll: self.scroll,
            frame_rate: video.frame_rate,
        }
    }

    fn max_scroll(&self, video: &Video) -> f32 {
        let scale = Scale {
            scroll: 0.0,
            ..self.scale(video)
        };
        (scale.x(video.duration()) + GUTTER - self.width).max(0.0)
    }

    pub fn zoom_by(&mut self, steps: i32, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom + steps as f32 * ZOOM_STEP, cx);
    }

    /// The playhead keeps its place on the screen.
    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let micros = session.playback.read(cx).micros();
        let video = session.video();
        let before = self.scale(video).x_of_micros(micros);

        self.zoom = zoom.clamp(0.0, 1.0);
        let moved = self.scale(video).x_of_micros(micros) - before;
        self.scroll = (self.scroll + moved).clamp(0.0, self.max_scroll(video));
        cx.notify();
    }

    fn scroll_by(&mut self, distance: f32, cx: &mut Context<Self>) {
        let max_scroll = self.max_scroll(self.session.read(cx).video());
        let scroll = (self.scroll + distance).clamp(0.0, max_scroll);
        if scroll != self.scroll {
            self.scroll = scroll;
            cx.notify();
        }
    }

    fn seek_to(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let frame = self.scale(session.video()).frame(x);
        let playback = session.playback.clone();
        playback.update(cx, |playback, cx| playback.seek(frame, window, cx));
    }

    fn place(&self, position: Point<Pixels>) -> (f32, f32) {
        let place = position - self.origin;
        (place.x.into(), place.y.into())
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (x, y) = self.place(event.position);

        if event.click_count == 2
            && let Some(item @ (Item::Title(_) | Item::Caption(_))) =
                self.item_at((x, y), self.session.read(cx))
        {
            self.session
                .update(cx, |session, cx| session.select_item(item, cx));
            // The field on the video takes the focus, so the press must not move it back.
            window.prevent_default();
            window.dispatch_action(Box::new(EditText), cx);
            return;
        }
        if self.press_on_several(event, window, cx) {
            return;
        }
        if y < ROWS_TOP {
            if y >= RULER_TOP {
                self.drag = Some(Drag::Playhead);
                self.seek_to(x, window, cx);
            }
            return;
        }
        let Some(item) = self.item_at((x, y), self.session.read(cx)) else {
            return;
        };
        match item {
            Item::Clip(clip_id) => self.press_clip(clip_id, x, window, cx),
            Item::Overlay(_) => {
                self.grab_overlay(x, window, cx);
            }
            Item::Title(_) | Item::Music(_) | Item::Caption(_) => {
                self.press_item(item, (x, y), window, cx);
            }
        }
    }

    fn press_item(
        &mut self,
        item: Item,
        (x, y): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        let Some(dragged) = Dragged::of(video, item) else {
            return;
        };
        let (start, duration) = dragged.span();
        // Only the one that is already selected shows edges to pull.
        let edge = if !session.picked().contains(&item) {
            None
        } else if x < scale.x(start) + OVERLAY_HANDLE {
            Some(Edge::Start)
        } else if x >= scale.x(start + duration) - OVERLAY_HANDLE {
            Some(Edge::End)
        } else {
            None
        };
        self.drag = Some(Drag::Item {
            dragged,
            others: Vec::new(),
            rows: self.rows(cx),
            edge,
            from: (x, y),
            has_started: false,
        });
        self.session
            .update(cx, |session, cx| session.select_item(item, cx));
        if edge.is_none() {
            self.seek_to(x, window, cx);
        }
    }

    fn press_clip(&mut self, clip_id: ClipId, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        if let Some((clip_id, edge)) = session.selected_clip().and_then(|placed| {
            let left = scale.x(placed.start);
            let right = scale.x(placed.end());
            let clip_id = placed.clip.clip_id;
            if (left - FRAME_BORDER..left + HANDLE_WIDTH).contains(&x) {
                Some((clip_id, Edge::Start))
            } else if (right - HANDLE_WIDTH..right + FRAME_BORDER).contains(&x) {
                Some((clip_id, Edge::End))
            } else {
                None
            }
        }) {
            self.drag = Some(Drag::Trim {
                clip_id,
                edge,
                from_x: x,
                has_started: false,
            });
            return;
        }

        self.drag = Some(Drag::Clip {
            clip_id,
            from_x: x,
            x,
        });
        self.session
            .update(cx, |session, cx| session.select(Some(clip_id), cx));
        self.seek_to(x, window, cx);
    }

    /// The later overlay is on top, so it is grabbed first. The selected one has handles.
    fn grab_overlay(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        let is_under = |overlay: &&Overlay| {
            (scale.x(overlay.start)..scale.x(overlay.start + overlay.duration)).contains(&x)
        };
        let hit = session
            .selected_overlay()
            .filter(is_under)
            .or_else(|| video.overlays.iter().rev().find(is_under));
        let Some(overlay) = hit.cloned() else {
            return false;
        };

        let is_selected = session
            .selected_overlay()
            .is_some_and(|selected| selected.overlay_id == overlay.overlay_id);
        let edge = if !is_selected {
            None
        } else if x < scale.x(overlay.start) + OVERLAY_HANDLE {
            Some(Edge::Start)
        } else if x >= scale.x(overlay.start + overlay.duration) - OVERLAY_HANDLE {
            Some(Edge::End)
        } else {
            None
        };
        let overlay_id = overlay.overlay_id;
        self.drag = Some(Drag::Overlay {
            overlay: Box::new(overlay),
            others: Vec::new(),
            edge,
            from_x: x,
            has_started: false,
        });
        self.session
            .update(cx, |session, cx| session.select_overlay(overlay_id, cx));
        if edge.is_none() {
            self.seek_to(x, window, cx);
        }
        true
    }

    fn drag_overlay(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Overlay {
            overlay,
            others,
            edge,
            from_x,
            has_started,
        }) = &self.drag
        else {
            return;
        };
        let is_first = !has_started;
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        let by = scale.frames_in(x - from_x);
        let end = overlay.start + overlay.duration;
        let edges: &[i64] = match edge {
            None => &[overlay.start, end],
            Some(Edge::Start) => &[overlay.start],
            Some(Edge::End) => &[end],
        };
        // Snapping waits for a real move, or a click would nudge the overlay.
        let by = if (x - from_x).abs() < DRAG_START {
            by
        } else {
            self.snapped(edges, by, video, &scale, cx)
        };
        let Some(media) = session.project().media(overlay.media_id) else {
            return;
        };

        let changed = dragged_overlay(overlay, *edge, by, video, media);
        if is_first && changed == **overlay {
            return;
        }
        let operation = if others.is_empty() {
            Operation::UpdateOverlay {
                video_id: session.video_id(),
                overlay: changed.clone(),
            }
        } else {
            let moved = changed.start - overlay.start;
            Self::moved_together(video, changed.clone(), others, moved)
        };
        self.session.update(cx, |session, cx| {
            if is_first {
                session.apply(operation, window, cx);
            } else {
                session.apply_drag(operation, window, cx);
            }
        });

        // A refused first step must not make the next one replace an older edit.
        let is_applied = self.session.read(cx).video().overlays.contains(&changed);
        if let Some(Drag::Overlay { has_started, .. }) = &mut self.drag {
            *has_started |= is_applied;
        }
    }

    /// The mouse reports more often than the screen draws, so a drag follows it once a frame.
    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pointer.replace(event.position).is_none() {
            cx.on_next_frame(window, Self::follow_pointer);
        }
    }

    fn follow_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.pointer.take() else {
            return;
        };
        let (new_x, new_y) = self.place(position);

        match &mut self.drag {
            None => {}
            Some(Drag::Frame { .. }) => self.draw_frame((new_x, new_y), cx),
            Some(Drag::Overlay { .. }) => self.drag_overlay(new_x, window, cx),
            Some(Drag::Item { .. }) => self.drag_item((new_x, new_y), window, cx),
            Some(Drag::Playhead) => self.seek_to(new_x, window, cx),
            Some(Drag::Clip { x, .. }) => {
                *x = new_x;
                cx.notify();
            }
            Some(Drag::Trim {
                clip_id,
                edge,
                from_x,
                has_started,
            }) => {
                let (clip_id, edge, moved) = (*clip_id, *edge, new_x - *from_x);
                let is_first = !*has_started;
                let session = self.session.read(cx);
                let by = self.scale(session.video()).frames_in(moved);
                let operation = Operation::TrimClip {
                    video_id: session.video_id(),
                    clip_id,
                    edge,
                    by,
                };
                if is_first && by == 0 {
                    return;
                }

                self.session.update(cx, |session, cx| {
                    if is_first {
                        session.apply(operation, window, cx);
                    } else {
                        session.apply_drag(operation, window, cx);
                    }
                });
                if let Some(Drag::Trim { has_started, .. }) = &mut self.drag {
                    *has_started = true;
                }
            }
        }
    }

    fn mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_pointer(window, cx);
        let Some(drag) = self.drag.take() else {
            return;
        };
        cx.notify();
        let x = self.place(window.mouse_position()).0;
        self.end_press(x, cx);

        let Drag::Clip { clip_id, from_x, x } = drag else {
            return;
        };
        if (x - from_x).abs() < DRAG_START {
            return;
        }
        let session = self.session.read(cx);
        let video = session.video();
        let Some(placed) = video.placed_clip(clip_id) else {
            return;
        };
        let scale = self.scale(video);
        let picked = session.picked();
        let group: Vec<ClipId> = picked
            .iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => Some(*clip_id),
                _ => None,
            })
            .collect();
        let operation = if group.len() > 1 && group.contains(&clip_id) {
            let to_index = video
                .placed_clips()
                .filter(|placed| !group.contains(&placed.clip.clip_id))
                .take_while(|placed| (scale.x(placed.start) + scale.x(placed.end())) / 2.0 < x)
                .count();
            video.move_clips(&group, to_index)
        } else {
            let to_index = drop_index(video, &scale, clip_id, x);
            if to_index == placed.index {
                return;
            }
            Operation::MoveClip {
                video_id: session.video_id(),
                clip_id,
                to_index,
            }
        };
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
    }

    fn tools(&self, can_split: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let act = |act: fn(&mut Session, &mut Window, &mut Context<Session>)| {
            cx.listener(move |timeline, _, window, cx| {
                timeline
                    .session
                    .update(cx, |session, cx| act(session, window, cx));
            })
        };

        let session = self.session.read(cx);
        let is_clip = session.selected_clip().is_some();
        let is_cropping = crop::is_cropping(session, cx);
        let split = tr("Split", "Разрезать");
        let crop_clip = tr("Crop", "Обрезать");
        let rotate = tr("Rotate", "Повернуть");
        let mirror = tr("Mirror", "Отразить");
        let duplicate = tr("Duplicate", "Дублировать");
        let delete = tr("Delete", "Удалить");

        // Play stays in the middle, so buttons that would reach it lose their labels.
        let play_left = self.play_left(cx);
        let play_edge = play_left + (px(self.width) - play_left - CHAT_WIDTH - BUTTON_SIZE) / 2.0;
        let labelled: f32 = [
            (can_split, split),
            (is_clip, crop_clip),
            (is_clip, rotate),
            (is_clip, mirror),
            (!is_clip, duplicate),
            (true, delete),
        ]
        .iter()
        .filter(|(is_shown, _)| *is_shown)
        .map(|(_, label)| TOOL_CHROME + label.chars().count() as f32 * TOOL_LETTER)
        .sum();
        let is_compact = TOOLS_LEFT + labelled > f32::from(play_edge);
        let action = |id: &'static str, icon_name: &'static str, label: &'static str| {
            button(id, label)
                .h(px(32.0))
                .px(px(8.0))
                .gap(px(8.0))
                .child(icon(icon_name, px(20.0), theme::text()))
                .map(|button| {
                    if is_compact {
                        button.tooltip(move |window: &mut Window, cx: &mut App| {
                            Tooltip::new(label).build(window, cx)
                        })
                    } else {
                        button.child(label)
                    }
                })
        };
        let on_clip = |act: fn(&Entity<Session>, &mut Window, &mut App)| {
            let session = self.session.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(&session, window, cx)
        };

        div()
            .absolute()
            .left(px(TOOLS_LEFT))
            .top(px(CONTROLS_TOP))
            .flex()
            .gap(px(4.0))
            .when(can_split, |tools| {
                tools.child(
                    action("split", "split", split).on_click(act(Session::split_at_playhead)),
                )
            })
            .when(is_clip, |tools| {
                tools
                    .child(
                        action("crop", "crop", crop_clip)
                            .aria_selected(is_cropping)
                            .when(is_cropping, |button| button.bg(theme::raised()))
                            .on_click(on_clip(crop::start)),
                    )
                    .child(action("rotate", "rotate", rotate).on_click(on_clip(crop::rotate)))
                    .child(action("mirror", "mirror", mirror).on_click(on_clip(crop::mirror)))
            })
            .when(!is_clip, |tools| {
                tools.child(
                    action("duplicate", "copy", duplicate)
                        .on_click(act(Session::duplicate_selected)),
                )
            })
            .child(action("trash", "trash", delete).on_click(act(Session::delete_selected)))
    }

    fn zoom_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let timeline = cx.weak_entity();
        let small = |id: &'static str, icon_name: &'static str, label: &'static str, color| {
            icon_button(id, icon_name, label, color)
                .size(px(28.0))
                .tooltip(move |window: &mut Window, cx: &mut App| {
                    Tooltip::new(label).build(window, cx)
                })
        };
        let snap_color = if self.is_snapping {
            theme::text()
        } else {
            theme::muted()
        };
        let snap = small("snap", "magnet", tr("Snapping", "Прилипание"), snap_color)
            .aria_selected(self.is_snapping)
            .mr(px(16.0))
            .when(self.is_snapping, |snap| snap.bg(theme::raised()))
            .on_click(cx.listener(|timeline, _, _, cx| timeline.toggle_snapping(cx)));
        let zoom_out = small(
            "zoom-out",
            "minus",
            tr("Zoom out", "Уменьшить масштаб"),
            theme::muted(),
        )
        .on_click(cx.listener(|timeline, _, _, cx| timeline.zoom_by(-1, cx)));
        let zoom_in = small(
            "zoom-in",
            "plus",
            tr("Zoom in", "Увеличить масштаб"),
            theme::muted(),
        )
        .on_click(cx.listener(|timeline, _, _, cx| timeline.zoom_by(1, cx)));
        let fit = small(
            "fit",
            "fit",
            tr("Fit the video", "Вписать ролик"),
            theme::muted(),
        )
        .ml(px(8.0))
        .on_click(cx.listener(|timeline, _, _, cx| timeline.fit(cx)));

        div()
            .absolute()
            .right(px(15.0))
            .top(px(CONTROLS_TOP + 2.0))
            .flex()
            .items_center()
            .child(snap)
            .child(zoom_out)
            .child(div().w(px(104.0)).child(Slider::new(
                "zoom",
                tr("Timeline zoom", "Масштаб таймлайна"),
                self.zoom,
                move |value, _, _, cx| {
                    let _ = timeline.update(cx, |timeline, cx| timeline.set_zoom(value, cx));
                },
            )))
            .child(zoom_in)
            .child(fit)
    }

    /// Where the part of the row that play is centred in starts.
    fn play_left(&self, cx: &App) -> Pixels {
        if self.session.read(cx).panel.is_some() {
            PANEL_RIGHT
        } else {
            RAIL_WIDTH
        }
    }

    fn play_controls(&self, left: Pixels) -> impl IntoElement {
        div()
            .absolute()
            .left(left)
            .right(CHAT_WIDTH)
            .top(px(CONTROLS_TOP))
            .h(px(32.0))
            .child(
                self.play_controls
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
    }

    fn picture(&self, session: &Session) -> Picture {
        let video = session.video();
        let project = session.project();
        let scale = self.scale(video);
        let dragged = match &self.drag {
            Some(Drag::Clip { clip_id, from_x, x }) if (x - from_x).abs() >= DRAG_START => {
                Some((*clip_id, x - from_x))
            }
            _ => None,
        };
        let last = video.clips.len().saturating_sub(1);

        let clips = video
            .placed_clips()
            .filter_map(|placed| {
                let clip = placed.clip;
                let media = project.media(clip.media_id)?;
                let left = scale.x(placed.start) + if placed.index > 0 { HALF_GAP } else { 0.0 };
                let right =
                    scale.x(placed.end()) - if placed.index < last { HALF_GAP } else { 0.0 };
                if right < 0.0 || left > self.width {
                    return None;
                }

                let strip = session.filmstrip(clip.media_id);
                let first_slot = (-left / THUMBNAIL_WIDTH).floor().max(0.0) as usize;
                let visible_right = right.min(self.width);
                let slots = ((visible_right - left) / THUMBNAIL_WIDTH).ceil().max(0.0) as usize;
                let pictures = (first_slot..slots)
                    .map(|slot| {
                        let middle = (slot as f32 + 0.5) * THUMBNAIL_WIDTH;
                        let frames = scale.frames_in(middle.min(right - left));
                        let ticks = clip.source_ticks_at(frames, video.frame_rate, media.time_base);
                        (slot, strip.and_then(|strip| strip.at(ticks)).cloned())
                    })
                    .collect();

                Some(ClipPicture {
                    left,
                    right,
                    pictures,
                    is_first: placed.index == 0,
                    is_last: placed.index == last,
                    shift: dragged
                        .filter(|(clip_id, _)| *clip_id == clip.clip_id)
                        .map(|(_, shift)| shift),
                })
            })
            .collect();

        let landing = self.dropping;
        let drop_x = dragged.and_then(|(clip_id, _)| {
            let Some(Drag::Clip { x, .. }) = &self.drag else {
                return None;
            };
            Some(drop_x(video, &scale, clip_id, *x))
        });
        let selection = session
            .selected_clip()
            .filter(|_| dragged.is_none())
            .map(|placed| {
                let left = scale.x(placed.start) + if placed.index > 0 { HALF_GAP } else { 0.0 };
                let right =
                    scale.x(placed.end()) - if placed.index < last { HALF_GAP } else { 0.0 };
                (left, right)
            });

        let rows = Rows::of(video);
        let film_top = rows
            .get(TrackKind::Main, 0)
            .map_or(ROWS_TOP, |row| self.screen_y(row));
        let (sounds, bars) = self.waves(session, &scale, &rows);

        Picture {
            film_top,
            sounds,
            clips,
            selection,
            dragged_x: dragged.and_then(|(clip_id, shift)| {
                let placed = video.placed_clip(clip_id)?;
                Some((scale.x(placed.start) + shift, scale.x(placed.end()) + shift))
            }),
            drop_x: drop_x.or(landing),
            bars,
            outlines: self.outlines(session, &scale, film_top),
            frame: match &self.drag {
                Some(Drag::Frame { from, to }) => Some((*from, *to)),
                _ => None,
            },
            markers: video.markers.iter().map(|frame| scale.x(*frame)).collect(),
        }
    }

    /// Frames around the selected clips that have no trim handles.
    fn outlines(&self, session: &Session, scale: &Scale, film_top: f32) -> Vec<Area> {
        let video = session.video();

        session
            .picked()
            .into_iter()
            .skip(1)
            .filter(|item| matches!(item, Item::Clip(_)))
            .filter_map(|item| video.span(item))
            .map(|(start, end)| {
                let left = scale.x(start);
                (left, film_top, scale.x(end) - left, FILM_HEIGHT)
            })
            .collect()
    }

    /// The grounds of the music that is in sight and the bars of its waveform.
    fn waves(
        &self,
        session: &Session,
        scale: &Scale,
        rows: &Rows,
    ) -> (Vec<(Area, bool)>, Vec<Bar>) {
        let video = session.video();
        let rate = video.frame_rate;
        let (mut grounds, mut bars) = (Vec::new(), Vec::new());

        for music in &video.music {
            let Some(row) = rows.get(TrackKind::Music, music.track) else {
                continue;
            };
            let top = self.screen_y(row);
            let left = scale.x(music.start) + 1.0;
            let right = scale.x(music.start + music.duration) - 1.0;
            if top + row.height < ROWS_TOP
                || top > self.height
                || right < START
                || left > self.width
            {
                continue;
            }
            let track = video.tracks.get(TrackKind::Music, music.track);
            grounds.push(((left, top, right - left, row.height), track.is_silent()));
            let Some(peaks) = session
                .peaks(music.media_id)
                .filter(|_| right - left >= NARROWEST_WAVE)
            else {
                continue;
            };
            let time_base = session
                .project()
                .media(music.media_id)
                .map_or(TimeBase::MICROS, |media| media.time_base);
            let sound = Sound {
                start: rate.frames_to_micros(music.start),
                source_start: time_base.ticks_to_micros(music.source_start),
                volume: if track.is_silent() {
                    0
                } else {
                    music.volume_percent * track.volume_percent / 100
                },
                peaks,
            };
            // The bars keep their places while the timeline scrolls.
            let first = ((left.max(START) - START + self.scroll) / BAR_STEP).ceil() as i64;
            for index in first.. {
                let x = START + index as f32 * BAR_STEP + 1.0 - self.scroll;
                if x + 2.0 > right.min(self.width) {
                    break;
                }
                let level = sound.level(scale.micros(x), scale.micros(x + BAR_STEP));
                bars.push((x, level.min(1.0), (top + 4.0, row.height - 8.0)));
            }
        }

        (grounds, bars)
    }

    /// A mark over a cut: its transition, or a plus to choose one. It opens the transitions.
    fn cut_mark(
        &self,
        cut: i64,
        has_transition: bool,
        (left, top): (f32, f32),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (label, icon_name) = if has_transition {
            (tr("Transition", "Переход"), "transition")
        } else {
            (tr("Add a transition", "Добавить переход"), "plus")
        };
        let (ground, color) = if has_transition {
            (theme::text(), theme::background())
        } else {
            (theme::raised(), theme::text())
        };

        plain_button(("transition", cut as usize), label)
            .absolute()
            .left(px(left))
            .top(px(top))
            .size(px(MARK_SIZE))
            .justify_center()
            .rounded(px(6.0))
            .bg(ground)
            .hover(|style| style.opacity(0.85))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |timeline, _, window, cx| {
                let playback = timeline.session.update(cx, |session, cx| {
                    session.panel = Some(Panel::Transitions);
                    cx.notify();
                    session.playback.clone()
                });
                playback.update(cx, |playback, cx| playback.seek(cut, window, cx));
            }))
            .child(icon(icon_name, px(12.0), color))
    }
}

struct Sound<'a> {
    start: i64,
    source_start: i64,
    volume: u32,
    peaks: &'a Arc<Vec<u8>>,
}

impl Sound<'_> {
    fn level(&self, from: i64, to: i64) -> f32 {
        let source = |micros: i64| self.source_start + micros - self.start;
        loudest(self.peaks, source(from), source(to)) * self.volume as f32 / 100.0
    }
}

/// Left, top, width and height on the timeline.
type Area = (f32, f32, f32, f32);
/// Where a bar of a waveform is, how loud it is, and the top and height of its room.
type Bar = (f32, f32, (f32, f32));

/// Everything the canvas paints, worked out before painting.
struct Picture {
    film_top: f32,
    /// The grounds of the music blocks, and whether their track is silent.
    sounds: Vec<(Area, bool)>,
    clips: Vec<ClipPicture>,
    selection: Option<(f32, f32)>,
    dragged_x: Option<(f32, f32)>,
    drop_x: Option<f32>,
    /// Where each bar is, how loud it is, and the top and height of its row.
    bars: Vec<Bar>,
    outlines: Vec<Area>,
    /// The corners of the frame that is being drawn.
    frame: Option<((f32, f32), (f32, f32))>,
    markers: Vec<f32>,
}

struct ClipPicture {
    left: f32,
    right: f32,
    pictures: Vec<(usize, Option<Arc<RenderImage>>)>,
    is_first: bool,
    is_last: bool,
    shift: Option<f32>,
}

impl Picture {
    fn paint_markers(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        for x in &self.markers {
            let mark = area(bounds, x - 3.0, MARKER_TOP, 6.0, 6.0);
            window.paint_quad(gpui::fill(mark, theme::accent()).corner_radii(px(3.0)));
        }
    }

    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        let (dragged, still): (Vec<_>, Vec<_>) = self
            .clips
            .into_iter()
            .partition(|clip| clip.shift.is_some());
        let film_top = self.film_top;
        for clip in still.iter().chain(&dragged) {
            clip.paint(bounds, film_top, window);
        }
        for ((left, top, width, height), is_silent) in self.sounds {
            let ground = area(bounds, left, top, width, height);
            let color = if is_silent {
                theme::surface()
            } else {
                theme::raised()
            };
            window.paint_quad(gpui::fill(ground, color).corner_radii(px(6.0)));
        }

        for (x, level, (row_top, row_height)) in self.bars {
            let height = (level * row_height).max(2.0);
            let top = row_top + (row_height - height) / 2.0;
            let bar = area(bounds, x, top, 2.0, height);
            window.paint_quad(gpui::fill(bar, theme::wave()).corner_radii(px(1.0)));
        }
        let border = gpui::BorderStyle::Solid;
        for (left, top, width, height) in self.outlines {
            let frame = area(bounds, left, top, width, height);
            window.paint_quad(gpui::outline(frame, theme::accent(), border));
        }
        if let Some((from, to)) = self.frame {
            let frame = area(
                bounds,
                from.0.min(to.0),
                from.1.min(to.1),
                (from.0 - to.0).abs(),
                (from.1 - to.1).abs(),
            );
            window.paint_quad(gpui::outline(frame, theme::accent(), border));
        }
        if let Some((left, right)) = self.selection {
            paint_selection(bounds, (left, right), film_top, window);
        }
        if let Some((left, right)) = self.dragged_x {
            let frame = area(bounds, left, film_top, right - left, FILM_HEIGHT);
            window.paint_quad(
                gpui::outline(frame, theme::accent(), gpui::BorderStyle::Solid)
                    .border_widths(px(FRAME_BORDER))
                    .corner_radii(px(4.0)),
            );
        }
        if let Some(x) = self.drop_x {
            let mark = area(bounds, x - 1.0, film_top - 4.0, 2.0, FILM_HEIGHT + 8.0);
            window.paint_quad(gpui::fill(mark, theme::accent()).corner_radii(px(1.0)));
        }
    }
}

impl ClipPicture {
    fn paint(&self, bounds: Bounds<Pixels>, film_top: f32, window: &mut Window) {
        let shift = self.shift.unwrap_or(0.0);
        let radius = |is_outer: bool| if is_outer { px(10.0) } else { px(4.0) };
        let (left_radius, right_radius) = (radius(self.is_first), radius(self.is_last));

        let whole = area(
            bounds,
            self.left + shift,
            film_top,
            self.right - self.left,
            FILM_HEIGHT,
        );
        window.paint_quad(gpui::fill(whole, theme::raised()).corner_radii(Corners {
            top_left: left_radius,
            bottom_left: left_radius,
            top_right: right_radius,
            bottom_right: right_radius,
        }));

        for (slot, picture) in &self.pictures {
            let Some(picture) = picture else {
                continue;
            };
            let left = self.left + *slot as f32 * THUMBNAIL_WIDTH;
            let right = (left + THUMBNAIL_WIDTH).min(self.right);
            if right - left < 1.0 {
                continue;
            }

            let is_left_end = *slot == 0;
            let is_right_end = right > self.right - 1.0;
            let place = area(bounds, left + shift, film_top, right - left, FILM_HEIGHT);
            let corner = |is_end, radius| if is_end { radius } else { px(0.0) };
            let corners = Corners {
                top_left: corner(is_left_end, left_radius),
                bottom_left: corner(is_left_end, left_radius),
                top_right: corner(is_right_end, right_radius),
                bottom_right: corner(is_right_end, right_radius),
            };

            let image = picture.size(0);
            let ratio = i32::from(image.width) as f32 / i32::from(image.height) as f32;
            let image_width = (FILM_HEIGHT * ratio).max(THUMBNAIL_WIDTH);
            let image_height = image_width / ratio;
            let image_place = area(
                bounds,
                left + shift - (image_width - THUMBNAIL_WIDTH) / 2.0,
                film_top - (image_height - FILM_HEIGHT) / 2.0,
                image_width,
                image_height,
            );
            if let Err(error) =
                window.paint_image(place, image_place, corners, picture.clone(), 0, false)
            {
                tracing::warn!(%error, "cannot draw a thumbnail");
            }
        }
    }
}

fn paint_selection(
    bounds: Bounds<Pixels>,
    (left, right): (f32, f32),
    film_top: f32,
    window: &mut Window,
) {
    let top = film_top - FRAME_BORDER;
    let height = FILM_HEIGHT + FRAME_BORDER * 2.0;
    let accent = theme::accent();

    let frame = area(bounds, left, top, right - left, height);
    window.paint_quad(
        gpui::outline(frame, accent, gpui::BorderStyle::Solid)
            .border_widths(gpui::Edges {
                top: px(FRAME_BORDER),
                bottom: px(FRAME_BORDER),
                left: px(HANDLE_WIDTH),
                right: px(HANDLE_WIDTH),
            })
            .corner_radii(px(4.0)),
    );

    for x in [left, right - HANDLE_WIDTH] {
        let grip = area(bounds, x + 4.0, top + (height - 20.0) / 2.0, 2.0, 20.0);
        window.paint_quad(gpui::fill(grip, theme::white()).corner_radii(px(1.0)));
    }
}

fn area(bounds: Bounds<Pixels>, x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(
        bounds.origin + point(px(x), px(y)),
        size(px(width), px(height)),
    )
}

/// The place of a dragged clip among the others: before the first one whose middle is to the right.
fn drop_index(video: &Video, scale: &Scale, clip_id: ClipId, x: f32) -> usize {
    video
        .placed_clips()
        .filter(|placed| placed.clip.clip_id != clip_id)
        .take_while(|placed| (scale.x(placed.start) + scale.x(placed.end())) / 2.0 < x)
        .count()
}

fn drop_x(video: &Video, scale: &Scale, clip_id: ClipId, x: f32) -> f32 {
    let index = drop_index(video, scale, clip_id, x);
    let mut others = video
        .placed_clips()
        .filter(|placed| placed.clip.clip_id != clip_id);

    match index.checked_sub(1).and_then(|before| others.nth(before)) {
        Some(before) => scale.x(before.end()),
        None => scale.x(0),
    }
}

/// The overlay after its body or one edge was dragged `by` frames, kept inside the video and
/// its source.
fn dragged_overlay(
    overlay: &Overlay,
    edge: Option<Edge>,
    by: i64,
    video: &Video,
    media: &Media,
) -> Overlay {
    let rate = video.frame_rate;
    let is_video = media.kind == MediaKind::Video;
    let is_endless = !is_video || media.is_loop();
    let frames = |ticks: i64| rate.micros_to_frames(media.time_base.ticks_to_micros(ticks));
    let mut changed = overlay.clone();

    match edge {
        None => {
            let last = (video.duration() - overlay.duration).max(0);
            changed.start = (overlay.start + by).clamp(0, last);
        }
        Some(Edge::End) => {
            let mut longest = video.duration() - overlay.start;
            if !is_endless {
                longest = longest.min(frames(media.duration - overlay.source_start));
            }
            changed.duration = (overlay.duration + by).clamp(1, longest.max(1));
        }
        Some(Edge::Start) => {
            let mut earliest = -overlay.start;
            if !is_endless {
                earliest = earliest.max(-frames(overlay.source_start));
            }
            let by = by.clamp(earliest, overlay.duration - 1);
            changed.start += by;
            changed.duration -= by;
            if is_video {
                let moved = media.time_base.ticks_of_frames(by, rate, 100);
                changed.source_start = (overlay.source_start + moved).max(0);
            }
        }
    }

    changed
}

impl Render for TimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.width = window_room(window).width.into();
        let session = self.session.read(cx);
        let video = session.video();
        let (clips, frames) = (video.clips.len(), video.duration());
        let has_grown = clips > self.fitted.clips && frames > self.fitted.frames;
        if clips == 0 || (has_grown && self.zoom == FIT_ZOOM) {
            self.fitted = Fitted { clips, frames };
        }
        self.scroll = self.scroll.min(self.max_scroll(video));
        if !cx.has_active_drag() {
            self.dropping = None;
        }
        let rows = Rows::of(video);
        self.rows_scroll.content.set(rows.height);
        let scroll_y = self.rows_scroll.offset.get().min(self.max_scroll_y(&rows));
        self.rows_scroll.offset.set(scroll_y);

        let scale = self.scale(video);
        let picture = self.picture(session);
        let duration = video.frame_rate.frames_to_micros(video.duration());
        let selected = session
            .selected_clip()
            .map(|placed| (placed.start, placed.end()));
        // The selected clip has its trim handles at its cuts.
        let main_top = rows.get(TrackKind::Main, 0).map_or(0.0, |row| row.top);
        let mark_top = main_top - scroll_y + (FILM_HEIGHT - MARK_SIZE) / 2.0;
        let cuts: Vec<(i64, bool)> = video
            .placed_clips()
            .zip(video.placed_clips().skip(1))
            .filter(|(before, after)| {
                let narrower = (scale.x(before.end()) - scale.x(before.start))
                    .min(scale.x(after.end()) - scale.x(after.start));
                narrower >= MARK_SIZE * 2.0
            })
            .map(|(_, after)| after.start)
            .filter(|cut| selected.is_none_or(|(start, end)| *cut != start && *cut != end))
            .map(|cut| {
                let has_transition = video
                    .placed_transitions()
                    .any(|placed| placed.to.start == cut);
                (cut, has_transition)
            })
            .filter(|(cut, _)| (START..self.width).contains(&scale.x(*cut)))
            .collect();
        let labels = ruler_labels(&scale, duration, self.width);
        let blocks = blocks::blocks(
            session,
            &scale,
            &rows,
            (scroll_y, self.width, self.height - ROWS_TOP),
        );
        let has_picked = !session.picked().is_empty();
        self.playhead
            .update(cx, |playhead, cx| playhead.set_ruler(scale, labels, cx));

        let marks: Vec<_> = cuts
            .into_iter()
            .map(|(cut, has_transition)| {
                let left = scale.x(cut) - MARK_SIZE / 2.0;
                self.cut_mark(cut, has_transition, (left, mark_top), cx)
            })
            .collect();
        let blocks: Vec<_> = blocks
            .into_iter()
            .map(|block| blocks::element(block, cx))
            .collect();
        let (project, video_id) = {
            let session = self.session.read(cx);
            (session.project().clone(), session.video_id())
        };
        let heads: Vec<_> = rows
            .list
            .iter()
            .filter_map(|row| {
                let top = row.top - scroll_y;
                if top + row.height < 0.0 || top > self.height {
                    return None;
                }
                let renaming = self
                    .renaming
                    .as_ref()
                    .filter(|renaming| renaming.kind == row.kind && renaming.track == row.track)
                    .map(|renaming| &renaming.input);
                Some(track_heads::head(
                    &self.session,
                    project.video(video_id)?,
                    *row,
                    (top, HEADS_WIDTH),
                    renaming,
                    cx,
                ))
            })
            .collect();
        let session = self.session.read(cx);
        let can_split = session.selected_clip().is_some() || session.selected_music().is_some();
        let timeline = cx.weak_entity();
        let rows_view = self.rows_scroll.view.clone();
        let is_dragging = self.drag.is_some();
        let menu_session = self.session.clone();

        div()
            .id("timeline")
            .size_full()
            .relative()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::point_menu))
            .on_drag_move(
                cx.listener(|timeline, event: &DragMoveEvent<DraggedMedia>, _, cx| {
                    timeline.point_drop(event.event.position, event.bounds, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|timeline, event: &DragMoveEvent<DraggedFile>, _, cx| {
                    timeline.point_drop(event.event.position, event.bounds, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|timeline, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    timeline.point_drop(event.event.position, event.bounds, cx);
                }),
            )
            .on_drop(cx.listener(Self::drop_media))
            .on_drop(cx.listener(Self::drop_library_file))
            .on_drop(cx.listener(|timeline, paths: &ExternalPaths, window, cx| {
                let files = paths
                    .paths()
                    .iter()
                    .map(|path| (path.clone(), None))
                    .collect();
                timeline.drop_paths(files, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|timeline, _, window, cx| timeline.mouse_up(window, cx)),
            )
            .on_scroll(cx.listener(|timeline, event: &ScrollEvent, _, cx| {
                timeline.wheel(event, cx);
            }))
            .child(
                canvas(
                    {
                        let timeline = timeline.clone();
                        move |bounds, _, cx| {
                            rows_view.set(Bounds::from_corners(
                                bounds.origin + point(px(0.0), px(ROWS_TOP)),
                                bounds.bottom_right(),
                            ));
                            let _ = timeline.update(cx, |timeline, cx| {
                                timeline.origin = bounds.origin;
                                let height = f32::from(bounds.size.height);
                                if timeline.height != height {
                                    timeline.height = height;
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |bounds, (), window, _| {
                        let rows_area = Bounds::from_corners(
                            bounds.origin + point(px(0.0), px(ROWS_TOP - MARK_OVERHANG)),
                            bounds.bottom_right(),
                        );
                        let mask = Some(ContentMask { bounds: rows_area });
                        picture.paint_markers(bounds, window);
                        window.with_content_mask(mask, |window| picture.paint(bounds, window));
                        if is_dragging {
                            follow_mouse(&timeline, window);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(ROWS_TOP))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .overflow_hidden()
                    .children(blocks)
                    .children(marks)
                    // Over what is scrolled to the left, under nothing.
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(px(HEADS_WIDTH))
                            .bg(theme::background()),
                    )
                    .children(heads),
            )
            .child(
                div()
                    .absolute()
                    .top(px(ROWS_TOP))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(Scrollbar::vertical(&self.rows_scroll).mode(ScrollbarMode::Always)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(12.0))
                    .top(px(RULER_TOP - 6.0))
                    .child(track_heads::add_button(&self.session)),
            )
            .when(has_picked, |timeline| {
                timeline.child(self.tools(can_split, cx))
            })
            .child(self.zoom_controls(cx))
            .context_menu(move |menu, _, cx| menus::on_timeline(menu, &menu_session, cx))
    }
}

impl TimelineView {
    /// What playback moves. It is drawn beside the timeline, not in it: GPUI draws every ancestor
    /// of a view that changed again, and the timeline is costly.
    pub fn moving_parts(&self, cx: &App) -> Div {
        let play_left = self.play_left(cx);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                // The track heads cover what is scrolled under them.
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(HEADS_WIDTH))
                    .right_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(-HEADS_WIDTH))
                            .right_0()
                            .child(
                                self.playhead
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            ),
                    ),
            )
            .child(self.play_controls(play_left))
    }
}

/// While a button is down the mouse belongs to the timeline, also outside of it.
fn follow_mouse(timeline: &gpui::WeakEntity<TimelineView>, window: &mut Window) {
    let moving = timeline.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.capture() {
            let _ = moving.update(cx, |timeline, cx| timeline.mouse_move(event, window, cx));
        }
    });

    let releasing = timeline.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        if phase.capture() {
            let _ = releasing.update(cx, |timeline, cx| timeline.mouse_up(window, cx));
        }
    });
}

fn ruler_labels(scale: &Scale, duration: i64, width: f32) -> Vec<(f32, SharedString)> {
    let step = LABEL_SECONDS
        .into_iter()
        .find(|seconds| *seconds as f32 * scale.pixels_per_second >= MIN_LABEL_GAP)
        .unwrap_or(LABEL_SECONDS[LABEL_SECONDS.len() - 1]);
    let first = (scale.micros(0.0) / 1_000_000 / step).max(0);

    (first..)
        .map(|index| index * step)
        .take_while(|seconds| seconds * 1_000_000 < duration)
        .map(|seconds| (scale.x_of_micros(seconds * 1_000_000), seconds))
        .take_while(|(x, _)| *x < width)
        .map(|(x, seconds)| (x, clock_text(seconds).into()))
        .collect()
}

/// Moves on every frame of playback, so it is a view of its own.
struct PlayheadView {
    playback: Entity<Playback>,
    scale: Option<Scale>,
    labels: Vec<(f32, SharedString)>,
    _playback_changed: Subscription,
    _timeline_changed: Subscription,
}

impl PlayheadView {
    fn new(
        playback: Entity<Playback>,
        timeline: &Entity<TimelineView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _playback_changed: cx.observe(&playback, |_, _, cx| cx.notify()),
            // A notify from inside a draw is too late for that frame, so `set_ruler` alone is not enough.
            _timeline_changed: cx.observe(timeline, |_, _, cx| cx.notify()),
            playback,
            scale: None,
            labels: Vec::new(),
        }
    }

    fn set_ruler(
        &mut self,
        scale: Scale,
        labels: Vec<(f32, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        self.scale = Some(scale);
        self.labels = labels;
        cx.notify();
    }
}

impl Render for PlayheadView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let micros = self.playback.read(cx).micros();
        let x = self.scale.map(|scale| scale.x_of_micros(micros));
        let is_free = |label_x: f32| {
            x.is_none_or(|x| !(label_x - HEAD_WIDTH..label_x + LABEL_WIDTH).contains(&x))
        };
        let labels = self
            .labels
            .iter()
            .filter(|(label_x, _)| is_free(*label_x))
            .map(|(label_x, label)| {
                div()
                    .absolute()
                    .left(px(*label_x))
                    .top(px(RULER_TOP))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(label.clone())
            });
        let line = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                if let Some(x) = x {
                    paint_playhead(bounds, x, window);
                }
            },
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .relative()
            .cursor(CursorStyle::Arrow)
            .children(labels)
            .child(line)
    }
}

fn paint_playhead(bounds: Bounds<Pixels>, x: f32, window: &mut Window) {
    let line_top = PLAYHEAD_TOP + 8.0;
    let height = f32::from(bounds.size.height) - line_top;
    let line = area(bounds, x - 1.0, line_top, 2.0, height);
    window.paint_quad(gpui::fill(line, theme::accent()).corner_radii(px(1.0)));

    let head = area(bounds, x - HEAD_WIDTH / 2.0, PLAYHEAD_TOP, HEAD_WIDTH, 14.0);
    window.paint_quad(gpui::fill(head, theme::accent()).corner_radii(Corners {
        top_left: px(3.0),
        top_right: px(3.0),
        bottom_left: px(5.0),
        bottom_right: px(5.0),
    }));
}

struct PlayControls {
    playback: Entity<Playback>,
    _playback_changed: Subscription,
}

impl PlayControls {
    fn new(playback: Entity<Playback>, cx: &mut Context<Self>) -> Self {
        Self {
            _playback_changed: cx.observe(&playback, |_, _, cx| cx.notify()),
            playback,
        }
    }
}

impl Render for PlayControls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playback = self.playback.read(cx);
        let (icon_name, label) = if playback.is_playing() {
            ("pause", tr("Pause", "Остановить"))
        } else {
            ("play", tr("Play", "Воспроизвести"))
        };
        let now = clock_text(playback.micros() / 1_000_000);
        let total = clock_text(playback.duration_micros() / 1_000_000);

        div()
            .size_full()
            .relative()
            .flex()
            .justify_center()
            .child(
                icon_button("play", icon_name, label, theme::text()).on_click(cx.listener(
                    |controls, _, window, cx| {
                        controls
                            .playback
                            .update(cx, |playback, cx| playback.toggle(window, cx));
                    },
                )),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(0.5))
                    .top(px(8.0))
                    .pl(px(24.0))
                    .flex()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(now)
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(format!("\u{a0}/ {total}")),
                    ),
            )
    }
}
