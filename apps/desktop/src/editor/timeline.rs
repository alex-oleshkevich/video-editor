mod agent_marks;
mod beats;
mod blocks;
mod clip_waves;
mod drag;
mod dropping;
mod fade;
mod pointing;
mod range;
mod rows;
mod trim;
mod volume;

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use editor_core::{
    Clip, ClipId, DEFAULT_MUSIC_VOLUME, Edge, FrameRate, Item, LandsOn, Media, MediaKind, MusicId,
    Operation, Overlay, Target, TimeBase, TrackKind, Video, VideoId,
};
use gpui::{
    App, Bounds, ContentMask, Context, Corners, CursorStyle, DispatchPhase, Div, DragMoveEvent,
    Entity, ExternalPaths, FocusHandle, Focusable, HitboxBehavior, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Pixels,
    Point, Render, RenderImage, ScrollEvent, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, Subscription, TouchPhase, Window, canvas, div, point, prelude::*, px,
    relative, size,
};
use gpui_component::Disableable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::ContextMenuExt;

use super::captions_panel::subtitle_file;
use super::crop;
use super::dragged;
use super::is_timeline_shown;
use super::menus;
use super::speech_tab::seconds_text;
use super::track_heads;
use super::{ClearRange, DeleteClip, EditText, SplitClip};
use super::{
    NextCut, PLAY_BUTTON_EDGE, PreviousCut, ToggleFullScreen, TogglePlayback, chat_width,
    toggle_playback,
};
use crate::agent_layer::{Reveal, changed_part};
use crate::language::tr;
use crate::parts::{
    Slider, button, clock_text, icon, icon_button, opener, plain_button, window_room,
};
use crate::playback::Playback;
use crate::session::{Filmstrip, Panel, Session, VideoSwitched, loudest};
use crate::settings::Settings;
use crate::theme;
use agent_marks::{ABOVE_ROWS, AgentMarks, Ground};
use beats::BeatMarks;
pub(super) use beats::CutBy;
use clip_waves::{ClipWaves, Picture as WavePicture, Sampling};
use drag::Dragged;
use dropping::{Dropping, Held};
pub(super) use fade::toggled_fade;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::tooltip::Tooltip;
use range::{BAR_HEIGHT, RangeMarks, paint_range, range_bar};
use rows::{FILM_HEIGHT, Rows, RowsScroll};
pub use rows::{Row, Toward};
use trim::{Trim, as_drawn};

const GUTTER: f32 = 24.0;
/// The mark of the agent's changes over the seek line, from the top of that line.
const CHANGED_PART_TOP: f32 = 2.0;
const CHANGED_PART_HEIGHT: f32 = 3.0;
/// One frame is not shown as no length at all.
const MIN_SHOWN_MILLIS: i64 = 100;
const MICROS_PER_SECOND: i64 = 1_000_000;
const TOOLS_LEFT: f32 = 14.0;
/// A tool button without its label (paddings, icon, the gap to the next one) and the room one
/// letter of a label takes. The letter is the Russian one, the wider of the two.
const TOOL_CHROME: f32 = 48.0;
const TOOL_LETTER: f32 = 7.6;
const TOOL_ICON_ONLY: f32 = 40.0;
// A button of a lower rank loses its words first when the bar is narrow.
const RARE: u8 = 0;
const COMMON: u8 = 1;
const FREQUENT: u8 = 2;
const KEYFRAME_SIZE: f32 = 18.0;
const KEYFRAME_BG_OPACITY: f32 = 0.65;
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
const HATCH_LINE: f32 = 2.0;
const HATCH_GAP: f32 = 6.0;
const HALF_GAP: f32 = 1.5;
const THUMBNAIL_WIDTH: f32 = 40.5;
/// The narrowest clip that shows its name, and the one that spells out that it is silent.
const NAME_FROM: f32 = 72.0;
const SILENT_WORD_FROM: f32 = 96.0;
const LABEL_HEIGHT: f32 = 16.0;
const LABEL_TEXT_SIZE: f32 = 11.0;
const LABEL_PADDING: f32 = 4.0;
const LABEL_INSET: f32 = 4.0;
const PICKED_INSET: f32 = 18.0;
const HANDLE_WIDTH: f32 = 10.0;
const MARK_SIZE: f32 = 22.0;
const MAX_NAME_CHARS: usize = 40;
const FRAME_BORDER: f32 = 2.0;
const BAR_STEP: f32 = 4.0;
const CLIP_WAVE_HEIGHT: f32 = 24.0;
const CLIP_WAVE_PADDING: f32 = 4.0;
const CLIP_BAR_WIDTH: f32 = 2.0;
const CLIP_BAR_INSET: f32 = 1.0;
const MUTED_BAR_STEP: f32 = 6.0;
/// A shorter piece of sound has room for its name only.
const NARROWEST_WAVE: f32 = 96.0;
const DRAG_START: f32 = 4.0;
const MIN_LABEL_GAP: f32 = 150.0;
const LABEL_WIDTH: f32 = 32.0;
const LABEL_SECONDS: [i64; 10] = [1, 2, 5, 10, 15, 30, 60, 300, 600, 1800];
const FIT_ZOOM: f32 = 0.42;
// A video this many times shorter than what is shown is fitted again.
const MUCH_SHORTER: i64 = 2;
const ZOOM_RANGE: f32 = 64.0;
const ZOOM_STEP: f32 = 0.05;
const DEFAULT_SECONDS: f32 = 24.0;
/// The line after the range tool, with the gap it adds.
const DIVIDER_ROOM: f32 = 5.0;
const DIVIDER_HEIGHT: f32 = 16.0;

/// Where time is on the screen.
#[derive(Clone, Copy, PartialEq)]
struct Scale {
    pixels_per_second: f32,
    scroll: f32,
    frame_rate: FrameRate,
}

type DragBlockLayout = (Scale, f32, f32, f32);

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
/// the mouse, only a new clip that does not fit or a video left much shorter does.
#[derive(Default)]
struct Fitted {
    clips: usize,
    frames: i64,
}

/// A pinch in progress: the zoom it started at and how far the fingers have scaled since.
#[derive(Clone, Copy)]
struct Pinch {
    zoom: f32,
    scale: f32,
}

enum Drag {
    Playhead,
    Keyframe {
        target: Target,
        start: i64,
        from: i64,
        to: i64,
        pointer_x: f32,
        scale: Scale,
        duration: i64,
    },
    Trim(Trim),
    Clip {
        clip_id: ClipId,
        from_x: f32,
        x: f32,
    },
    Fade {
        handle: fade::FadeHandle,
        from_x: f32,
        has_started: bool,
    },
    /// One point of the volume of the selected music.
    Point {
        music_id: MusicId,
        index: usize,
        from: (f32, f32),
        has_started: bool,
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
    /// A range being drawn, or one of its edges being dragged.
    Range {
        fixed: i64,
        moving: i64,
        from_x: f32,
        has_started: bool,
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
    /// What had the focus when the name field opened.
    opener: Option<FocusHandle>,
    _typed: Subscription,
}

/// The tracks in the order of their rows.
pub(super) fn track_list(video: &Video) -> Vec<(TrackKind, u32)> {
    let rows = Rows::of(video).list;

    rows.iter().map(|row| (row.kind, row.track)).collect()
}

pub struct TimelineView {
    session: Entity<Session>,
    playhead: Entity<PlayheadView>,
    agent_marks: Entity<AgentMarks>,
    play_controls: Entity<PlayControls>,
    zoom: f32,
    pinch: Option<Pinch>,
    fitted: Fitted,
    /// The video the zoom and the scroll belong to.
    video_shown: Option<VideoId>,
    scroll: f32,
    /// How far the rows are scrolled down.
    rows_scroll: RowsScroll,
    /// How many rows there were when the video's own was last brought into view.
    rows_shown: usize,
    /// Where a drag has got to since the last frame.
    pointer: Option<Point<Pixels>>,
    /// Where the pointer was when it first moved in a drag.
    drag_from: Option<Point<Pixels>>,
    width: f32,
    height: f32,
    /// The track whose name is being typed.
    renaming: Option<Renaming>,
    origin: Point<Pixels>,
    drag: Option<Drag>,
    /// A trim that was let go before core answered how far it goes.
    released: Option<Trim>,
    selected_keyframe: Option<(Target, i64)>,
    /// A press on one of several selected, with where it was.
    pressed: Option<(Item, f32)>,
    /// What is held over the timeline, and where it would land.
    dropping: Option<Dropping>,
    /// The kind of what is held, for which the rows make room until the drag ends.
    room: Option<TrackKind>,
    is_room_new: bool,
    /// How far below the video row the view starts when the drag ends: as before it, or as at the
    /// drop.
    scroll_after_drag: Option<f32>,
    edge_scrolled_at: Option<Instant>,
    is_snapping: bool,
    /// The range tool is armed.
    is_ranging: bool,
    beats: BeatMarks,
    clip_waves: ClipWaves,
    drag_blocks: Option<(DragBlockLayout, Entity<blocks::DragBlocks>)>,
    /// Whether the split button was drawn as ready.
    offers_split: bool,
    _session_changed: Subscription,
    _trim_changed: Subscription,
    _video_switched: Subscription,
    _playhead_moved: Subscription,
    _asked_to_see: Subscription,
}

impl TimelineView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();
        let timeline = cx.entity();
        // The view is cached, and the playhead alone does not draw it again.
        let playhead_moved = cx.observe(&playback, |timeline, _, cx| {
            if timeline.can_split(cx) != timeline.offers_split {
                cx.notify();
            }
        });

        let layer = session.read(cx).agent_layer.clone();
        let asked_to_see = cx.subscribe(&layer, |timeline, _, &Reveal(item, start), cx| {
            let video = timeline.session.read(cx).video();
            let row = timeline.rows(cx).of_item(video, item);
            timeline.reveal(row, start, timeline.middle(), cx);
        });

        let mut view = Self {
            playhead: cx.new(|cx| PlayheadView::new(playback.clone(), &timeline, cx)),
            agent_marks: cx.new(|cx| AgentMarks::new(session.clone(), &timeline, cx)),
            play_controls: cx.new(|cx| PlayControls::new(session.clone(), playback, cx)),
            _session_changed: cx.observe(&session.read(cx).echo.clone(), |timeline, echo, cx| {
                if echo.read(cx).is_look_only {
                    return;
                }
                timeline.drag_blocks = None;
                timeline.read_beats(cx);
                cx.notify();
            }),
            _trim_changed: cx.observe(&session, |timeline, session, cx| {
                if timeline.released.as_ref().is_some_and(|trim| {
                    !session
                        .read(cx)
                        .pending_trim
                        .as_ref()
                        .is_some_and(|request| trim.owns(request))
                }) {
                    timeline.released = None;
                    cx.notify();
                }
            }),
            _video_switched: cx.subscribe(&session, |timeline, _, _: &VideoSwitched, cx| {
                if matches!(timeline.drag, Some(Drag::Trim(_))) {
                    timeline.drag = None;
                }
                timeline.released = None;
                cx.notify();
            }),
            drag_blocks: None,
            offers_split: false,
            _playhead_moved: playhead_moved,
            _asked_to_see: asked_to_see,
            session,
            zoom: FIT_ZOOM,
            pinch: None,
            fitted: Fitted::default(),
            video_shown: None,
            scroll: 0.0,
            rows_scroll: RowsScroll::default(),
            rows_shown: 0,
            pointer: None,
            drag_from: None,
            width: 0.0,
            height: 0.0,
            renaming: None,
            origin: Point::default(),
            drag: None,
            released: None,
            selected_keyframe: None,
            pressed: None,
            dropping: None,
            room: None,
            is_room_new: false,
            scroll_after_drag: None,
            edge_scrolled_at: None,
            is_snapping: true,
            is_ranging: false,
            beats: BeatMarks::default(),
            clip_waves: ClipWaves::default(),
        };
        view.read_beats(cx);
        view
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
        let opener = opener(window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some(Renaming {
            kind,
            track,
            input,
            opener,
            _typed: typed,
        });
        cx.notify();
    }

    pub(super) fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        // After a click elsewhere the keys stay where the person put them.
        if renaming.input.focus_handle(cx).is_focused(window)
            && let Some(opener) = &renaming.opener
        {
            window.focus(opener, cx);
        }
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
        self.rows_of(self.session.read(cx))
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

        if let Some((start, _)) = video.span(item) {
            self.reveal(self.rows(cx).of_item(video, item), start, START, cx);
        }
        self.session
            .update(cx, |session, cx| session.select_item(item, cx));
        cx.notify();
    }

    /// The middle of the room for clips.
    fn middle(&self) -> f32 {
        (START + self.width) / 2.0
    }

    /// Scrolls so that this row and frame are in view: a frame that was not comes to `place`.
    fn reveal(&mut self, row: Option<Row>, start: i64, place: f32, cx: &mut Context<Self>) {
        let video = self.session.read(cx).video();
        let x = self.scale(video).x(start);
        if !(START..self.width - GUTTER).contains(&x) {
            self.scroll = (self.scroll + x - place).clamp(0.0, self.max_scroll(video));
        }
        if let Some(row) = row {
            let lowest = row.top + row.height - (self.height - ROWS_TOP);
            let offset = self.rows_scroll.offset.get();
            self.rows_scroll.offset.set(offset.min(row.top).max(lowest));
        }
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
            frames: shown_end(video),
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
        // A held clip makes the video longer. An edit since may have moved the end it was at.
        let held = self.dropping.as_ref().and_then(Dropping::landed);
        let held_end = held
            .filter(|landing| matches!(landing.on, LandsOn::Track(TrackKind::Main, _)))
            .map_or(0, |clip| clip.start.min(video.duration()) + clip.duration);
        (scale.x(shown_end(video).max(held_end)) + GUTTER - self.width).max(0.0)
    }

    pub fn zoom_by(&mut self, steps: i32, cx: &mut Context<Self>) {
        let zoom = self.zoom + steps as f32 * ZOOM_STEP;
        self.set_zoom(zoom, self.playhead_micros(cx), cx);
    }

    fn playhead_micros(&self, cx: &App) -> i64 {
        self.session.read(cx).playback.read(cx).micros()
    }

    /// The moment `micros` keeps its place on the screen.
    fn set_zoom(&mut self, zoom: f32, micros: i64, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(0.0, 1.0);
        if zoom == self.zoom {
            return;
        }
        let video = self.session.read(cx).video();
        let before = self.scale(video).x_of_micros(micros);

        self.zoom = zoom;
        let moved = self.scale(video).x_of_micros(micros) - before;
        self.scroll = (self.scroll + moved).clamp(0.0, self.max_scroll(video));
        cx.notify();
    }

    /// The moment under the pointer keeps its place on the screen. The zoom is counted from the
    /// start of the gesture, so that fingers moved back return it even from past a limit.
    fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        // A drag holds the scale it started with, so it ends the gesture: what the fingers did
        // during it must not arrive after it.
        if self.drag.is_some() || cx.has_active_drag() {
            self.pinch = None;
            return;
        }
        if event.phase == TouchPhase::Started {
            self.pinch = Some(Pinch {
                zoom: self.zoom,
                scale: 1.0,
            });
        }
        let Some(pinch) = &mut self.pinch else {
            return;
        };
        // Linux sends the change of a scale counted from the start of the gesture, macOS and
        // Windows the change since the event before.
        if cfg!(target_os = "linux") {
            pinch.scale += event.delta;
        } else {
            pinch.scale *= 1.0 + event.delta;
        }
        let Pinch { zoom, scale } = *pinch;
        if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            self.pinch = None;
        }

        // A NaN would stay in the zoom for good.
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let x = f32::from(event.position.x - self.origin.x).max(START);
        let micros = self.scale(self.session.read(cx).video()).micros(x);
        self.set_zoom(zoom + scale.ln() / ZOOM_RANGE.ln(), micros, cx);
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
        if self.selected_keyframe.take().is_some() {
            cx.notify();
        }
        let (x, y) = self.place(event.position);

        if self.press_range((x, y), window, cx) {
            return;
        }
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
        if self.press_fade((x, y), cx)
            || self.press_volume((x, y), event.click_count, window, cx)
            || self.press_on_several(event, window, cx)
        {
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
        // An edge cannot snap to a playhead that runs.
        let playback = self.session.read(cx).playback.clone();
        if playback.read(cx).is_playing() {
            playback.update(cx, |playback, cx| playback.toggle(window, cx));
        }
        match item {
            Item::Clip(clip_id) => self.press_clip(clip_id, x, window, cx),
            Item::Overlay(_) => {
                self.grab_overlay(x, cx);
            }
            Item::Title(_) | Item::Music(_) | Item::Caption(_) | Item::Effect(_) => {
                self.press_item(item, (x, y), cx);
            }
        }
    }

    fn press_item(&mut self, item: Item, (x, y): (f32, f32), cx: &mut Context<Self>) {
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
    }

    fn press_clip(&mut self, clip_id: ClipId, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        if let Some((clip_id, edge)) = session.selected_clip().and_then(|placed| {
            let left = scale.x(placed.start);
            let right = scale.x(placed.end());
            let is_at_start = (left - FRAME_BORDER..left + HANDLE_WIDTH).contains(&x);
            let is_at_end = (right - HANDLE_WIDTH..right + FRAME_BORDER).contains(&x);
            // On a short clip both handles can be under the pointer: the nearer edge wins.
            let edge = if is_at_start && (!is_at_end || x - left <= right - x) {
                Edge::Start
            } else if is_at_end {
                Edge::End
            } else {
                return None;
            };
            Some((placed.clip.clip_id, edge))
        }) {
            self.cancel_trim(window, cx);
            self.start_trim(clip_id, edge, x, cx);
            return;
        }

        self.drag = Some(Drag::Clip {
            clip_id,
            from_x: x,
            x,
        });
        self.session
            .update(cx, |session, cx| session.select(Some(clip_id), cx));
    }

    /// The later overlay is on top, so it is grabbed first. The selected one has handles.
    fn grab_overlay(&mut self, x: f32, cx: &mut Context<Self>) -> bool {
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
            self.snapped(edges, by, &[], video, &scale, false, cx)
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
        if let Some(Drag::Keyframe {
            start,
            from,
            to,
            pointer_x,
            scale,
            duration,
            ..
        }) = &mut self.drag
        {
            let x = f32::from(event.position.x - self.origin.x);
            let next = (*from + scale.frames_in(x - *pointer_x)).clamp(0, *duration - 1);
            if next != *to {
                *to = next;
                self.playhead.update(cx, |playhead, cx| {
                    if let Some(marker) = &mut playhead.keyframe_drag {
                        marker.x = px(scale.x(*start + next));
                        cx.notify();
                    }
                });
            }
            return;
        }

        if self.pointer.replace(event.position).is_none() {
            cx.on_next_frame(window, Self::follow_pointer);
        }
    }

    fn follow_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.pointer.take() else {
            return;
        };
        let (new_x, new_y) = self.place(position);
        if !matches!(self.drag, None | Some(Drag::Playhead)) {
            let from = *self.drag_from.get_or_insert(position);
            // A hand that shakes in a click is no drag.
            if (position - from).magnitude() >= f64::from(DRAG_START) {
                let layer = self.session.read(cx).agent_layer.clone();
                layer.update(cx, |layer, cx| layer.hide(cx));
            }
        }
        match &mut self.drag {
            None | Some(Drag::Keyframe { .. }) => {}
            Some(Drag::Frame { .. }) => self.draw_frame((new_x, new_y), cx),
            Some(Drag::Range { .. }) => self.drag_range(new_x, cx),
            Some(Drag::Overlay { .. }) => self.drag_overlay(new_x, window, cx),
            Some(Drag::Item { .. }) => self.drag_item((new_x, new_y), window, cx),
            Some(Drag::Fade { .. }) => self.drag_fade(new_x, window, cx),
            Some(Drag::Point { .. }) => self.drag_point((new_x, new_y), window, cx),
            Some(Drag::Playhead) => self.seek_to(new_x, window, cx),
            Some(Drag::Clip { x, .. }) => {
                *x = new_x;
                cx.notify();
            }
            Some(Drag::Trim(_)) => self.drag_trim(new_x, window, cx),
        }
    }

    fn mouse_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_pointer(window, cx);
        self.drag_from = None;
        let Some(drag) = self.drag.take() else {
            return;
        };
        cx.notify();
        if let Drag::Keyframe {
            target, from, to, ..
        } = drag
        {
            self.playhead.update(cx, |playhead, cx| {
                playhead.keyframe_drag = None;
                cx.notify();
            });
            if from != to && self.change_keyframe(target, from, Some(to), window, cx) {
                self.select_keyframe(target, to, window, cx);
            }
            return;
        }
        if let Drag::Range {
            fixed,
            moving,
            has_started,
            ..
        } = drag
        {
            self.end_range(has_started.then_some((fixed, moving)), cx);
            return;
        }
        if let Drag::Trim(trim) = drag {
            self.end_trim(trim, window, cx);
            return;
        }
        let x = self.place(window.mouse_position()).0;
        let is_of_several = self.pressed.is_some();
        self.end_press(x, cx);

        // A click moves the playhead on release: during a drag it stays, so edges snap to it.
        let clicked_from = match &drag {
            Drag::Clip { from_x, .. }
            | Drag::Overlay {
                edge: None,
                from_x,
                has_started: false,
                ..
            } => Some(*from_x),
            Drag::Item {
                edge: None,
                from,
                has_started: false,
                ..
            } => Some(from.0),
            _ => None,
        };
        if !is_of_several && clicked_from.is_some_and(|from_x| (x - from_x).abs() < DRAG_START) {
            self.seek_to(x, window, cx);
        }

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

    fn select_keyframe(
        &mut self,
        target: Target,
        at: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        if let Some((start, _, _)) = session.keyframes(target) {
            let playback = session.playback.clone();
            playback.update(cx, |playback, cx| playback.seek(start + at, window, cx));
            self.selected_keyframe = Some((target, at));
            cx.notify();
        }
    }

    fn change_keyframe(
        &self,
        target: Target,
        from: i64,
        to: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let session = self.session.read(cx);
        let Some((_, duration, keys)) = session.keyframes(target) else {
            return false;
        };
        if !keys.iter().any(|key| key.at == from)
            || to.is_some_and(|to| {
                !(0..duration).contains(&to)
                    || keys.iter().any(|key| {
                        key.at == to
                            && keys
                                .iter()
                                .any(|moved| moved.at == from && moved.property == key.property)
                    })
            })
        {
            return false;
        }
        let keyframes = keys
            .iter()
            .copied()
            .filter_map(|mut key| {
                if key.at == from {
                    key.at = to?;
                }
                Some(key)
            })
            .collect();
        let operation = Operation::SetKeyframes {
            video_id: session.video_id(),
            target,
            keyframes,
        };
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
        true
    }

    pub fn delete_keyframe(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((target, at)) = self.selected_keyframe.take() else {
            return false;
        };
        if self.keyframe_target(cx).map(|(selected, _)| selected) != Some(target) {
            return false;
        }
        cx.notify();
        self.change_keyframe(target, at, None, window, cx)
    }

    fn keyframe_target(&self, cx: &App) -> Option<(Target, TrackKind)> {
        let session = self.session.read(cx);
        if let Some(placed) = session.selected_clip() {
            Some((Target::ClipId(placed.clip.clip_id), TrackKind::Main))
        } else {
            session
                .selected_overlay()
                .map(|overlay| (Target::OverlayId(overlay.overlay_id), TrackKind::Overlays))
        }
    }

    fn keyframe_marks(
        &self,
        rows: &Rows,
        scale: &Scale,
        scroll: f32,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let Some((target, kind)) = self.keyframe_target(cx) else {
            return Vec::new();
        };
        let session = self.session.read(cx);
        let item = match target {
            Target::ClipId(clip_id) => Item::Clip(clip_id),
            Target::OverlayId(overlay_id) => Item::Overlay(overlay_id),
        };
        let Some(row) = rows.of_item(session.video(), item) else {
            return Vec::new();
        };
        let Some((start, duration, keys)) = session.keyframes(target) else {
            return Vec::new();
        };
        let is_locked = session.video().tracks.get(kind, 0).is_locked;
        let drag_scale = *scale;
        let top = row.top - scroll + row.height - KEYFRAME_SIZE;
        let times = keys.iter().map(|key| key.at).collect::<BTreeSet<_>>();
        times
            .into_iter()
            .filter(|at| (0..duration).contains(at))
            .filter_map(|at| {
                let is_dragged = matches!(self.drag, Some(Drag::Keyframe {
                        from,
                        target: dragged,
                        ..
                    }) if dragged == target && from == at);
                let x = scale.x(start + at);
                if !(HEADS_WIDTH..self.width).contains(&x)
                    || !(0.0..self.height - ROWS_TOP).contains(&top)
                {
                    return None;
                }
                let is_selected = self.selected_keyframe == Some((target, at));
                let label = format!("{} · {}", tr("Keyframe", "Ключевой кадр"), start + at);
                Some(
                    div()
                        .absolute()
                        .left(px(x - KEYFRAME_SIZE / 2.0))
                        .top(px(top))
                        .when(is_dragged, |marker| marker.opacity(0.0))
                        .child(
                            plain_button(("timeline-keyframe", at as usize), label)
                                .size(px(KEYFRAME_SIZE))
                                .justify_center()
                                .bg(theme::background().opacity(KEYFRAME_BG_OPACITY))
                                .aria_selected(is_selected)
                                .when(is_selected, |button| {
                                    button.border_1().border_color(theme::accent())
                                })
                                .text_color(if is_selected {
                                    theme::accent()
                                } else {
                                    theme::white()
                                })
                                .child("◆")
                                .on_action(cx.listener(|view, _: &TogglePlayback, window, cx| {
                                    toggle_playback(&view.session, window, cx);
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        view.select_keyframe(target, at, window, cx);
                                        if !is_locked {
                                            view.drag = Some(Drag::Keyframe {
                                                target,
                                                start,
                                                from: at,
                                                to: at,
                                                pointer_x: view.place(event.position).0,
                                                scale: drag_scale,
                                                duration,
                                            });
                                            view.playhead.update(cx, |playhead, cx| {
                                                playhead.keyframe_drag =
                                                    Some(point(px(x), px(ROWS_TOP + top)));
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .on_click(cx.listener(
                                    move |view, event: &gpui::ClickEvent, window, cx| {
                                        if event.is_keyboard() {
                                            view.select_keyframe(target, at, window, cx);
                                        }
                                        cx.stop_propagation();
                                    },
                                )),
                        ),
                )
            })
            .collect()
    }

    /// What `split_at_playhead` cuts: with nothing picked, the clip under the playhead.
    fn can_split(&self, cx: &App) -> bool {
        let session = self.session.read(cx);
        let frame = session.playback.read(cx).frame();
        if let Some(phrase) = session.selected_phrase() {
            return phrase.split(frame).is_some();
        }
        match session.selected_effect() {
            Some(layer) => layer.start < frame && frame < layer.end(),
            None => session.selected_music().is_some() || !session.video().clips.is_empty(),
        }
    }

    fn tools(&self, has_picked: bool, can_split: bool, cx: &mut Context<Self>) -> Div {
        let act = |act: fn(&mut Session, &mut Window, &mut Context<Session>)| {
            cx.listener(move |timeline, _, window, cx| {
                timeline
                    .session
                    .update(cx, |session, cx| act(session, window, cx));
            })
        };

        let session = self.session.read(cx);
        let is_clip = session.selected_clip().is_some();
        let has_range = session.range().is_some();
        let is_range_on = has_range || self.is_ranging;
        let range = tr("Range", "Отрезок");
        let split_edges = tr("Split at the edges", "Разрезать по краям");
        let clear = tr("Clear", "Снять");
        let is_cropping = crop::is_cropping(session, cx);
        let split = tr("Split", "Разрезать");
        let freeze = tr("Freeze frame", "Стоп-кадр");
        let crop_clip = tr("Crop", "Обрезать");
        let rotate = tr("Rotate", "Повернуть");
        let mirror = tr("Mirror", "Отразить");
        let duplicate = tr("Duplicate", "Дублировать");
        let delete = tr("Delete", "Удалить");
        let by_scene = tr("By scene", "По сценам");
        let by_beat = tr("By beat", "Под бит");
        let has_clips = !session.video().clips.is_empty();
        let is_phrase = session.selected_phrase().is_some();
        let can_join = session.joined_phrase().is_some();
        let join = tr("Join with the next", "Соединить со следующей");
        let shows_split = !has_range && (is_phrase || can_split || !has_picked);

        let tools = [
            (true, range, FREQUENT),
            (has_range, split_edges, FREQUENT),
            (shows_split, split, FREQUENT),
            (is_phrase, join, COMMON),
            (is_clip, freeze, RARE),
            (is_clip, crop_clip, FREQUENT),
            (is_clip, rotate, RARE),
            (is_clip, mirror, RARE),
            (!has_range && !is_clip, duplicate, COMMON),
            (true, delete, FREQUENT),
            (has_range, clear, COMMON),
            (!has_range, by_scene, COMMON),
            (!has_range, by_beat, COMMON),
        ];
        const ZOOM_ROOM: f32 = 270.0;
        // The lowest rank that keeps its words.
        let worded_from = (RARE..=FREQUENT)
            .find(|&from| {
                let needed: f32 = tools
                    .iter()
                    .filter(|(is_shown, ..)| *is_shown)
                    .map(|&(_, label, rank)| {
                        if rank < from {
                            TOOL_ICON_ONLY
                        } else {
                            TOOL_CHROME + label.chars().count() as f32 * TOOL_LETTER
                        }
                    })
                    .sum();
                TOOLS_LEFT + needed + DIVIDER_ROOM + ZOOM_ROOM <= self.width
            })
            .unwrap_or(FREQUENT + 1);
        let action = |id: &'static str,
                      icon_name: &'static str,
                      label: &'static str,
                      rank: u8,
                      enabled: bool| {
            Button::new(id)
                .ghost()
                .accessibility_label(label)
                .disabled(!enabled)
                .h(px(28.0))
                .px(px(8.0))
                .gap(px(8.0))
                .child(icon(
                    icon_name,
                    px(20.0),
                    if enabled {
                        theme::text()
                    } else {
                        theme::wave()
                    },
                ))
                .when(rank < worded_from, |button| button.tooltip(label))
                .when(rank >= worded_from, |button| button.child(label))
        };
        let on_clip = |act: fn(&Entity<Session>, &mut Window, &mut App)| {
            let session = self.session.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(&session, window, cx)
        };

        let range_tool = action("range", "range", range, FREQUENT, true)
            .aria_selected(is_range_on)
            .when(is_range_on, |button| button.bg(theme::raised()))
            .on_click(cx.listener(|timeline, _, _, cx| timeline.toggle_range_tool(cx)));
        let delete_tool = action("trash", "trash", delete, FREQUENT, has_picked || has_range)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(DeleteClip), cx));
        let tools = div()
            .absolute()
            .left(px(TOOLS_LEFT))
            .top(px(CONTROLS_TOP))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(range_tool)
            .child(div().w(px(1.0)).h(px(DIVIDER_HEIGHT)).bg(theme::line()));

        if has_range {
            return tools
                .child(
                    action("split-edges", "split", split_edges, FREQUENT, true)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(SplitClip), cx)),
                )
                .child(delete_tool)
                .child(
                    action("clear-range", "close", clear, COMMON, true)
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(ClearRange), cx)),
                );
        }

        tools
            .when(shows_split, |tools| {
                tools.child(
                    action("split", "split", split, FREQUENT, can_split)
                        .on_click(act(Session::split_at_playhead)),
                )
            })
            .when(is_phrase, |tools| {
                tools.child(
                    action("join", "merge", join, COMMON, can_join)
                        .on_click(act(Session::join_phrases)),
                )
            })
            .when(is_clip, |tools| {
                tools
                    .child(
                        action("crop", "crop", crop_clip, FREQUENT, is_clip)
                            .aria_selected(is_cropping)
                            .when(is_cropping, |button| button.bg(theme::raised()))
                            .on_click(on_clip(crop::start)),
                    )
                    .child(
                        action("freeze", "pause", freeze, RARE, is_clip)
                            .on_click(act(Session::freeze_at_playhead)),
                    )
                    .child(
                        action("rotate", "rotate", rotate, RARE, is_clip)
                            .on_click(on_clip(crop::rotate)),
                    )
                    .child(
                        action("mirror", "mirror", mirror, RARE, is_clip)
                            .on_click(on_clip(crop::mirror)),
                    )
            })
            .when(!is_clip, |tools| {
                tools.child(
                    action("duplicate", "copy", duplicate, COMMON, has_picked)
                        .on_click(act(Session::duplicate_selected)),
                )
            })
            .child(delete_tool)
            .child(
                action("cut-by-scene", "film", by_scene, COMMON, has_clips).on_click(cx.listener(
                    |timeline, _, window, cx| timeline.cut_by(CutBy::Scenes, window, cx),
                )),
            )
            .child(
                action("cut-by-beat", "sound", by_beat, COMMON, has_clips).on_click(
                    cx.listener(|timeline, _, window, cx| {
                        timeline.cut_by(CutBy::Beats, window, cx)
                    }),
                ),
            )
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
                    let _ = timeline.update(cx, |timeline, cx| {
                        timeline.set_zoom(value, timeline.playhead_micros(cx), cx)
                    });
                },
            )))
            .child(zoom_in)
            .child(fit)
    }

    pub(super) fn play_controls(&self) -> impl IntoElement + use<> {
        self.play_controls
            .clone()
            .cached(StyleRefinement::default().size_full())
    }

    fn hatched(&self, session: &Session, scale: &Scale) -> Vec<(f32, f32)> {
        let is_shown = session.panel() == Some(Panel::Captions);
        let ranges = session.hatched.as_deref().filter(|_| is_shown);

        ranges
            .into_iter()
            .flatten()
            .map(|&(from, to)| (scale.x(from), scale.x(to)))
            .filter(|&(left, right)| right > HEADS_WIDTH && left < self.width)
            .map(|(left, right)| (left.max(HEADS_WIDTH), right.min(self.width)))
            .collect()
    }

    fn picture(&mut self, session: &Session, scale: &Scale, rows: &Rows) -> Picture {
        let video = session.video();
        let project = session.project();
        let dragged = match &self.drag {
            Some(Drag::Clip { clip_id, from_x, x }) if (x - from_x).abs() >= DRAG_START => {
                Some((*clip_id, x - from_x))
            }
            _ => None,
        };
        let trimmed = match &self.drag {
            Some(Drag::Trim(trim)) => trim.drawn(session),
            _ => None,
        };
        let last = video.clips.len().saturating_sub(1);
        let film_top = rows
            .get(TrackKind::Main, 0)
            .map_or(ROWS_TOP, |row| self.screen_y(row));
        let film_visible = film_top + FILM_HEIGHT > ROWS_TOP && film_top < self.height;
        let wave_visible = film_top + FILM_HEIGHT - CLIP_WAVE_HEIGHT < self.height;
        let clip_waves = &mut self.clip_waves;
        let picked = session.picked();

        let mut clips: Vec<_> = video
            .placed_clips()
            .take(if film_visible { video.clips.len() } else { 0 })
            .filter_map(|lying| {
                let placed = as_drawn(lying, trimmed.as_ref());
                let clip = placed.clip;
                let trimmed_duration = trimmed
                    .as_ref()
                    .filter(|(_, trimmed)| trimmed.clip_id == clip.clip_id)
                    .map(|(_, trimmed)| {
                        let micros = video.frame_rate.frames_to_micros(trimmed.duration);
                        let text = seconds_text((micros / 1_000).max(MIN_SHOWN_MILLIS)).into();
                        // Between the neighbors, which stay where they are.
                        let from = scale.x(lying.start) - HALF_GAP;
                        let to = if lying.index < last {
                            scale.x(lying.end()) + HALF_GAP
                        } else {
                            self.width
                        };
                        (text, (from, to))
                    });
                let left = scale.x(placed.start) + if placed.index > 0 { HALF_GAP } else { 0.0 };
                let right =
                    scale.x(placed.end()) - if placed.index < last { HALF_GAP } else { 0.0 };
                let shift = dragged
                    .filter(|(clip_id, _)| *clip_id == clip.clip_id)
                    .map(|(_, shift)| shift);
                let offset = shift.unwrap_or(0.0);
                if right + offset < HEADS_WIDTH || left + offset > self.width {
                    return None;
                }

                let media = project.media(clip.media_id)?;
                let strip = session.filmstrip(clip.media_id);
                let first_slot = ((HEADS_WIDTH - left - offset) / THUMBNAIL_WIDTH)
                    .floor()
                    .max(0.0) as usize;
                let visible_right = right.min(self.width - offset);
                let slots = ((visible_right - left) / THUMBNAIL_WIDTH).ceil().max(0.0) as usize;
                let pictures =
                    slot_pictures(session, clip, media, scale, first_slot..slots, right - left);

                let has_sound = media.has_audio && !clip.is_frozen;
                let is_audible = has_sound && video.is_clip_audible(clip);
                let peaks = session.peaks(clip.media_id).filter(|_| is_audible);
                let mut wave = Vec::new();
                if has_sound && wave_visible && (peaks.is_some() || !is_audible) {
                    let first_gap = if placed.index == 0 { 0.0 } else { HALF_GAP };
                    let last_gap = if placed.index == last { 0.0 } else { HALF_GAP };
                    let width = (video.frame_rate.frames_to_micros(clip.duration) as f32 / 1e6)
                        * scale.pixels_per_second;
                    let micros_per_pixel = f64::from(clip.speed_percent) * 10_000.0
                        / f64::from(scale.pixels_per_second);
                    let inset = first_gap + CLIP_BAR_INSET;
                    let sampling = Sampling {
                        source_start: media.time_base.ticks_to_micros(clip.source_start)
                            + (f64::from(inset) * micros_per_pixel) as i64,
                        micros_per_pixel,
                        speed_percent: clip.speed_percent,
                        width: width - first_gap - last_gap - 2.0 * CLIP_BAR_INSET,
                    };
                    wave = clip_waves.pictures(
                        peaks,
                        sampling,
                        left + offset + CLIP_BAR_INSET,
                        (HEADS_WIDTH, self.width),
                    );
                }

                let name = (!strip.is_some_and(Filmstrip::is_unreadable))
                    .then(|| SharedString::from(&media.name));

                Some(ClipPicture {
                    name,
                    is_silent: has_sound && !is_audible,
                    is_picked: picked.contains(&Item::Clip(clip.clip_id)),
                    left,
                    right,
                    pictures,
                    is_first: placed.index == 0,
                    is_last: placed.index == last,
                    shift,
                    has_sound,
                    wave,
                    trimmed_duration,
                })
            })
            .collect();
        let trimmed_picture = clips
            .iter()
            .position(|clip| clip.trimmed_duration.is_some())
            .map(|at| clips.remove(at));

        let landing = self.drop_line(scale);
        let drop_x = dragged.and_then(|(clip_id, _)| {
            let Some(Drag::Clip { x, .. }) = &self.drag else {
                return None;
            };
            Some(drop_x(video, scale, clip_id, *x))
        });
        let selection = session
            .selected_clip()
            .filter(|_| dragged.is_none())
            .map(|placed| {
                let placed = as_drawn(placed, trimmed.as_ref());
                let left = scale.x(placed.start) + if placed.index > 0 { HALF_GAP } else { 0.0 };
                let right =
                    scale.x(placed.end()) - if placed.index < last { HALF_GAP } else { 0.0 };
                // A held edge stays in sight: it does not go under the track heads.
                if trimmed.is_some() {
                    (left.max(START), right.max(START))
                } else {
                    (left, right)
                }
            });

        let (sounds, bars, beats) = self.waves(session, scale, rows);

        Picture {
            film_top,
            sounds,
            clips,
            trimmed: trimmed_picture,
            selection,
            dragged_x: dragged.and_then(|(clip_id, shift)| {
                let placed = video.placed_clip(clip_id)?;
                Some((scale.x(placed.start) + shift, scale.x(placed.end()) + shift))
            }),
            drop_x: drop_x.or(landing),
            bars,
            beats,
            volume: self.volume_lines(session, scale, rows),
            outlines: self.outlines(session, scale, film_top),
            hatched: self.hatched(session, scale),
            frame: match &self.drag {
                Some(Drag::Frame { from, to }) => Some((*from, *to)),
                _ => None,
            },
            markers: video.markers.iter().map(|frame| scale.x(*frame)).collect(),
            past_end: (video.duration() > 0 && shown_end(video) > video.duration())
                .then(|| scale.x(video.duration())),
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
    fn waves(&self, session: &Session, scale: &Scale, rows: &Rows) -> MusicDrawing {
        let video = session.video();
        let rate = video.frame_rate;
        let (mut grounds, mut bars) = (Vec::new(), Vec::new());
        let mut beats = Vec::new();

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
            let time_base = session
                .project()
                .media(music.media_id)
                .map_or(TimeBase::MICROS, |media| media.time_base);
            let visible = scale.frame(left.max(START))..=scale.frame(right.min(self.width));
            let mut last_pixel = i32::MIN;
            for frame in self.beats_in(music, video, time_base, visible) {
                let x = scale.x(frame);
                let pixel = x as i32;
                if x >= START && pixel > last_pixel {
                    beats.push((x, top, 1.0, row.height));
                    last_pixel = pixel;
                }
            }
            let Some(peaks) = session
                .peaks(music.media_id)
                .filter(|_| right - left >= NARROWEST_WAVE)
            else {
                continue;
            };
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
            let room = (top + 4.0, row.height - 8.0);
            self.push_bars(&mut bars, &sound, (left, right), room, scale);
        }

        if let Some((landing, media_id, source_start)) = self.held_sound()
            && let Some(row) = rows.of_landing(&landing)
            && let Some(peaks) = session.peaks(media_id)
            && let Some(media) = session.project().media(media_id)
        {
            let sound = Sound {
                start: rate.frames_to_micros(landing.start),
                source_start: media.time_base.ticks_to_micros(source_start),
                volume: DEFAULT_MUSIC_VOLUME,
                peaks,
            };
            let end = scale.x(landing.start + landing.duration) - 1.0;
            let across = (scale.x(landing.start) + 1.0, end);
            let room = (self.screen_y(row) + 4.0, row.height - 8.0);
            self.push_bars(&mut bars, &sound, across, room, scale);
        }

        (grounds, bars, beats)
    }

    /// The bars of one sound, where it is in sight.
    fn push_bars(
        &self,
        bars: &mut Vec<Bar>,
        sound: &Sound,
        (left, right): (f32, f32),
        room: (f32, f32),
        scale: &Scale,
    ) {
        // The bars keep their places while the timeline scrolls.
        let first = ((left.max(START) - START + self.scroll) / BAR_STEP).ceil() as i64;
        for index in first.. {
            let x = START + index as f32 * BAR_STEP + 1.0 - self.scroll;
            if x + 2.0 > right.min(self.width) {
                break;
            }
            let level = sound.level(scale.micros(x), scale.micros(x + BAR_STEP));
            bars.push((x, level.min(1.0), room));
        }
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
            .on_action(cx.listener(|timeline, _: &TogglePlayback, window, cx| {
                toggle_playback(&timeline.session, window, cx);
            }))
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
                    session.show_panel(Some(Panel::Transitions), cx);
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
type MusicDrawing = (Vec<(Area, bool)>, Vec<Bar>, Vec<Area>);

/// Everything the canvas paints, worked out before painting.
struct Picture {
    film_top: f32,
    /// Where the speech tab would cut, along the video track.
    hatched: Vec<(f32, f32)>,
    /// The grounds of the music blocks, and whether their track is silent.
    sounds: Vec<(Area, bool)>,
    clips: Vec<ClipPicture>,
    /// The clip whose handle is held. It lies over its neighbors.
    trimmed: Option<ClipPicture>,
    selection: Option<(f32, f32)>,
    dragged_x: Option<(f32, f32)>,
    drop_x: Option<f32>,
    /// Where each bar is, how loud it is, and the top and height of its row.
    bars: Vec<Bar>,
    beats: Vec<Area>,
    volume: Vec<volume::VolumeLine>,
    outlines: Vec<Area>,
    /// The corners of the frame that is being drawn.
    frame: Option<((f32, f32), (f32, f32))>,
    markers: Vec<f32>,
    /// Where the video ends, if music goes on after it.
    past_end: Option<f32>,
}

struct ClipPicture {
    /// Not there for a file that cannot be read: its own mark names it.
    name: Option<SharedString>,
    is_silent: bool,
    is_picked: bool,
    left: f32,
    right: f32,
    pictures: Vec<(usize, Option<Arc<RenderImage>>)>,
    is_first: bool,
    is_last: bool,
    shift: Option<f32>,
    has_sound: bool,
    wave: Vec<WavePicture>,
    /// The new length of a clip whose handle is held, with the room its words may take beside it.
    trimmed_duration: Option<(SharedString, (f32, f32))>,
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
        for (left, right) in self.hatched {
            let ground = area(bounds, left, film_top, right - left, FILM_HEIGHT);
            let stripes = gpui::pattern_slash(theme::white().opacity(0.7), HATCH_LINE, HATCH_GAP);
            window.paint_quad(gpui::fill(ground, theme::black().opacity(0.5)));
            window.paint_quad(gpui::fill(ground, stripes));
        }
        // Under the music blocks: what goes past the end stays readable.
        if let Some(x) = self.past_end {
            paint_past_end(bounds, x, window);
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

        window.paint_layer(|window| {
            let color = theme::wave();
            for (x, level, (row_top, row_height)) in self.bars {
                let height = (level * row_height).max(2.0);
                let top = row_top + (row_height - height) / 2.0;
                let bar = area(bounds, x, top, 2.0, height);
                window.paint_quad(gpui::fill(bar, color).corner_radii(px(1.0)));
            }
            for (left, top, width, height) in self.beats {
                let mark = area(bounds, left, top, width, height);
                window.paint_quad(gpui::fill(mark, theme::accent()));
            }
        });
        for line in self.volume {
            line.paint(bounds, window);
        }
        let border = gpui::BorderStyle::Solid;
        for (left, top, width, height) in self.outlines {
            let frame = area(bounds, left, top, width, height);
            window.paint_quad(gpui::outline(frame, theme::accent(), border));
        }
        // After the shade of what is past the end, which it may be extended into.
        if let Some(clip) = &self.trimmed {
            clip.paint(bounds, film_top, window);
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
    /// The clip's name over its pictures and, on a silent one, a word where the wave would be.
    fn labels(
        &self,
        film_top: f32,
        view_width: f32,
        trimmed: Option<(f32, f32)>,
        window: &Window,
    ) -> impl Iterator<Item = Div> {
        let shift = self.shift.unwrap_or(0.0);
        let left = (self.left + shift).max(HEADS_WIDTH);
        let width = words_end(left, (self.right + shift).min(view_width), trimmed) - left;
        // A picked clip has its trim handle and fade dot at this edge.
        let inset = if self.is_picked {
            PICKED_INSET
        } else {
            LABEL_INSET
        };
        let room = width - inset - LABEL_INSET;
        let tag = move |top: f32| {
            div()
                .absolute()
                .left(px(left + inset))
                .top(px(top))
                .h(px(LABEL_HEIGHT))
                .px(px(LABEL_PADDING))
                .flex()
                .items_center()
                .gap_1()
                .overflow_hidden()
                .rounded(px(4.0))
                .text_size(px(LABEL_TEXT_SIZE))
                .line_height(px(LABEL_HEIGHT))
        };

        let top_tag = move || {
            tag(film_top + LABEL_INSET)
                .bg(theme::shade())
                .text_color(theme::white())
        };
        let name = match &self.trimmed_duration {
            // Also on a clip too narrow for its name: then in the room beside it, if there is any.
            Some((duration, (from, to))) => {
                let from = from.min(self.left).max(HEADS_WIDTH);
                let to = to.max(self.right).min(view_width);
                let run = window.text_style().to_run(duration.len());
                let line = window.text_system().shape_line(
                    duration.clone(),
                    px(LABEL_TEXT_SIZE),
                    &[run],
                    None,
                );
                let tag_width = f32::from(line.width).ceil() + 2.0 * LABEL_PADDING;
                let last = to - tag_width;
                (last >= from).then(|| {
                    let x = (left + inset).clamp(from, last);
                    let tag = top_tag().left(px(x)).w(px(tag_width));
                    tag.whitespace_nowrap().child(duration.clone())
                })
            }
            None => self
                .name
                .clone()
                .filter(|_| width >= NAME_FROM)
                .map(|name| {
                    top_tag()
                        .max_w(px(room))
                        .child(div().min_w_0().truncate().child(name))
                }),
        };
        let silent = (self.is_silent && width >= NAME_FROM).then(|| {
            tag(film_top + FILM_HEIGHT - LABEL_HEIGHT - 2.0)
                .max_w(px(room))
                .bg(theme::raised())
                .text_color(theme::muted())
                .child(icon("volume-off", px(14.0), theme::muted()))
                .when(width >= SILENT_WORD_FROM, |mark| {
                    mark.child(tr("Muted", "Без звука"))
                })
        });

        name.into_iter().chain(silent)
    }

    fn paint(&self, bounds: Bounds<Pixels>, film_top: f32, window: &mut Window) {
        let shift = self.shift.unwrap_or(0.0);
        let radius = |is_outer: bool| if is_outer { px(10.0) } else { px(4.0) };
        let (left_radius, right_radius) = (radius(self.is_first), radius(self.is_last));
        let thumbnail_height = if self.has_sound {
            FILM_HEIGHT - CLIP_WAVE_HEIGHT
        } else {
            FILM_HEIGHT
        };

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
            let place = area(
                bounds,
                left + shift,
                film_top,
                right - left,
                thumbnail_height,
            );
            let corner = |is_end, radius| if is_end { radius } else { px(0.0) };
            let corners = Corners {
                top_left: corner(is_left_end, left_radius),
                bottom_left: corner(is_left_end && !self.has_sound, left_radius),
                top_right: corner(is_right_end, right_radius),
                bottom_right: corner(is_right_end && !self.has_sound, right_radius),
            };

            let image = picture.size(0);
            let ratio = i32::from(image.width) as f32 / i32::from(image.height) as f32;
            let image_width = (FILM_HEIGHT * ratio).max(THUMBNAIL_WIDTH);
            let image_height = image_width / ratio;
            let image_place = area(
                bounds,
                left + shift - (image_width - THUMBNAIL_WIDTH) / 2.0,
                film_top - (image_height - thumbnail_height) / 2.0,
                image_width,
                image_height,
            );
            if let Err(error) =
                window.paint_image(place, image_place, corners, picture.clone(), 0, false)
            {
                tracing::warn!(%error, "cannot draw a thumbnail");
            }
        }

        for wave in &self.wave {
            let top = film_top + thumbnail_height;
            let place = area(bounds, wave.left, top, wave.width, CLIP_WAVE_HEIGHT);
            let (left, right) = wave.visible;
            let visible = area(bounds, left, top, right - left, CLIP_WAVE_HEIGHT);
            if let Err(error) = window.paint_image(
                visible,
                place,
                Corners::default(),
                wave.image.clone(),
                0,
                false,
            ) {
                tracing::warn!(%error, "cannot draw a waveform tile");
            }
        }
    }
}

/// The thumbnails in the slots of a clip that is `width` wide.
fn slot_pictures(
    session: &Session,
    clip: &Clip,
    media: &Media,
    scale: &Scale,
    slots: Range<usize>,
    width: f32,
) -> Vec<(usize, Option<Arc<RenderImage>>)> {
    let strip = session.filmstrip(clip.media_id);

    slots
        .map(|slot| {
            let middle = (slot as f32 + 0.5) * THUMBNAIL_WIDTH;
            let frames = scale.frames_in(middle.min(width));
            let ticks = clip.source_ticks_at(frames, scale.frame_rate, media.time_base);
            (slot, strip.and_then(|strip| strip.at(ticks)).cloned())
        })
        .collect()
}

/// Where the words of a clip must stop: a clip that is being trimmed lies over its neighbors.
fn words_end(left: f32, right: f32, trimmed: Option<(f32, f32)>) -> f32 {
    match trimmed {
        Some((from, to)) if left < to => right.min(from),
        _ => right,
    }
}

fn unreadable_mark(name: &str, (left, top): (f32, f32), width: f32) -> Div {
    let label = format!(
        "{}: {name}",
        tr("Cannot open the file", "Файл не открывается")
    );

    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .h(px(FILM_HEIGHT))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .overflow_hidden()
        .text_size(px(11.0))
        .child(icon("warning", px(16.0), theme::text()))
        .child(div().min_w_0().truncate().child(label))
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
        self.width = (window_room(window).width - chat_width(cx)).into();
        self.scroll_held(window, cx);
        let session = self.session.read(cx);
        let video = session.video();
        let (clips, frames) = (video.clips.len(), shown_end(video));
        let has_grown = clips > self.fitted.clips && frames > self.fitted.frames;
        // Not during a drag, which would lose the cut it holds.
        let has_shrunk = self.drag.is_none() && frames * MUCH_SHORTER < self.fitted.frames;
        // Each video opens fitted to its own length.
        let is_other_video = self.video_shown.replace(video.video_id) != Some(video.video_id);
        if is_other_video {
            self.zoom = FIT_ZOOM;
            self.scroll = 0.0;
        }
        let is_refit = (has_grown || has_shrunk) && self.zoom == FIT_ZOOM;
        if is_other_video || clips == 0 || is_refit {
            self.fitted = Fitted { clips, frames };
        }
        self.fitted.clips = self.fitted.clips.min(clips);
        self.scroll = self.scroll.min(self.max_scroll(video));
        // After the zoom and the scroll: the release asks with those too.
        self.point_again(window, cx);
        let session = self.session.read(cx);
        let video = session.video();
        let rows = self.rows_of(session);
        self.rows_scroll.content.set(rows.height);
        // Once when the project opens and again for a new track; in between the person scrolls.
        // A row that is there only while something is held does not count.
        if self.height > 0.0 && !cx.has_active_drag() {
            // A title held over the video stays a frame longer than the drag: only real rows count.
            let is_held = self.room.is_some() || self.coming(session).is_some();
            let without_it = is_held.then(|| Rows::of(video));
            let real = without_it.as_ref().unwrap_or(&rows);
            if real.list.len() > self.rows_shown {
                self.rows_scroll.offset.set(real.main_top());
            }
            self.rows_shown = real.list.len();
        }
        let new_row = rows.new_row;
        let mut scroll_y = self.rows_scroll.offset.get();
        // Once, when the drag starts, the room is brought into view and the video row is kept near
        // its place. Then only the wheel scrolls.
        let lane_row = (self.room == Some(TrackKind::Overlays))
            .then(|| rows.get(TrackKind::Overlays, 0))
            .flatten();
        if std::mem::take(&mut self.is_room_new)
            && let Some(row) = new_row.or(lane_row)
        {
            let lowest = row.top + row.height - (self.height - ROWS_TOP);
            let pushed_down = rows.main_top() - Rows::of(video).main_top();
            scroll_y = (scroll_y + pushed_down).max(lowest).min(row.top);
        }
        let scroll_y = scroll_y.min(self.max_scroll_y(&rows));
        self.rows_scroll.offset.set(scroll_y);

        let scale = self.scale(video);
        self.clip_waves.begin_frame(window);
        let picture = self.picture(session, &scale, &rows);
        let trimmed = picture.trimmed.as_ref().map(|clip| (clip.left, clip.right));
        let duration = video.frame_rate.frames_to_micros(video.duration());
        let selected = session
            .selected_clip()
            .map(|placed| (placed.start, placed.end()));
        // The selected clip has its trim handles at its cuts. A range edge snaps to a cut, where
        // a mark would take the press.
        let is_range_on = self.is_ranging || session.range().is_some();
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
            .filter_map(|(before, after)| {
                let cut = after.start;
                let is_covered =
                    trimmed.is_some_and(|(from, to)| (from..to).contains(&scale.x(cut)));
                let is_visible = (START..self.width).contains(&scale.x(cut)) && !is_covered;
                let has_handle = selected.is_some_and(|(start, end)| cut == start || cut == end);
                (is_visible && !has_handle && !is_range_on)
                    .then_some((cut, before.clip.transition.is_some()))
            })
            .collect();
        let labels = ruler_labels(&scale, duration, self.width);
        let film_top = rows.main_top() - scroll_y;
        let unreadable: Vec<_> = video
            .placed_clips()
            .filter(|placed| {
                session
                    .filmstrip(placed.clip.media_id)
                    .is_some_and(Filmstrip::is_unreadable)
            })
            .filter_map(|placed| {
                let media = session.project().media(placed.clip.media_id)?;
                let left = scale.x(placed.start).max(HEADS_WIDTH);
                let width = words_end(left, scale.x(placed.end()), trimmed) - left;
                (width > 0.0 && left < self.width)
                    .then(|| unreadable_mark(&media.name, (left, film_top), width))
            })
            .collect();
        let labels_of_clips: Vec<_> = picture
            .clips
            .iter()
            .flat_map(|clip| clip.labels(film_top, self.width, trimmed, window))
            .chain(
                picture
                    .trimmed
                    .iter()
                    .flat_map(|clip| clip.labels(film_top, self.width, None, window)),
            )
            .collect();
        let height = self.height - ROWS_TOP;
        let layout = (scale, scroll_y, self.width, height);
        let visible = (scroll_y, self.width, height);
        let block_elements: Vec<_> = if matches!(self.drag, Some(Drag::Clip { .. } | Drag::Trim(_)))
        {
            if self
                .drag_blocks
                .as_ref()
                .is_none_or(|(key, _)| *key != layout)
            {
                let blocks = blocks::blocks(session, &scale, &rows, visible);
                let view = cx.new(|_| blocks::DragBlocks {
                    session: self.session.clone(),
                    blocks,
                });
                self.drag_blocks = Some((layout, view));
            }
            self.drag_blocks
                .iter()
                .map(|(_, view)| {
                    view.clone()
                        .cached(StyleRefinement::default().absolute().size_full())
                        .into_any_element()
                })
                .collect()
        } else {
            self.drag_blocks = None;
            blocks::blocks(session, &scale, &rows, visible)
                .into_iter()
                .map(|block| blocks::element(block, &self.session))
                .collect()
        };
        let session = self.session.read(cx);
        let drop_block = self.drop_block(session, &scale, &rows, new_row);
        let drop_head = self.drop_head(new_row);
        let lit_cuts = self.lit_cuts(session.video(), &scale, &rows);
        let drop_label = self.drop_label(session, &scale, &rows);
        // Its dots and keyframes are where the clip was, not where its edge is held.
        let fade_dots: Vec<_> = self
            .fade_handles(session)
            .into_iter()
            .filter(|_| trimmed.is_none())
            .map(fade::fade_dot)
            .collect();
        let has_picked = !session.picked().is_empty();
        self.clip_waves.prepare(cx);
        let marks_of_range = {
            let session = self.session.read(cx);
            RangeMarks {
                range: session.range(),
                video_end: session.video().duration(),
                is_ranging: self.is_ranging,
            }
        };
        self.playhead.update(cx, |playhead, cx| {
            playhead.set_ruler(scale, labels, marks_of_range, cx)
        });
        let ground = Ground {
            scale,
            rows: rows.clone(),
            scroll_y,
            width: self.width,
            height: self.height,
        };
        self.agent_marks
            .update(cx, |marks, cx| marks.set_ground(ground, cx));

        let marks: Vec<_> = cuts
            .into_iter()
            .map(|(cut, has_transition)| {
                let left = scale.x(cut) - MARK_SIZE / 2.0;
                self.cut_mark(cut, has_transition, (left, mark_top), cx)
            })
            .collect();
        let (project, video_id) = {
            let session = self.session.read(cx);
            (session.project().clone(), session.video_id())
        };
        // A track that is not there yet has no head of its own, only its name.
        let heads: Vec<_> = rows
            .list
            .iter()
            .filter(|row| new_row.is_none_or(|new| new != **row))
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
        let can_split = self.can_split(cx);
        self.offers_split = can_split;
        let timeline = cx.weak_entity();
        let rows_view = self.rows_scroll.view.clone();
        let is_dragging = self.drag.is_some();
        let menu_session = self.session.clone();
        let keyframe_marks = if trimmed.is_none() {
            self.keyframe_marks(&rows, &scale, scroll_y, cx)
        } else {
            Vec::new()
        };

        div()
            .id("timeline")
            .size_full()
            .relative()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::point_menu))
            .on_drag_move(cx.listener(
                |timeline, event: &DragMoveEvent<dragged::Dragged>, window, cx| {
                    let (position, bounds) = (event.event.position, event.bounds);
                    let rate = timeline.session.read(cx).video().frame_rate;
                    let held = Held::of(event.drag(cx), rate);
                    timeline.point_drop(position, bounds, held, window, cx);
                },
            ))
            .on_drag_move(cx.listener(
                |timeline, event: &DragMoveEvent<ExternalPaths>, window, cx| {
                    let (position, bounds) = (event.event.position, event.bounds);
                    let held = match subtitle_file(event.drag(cx).paths()) {
                        Some(_) => Held::Subtitles,
                        None => Held::Files,
                    };
                    timeline.point_drop(position, bounds, held, window, cx);
                },
            ))
            .on_drop(cx.listener(Self::drop_dragged))
            .on_drop(cx.listener(|timeline, paths: &ExternalPaths, window, cx| {
                timeline.drop_paths(paths.paths().to_vec(), window, cx);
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
                        move |bounds, window, cx| {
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

                            window.insert_hitbox(bounds, HitboxBehavior::Normal)
                        }
                    },
                    move |bounds, hitbox, window, _| {
                        // Not `.on_pinch`: it ignores the gesture after a key press until the
                        // mouse moves.
                        let pinched = timeline.clone();
                        window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble
                                && hitbox.is_hovered_at(event.position, window)
                            {
                                let _ =
                                    pinched.update(cx, |timeline, cx| timeline.pinch(event, cx));
                            }
                        });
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
                    .children(labels_of_clips)
                    .children(unreadable)
                    .children(block_elements)
                    .children(drop_block)
                    .children(fade_dots)
                    .children(marks)
                    .children(lit_cuts)
                    .children(keyframe_marks)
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
                    .children(heads)
                    .children(drop_head),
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
            .child(self.tools(has_picked, can_split, cx))
            .child(self.zoom_controls(cx))
            .children(drop_label)
            .context_menu(move |menu, _, cx| menus::on_timeline(menu, &menu_session, cx))
    }
}

impl TimelineView {
    /// What the agent changes, over the rows right of the track names.
    pub fn agent_parts(&self) -> Div {
        let top = ROWS_TOP - ABOVE_ROWS;

        div().absolute().top_0().left_0().size_full().child(
            div()
                .absolute()
                .top(px(top))
                .bottom_0()
                .left(px(HEADS_WIDTH))
                .right_0()
                .overflow_hidden()
                // Inside, a point is where it is on the timeline.
                .child(
                    div()
                        .absolute()
                        .top(px(-top))
                        .bottom_0()
                        .left(px(-HEADS_WIDTH))
                        .right_0()
                        .child(
                            self.agent_marks
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                ),
        )
    }

    /// What playback moves. It is drawn beside the timeline, not in it: GPUI draws every ancestor
    /// of a view that changed again, and the timeline is costly.
    pub fn moving_parts(&self) -> Div {
        div().absolute().top_0().left_0().size_full().child(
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
        .unwrap_or_else(|| {
            let last = LABEL_SECONDS[LABEL_SECONDS.len() - 1];
            let multiples = (MIN_LABEL_GAP / (last as f32 * scale.pixels_per_second)).ceil();
            last * multiples as i64
        });
    let first = (scale.micros(0.0) / 1_000_000 / step).max(0);

    (first..)
        .map(|index| index * step)
        .take_while(|seconds| seconds * 1_000_000 < duration)
        .map(|seconds| (scale.x_of_micros(seconds * 1_000_000), seconds))
        // A label with no room to its right would wrap or be cut: it is left out.
        .take_while(|(x, _)| x + LABEL_WIDTH <= width)
        .map(|(x, seconds)| (x, clock_text(seconds).into()))
        .collect()
}

/// The timeline goes on to the end of the music; playback and export stop at the video's.
fn shown_end(video: &Video) -> i64 {
    video
        .music
        .iter()
        .map(|music| music.start + music.duration)
        .fold(video.duration(), i64::max)
}

fn paint_past_end(bounds: Bounds<Pixels>, x: f32, window: &mut Window) {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let left = x.max(HEADS_WIDTH);
    let ground = area(bounds, left, 0.0, (width - left).max(0.0), height);
    window.paint_quad(gpui::fill(ground, theme::shade()));
    // Scrolled under the track names, the end has no line to show.
    if x >= HEADS_WIDTH {
        let line = area(bounds, x, 0.0, 1.0, height);
        window.paint_quad(gpui::fill(line, theme::muted()));
    }
}

/// Moves on every frame of playback, so it is a view of its own.
struct PlayheadView {
    playback: Entity<Playback>,
    scale: Option<Scale>,
    keyframe_drag: Option<Point<Pixels>>,
    /// The range as the mouse draws it, before the session has it.
    drawn_range: Option<(i64, i64)>,
    range_marks: RangeMarks,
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
            keyframe_drag: None,
            drawn_range: None,
            range_marks: RangeMarks::default(),
            labels: Vec::new(),
        }
    }

    fn set_ruler(
        &mut self,
        scale: Scale,
        labels: Vec<(f32, SharedString)>,
        range_marks: RangeMarks,
        cx: &mut Context<Self>,
    ) {
        self.scale = Some(scale);
        self.labels = labels;
        self.range_marks = range_marks;
        cx.notify();
    }
}

impl Render for PlayheadView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let micros = self.playback.read(cx).micros();
        let x = self.scale.map(|scale| scale.x_of_micros(micros));
        let marks = self.range_marks;
        let range = self.scale.zip(self.drawn_range.or(marks.range));
        let bar = range.map(|(scale, (from, to))| (scale.x(from), scale.x(to)));
        let is_free = |label_x: f32| {
            let under_bar =
                bar.is_some_and(|(left, right)| label_x < right && label_x + LABEL_WIDTH > left);
            !under_bar
                && x.is_none_or(|x| !(label_x - HEAD_WIDTH..label_x + LABEL_WIDTH).contains(&x))
        };
        // Under the bar of the range, the head of the playhead starts below it.
        let head_top = match (x, bar) {
            (Some(x), Some((left, right)))
                if x + HEAD_WIDTH / 2.0 > left && x - HEAD_WIDTH / 2.0 < right =>
            {
                RULER_TOP + BAR_HEIGHT
            }
            _ => PLAYHEAD_TOP,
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
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .whitespace_nowrap()
                    .text_color(theme::muted())
                    .child(label.clone())
            });
        let line = canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                if let Some((scale, range)) = range {
                    paint_range(bounds, &scale, range, marks.video_end, window);
                }
                if let Some(x) = x {
                    paint_playhead(bounds, x, head_top, window);
                }
            },
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .relative()
            .cursor(CursorStyle::Arrow)
            .when(marks.is_ranging, |ruler| {
                ruler.child(
                    div()
                        .absolute()
                        .top(px(RULER_TOP))
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .cursor(CursorStyle::Crosshair),
                )
            })
            .children(labels)
            .children(range.map(|(scale, range)| range_bar(&scale, range)))
            .child(line)
            .children(self.keyframe_drag.map(|marker| {
                div()
                    .absolute()
                    .left(marker.x - px(KEYFRAME_SIZE / 2.0))
                    .top(marker.y)
                    .size(px(KEYFRAME_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(KEYFRAME_SIZE / 2.0))
                    .bg(theme::background().opacity(KEYFRAME_BG_OPACITY))
                    .text_color(theme::accent())
                    .child("◆")
            }))
    }
}

fn paint_playhead(bounds: Bounds<Pixels>, x: f32, head_top: f32, window: &mut Window) {
    let line_top = head_top + 8.0;
    let height = f32::from(bounds.size.height) - line_top;
    let line = area(bounds, x - 1.0, line_top, 2.0, height);
    window.paint_quad(gpui::fill(line, theme::accent()).corner_radii(px(1.0)));

    let head = area(bounds, x - HEAD_WIDTH / 2.0, head_top, HEAD_WIDTH, 14.0);
    window.paint_quad(gpui::fill(head, theme::accent()).corner_radii(Corners {
        top_left: px(3.0),
        top_right: px(3.0),
        bottom_left: px(5.0),
        bottom_right: px(5.0),
    }));
}

struct PlayControls {
    session: Entity<Session>,
    playback: Entity<Playback>,
    _changed: [Subscription; 3],
}

impl PlayControls {
    fn new(session: Entity<Session>, playback: Entity<Playback>, cx: &mut Context<Self>) -> Self {
        let layer = session.read(cx).agent_layer.clone();

        Self {
            _changed: [
                cx.observe(&layer, |_, _, cx| cx.notify()),
                cx.observe(&playback, |_, _, cx| cx.notify()),
                // The seek line comes and goes with the timeline.
                cx.observe_global::<Settings>(|_, cx| cx.notify()),
            ],
            session,
            playback,
        }
    }

    fn seek_line(&self, cx: &App) -> Slider {
        let video = self.session.read(cx).video();
        let last = (video.duration() - 1).max(1) as f32;
        let cuts = video.placed_clips().skip(1);
        let cuts = cuts.map(|placed| placed.start as f32 / last).collect();
        let second = video.frame_rate.micros_to_frames(MICROS_PER_SECOND) as f32;
        let value = self.playback.read(cx).frame() as f32 / last;
        let playback = self.playback.clone();

        Slider::new(
            "seek",
            tr("Playback position", "Позиция воспроизведения"),
            value,
            move |value, _, window, cx| {
                playback.update(cx, |playback, cx| {
                    playback.seek((value * last).round() as i64, window, cx);
                });
            },
        )
        .seek_line(cuts, second / last)
    }

    /// Where the agent changed something, as parts of the seek line.
    fn changed_parts(&self, cx: &App) -> Vec<Div> {
        let session = self.session.read(cx);
        let last = session.video().duration().max(1) as f32;
        let layer = session.agent_layer.read(cx);
        let show = layer.show.as_ref().filter(|show| !show.is_over());

        show.map(|show| show.changes.iter())
            .into_iter()
            .flatten()
            .map(|change| {
                let (start, end) = changed_part(change);
                // What was cut off the end began where the video is over.
                let (start, end) = ((start as f32).min(last - 1.0), (end as f32).min(last));
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(start / last))
                    .w(relative((end - start) / last))
                    .min_w(px(CHANGED_PART_HEIGHT))
                    .rounded(px(2.0))
                    .bg(theme::agent())
            })
            .collect()
    }
}

impl Render for PlayControls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let playback = self.playback.read(cx);
        // Seen whatever the left panel shows, and ends the recording from here.
        let recording = playback.dubbing.as_ref().map(|dubbing| {
            let label = tr("Stop recording", "Остановить запись");
            let time = clock_text(dubbing.since.elapsed().as_secs() as i64);

            button("stop-dubbing", label)
                .ml(px(8.0))
                .h(px(28.0))
                .px(px(8.0))
                .gap(px(6.0))
                .bg(theme::track())
                .child(icon("mic", px(16.0), theme::accent()))
                .child(time)
                .child(div().size(px(10.0)).rounded(px(2.0)).bg(theme::accent()))
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(|controls, _, _, cx| {
                    controls.playback.update(cx, |playback, cx| {
                        if let Some(dubbing) = &mut playback.dubbing {
                            dubbing.is_stop_asked = true;
                            cx.notify();
                        }
                    });
                }))
        });
        let (icon_name, label) = if playback.is_playing() {
            ("pause", tr("Pause", "Остановить"))
        } else {
            ("play", tr("Play", "Воспроизвести"))
        };
        let now = clock_text(playback.micros() / 1_000_000);
        let total = clock_text(playback.duration_micros() / 1_000_000);
        let action = |id: &'static str,
                      name: &'static str,
                      label: &'static str,
                      action: Box<dyn gpui::Action>| {
            icon_button(id, name, label, theme::text())
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        };

        let has_timeline = is_timeline_shown(cx);
        let time = div()
            .absolute()
            .left(px(16.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(now)
            .child(div().text_color(theme::muted()).child(format!("/ {total}")))
            .children(recording);
        let controls = div()
            .flex_1()
            .relative()
            .flex()
            .justify_center()
            .items_center()
            .gap(px(8.0))
            .child(time)
            .child(action(
                "previous-cut",
                "previous-cut",
                tr("Previous cut", "К прошлому стыку"),
                Box::new(PreviousCut),
            ))
            .child(
                button("play", label)
                    .size(px(PLAY_BUTTON_EDGE))
                    .rounded_full()
                    .justify_center()
                    .bg(theme::track())
                    .child(icon(icon_name, px(18.0), theme::text()))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(TogglePlayback), cx)),
            )
            .child(action(
                "next-cut",
                "next-cut",
                tr("Next cut", "К следующему стыку"),
                Box::new(NextCut),
            ))
            .child(div().absolute().right(px(16.0)).child(action(
                "full-screen",
                "full-screen",
                tr("Full screen", "Во весь экран"),
                Box::new(ToggleFullScreen),
            )));

        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(11.0))
            .when(!has_timeline, |lines| {
                let changed = div()
                    .absolute()
                    .top(px(CHANGED_PART_TOP))
                    .left(px(16.0))
                    .right(px(16.0))
                    .h(px(CHANGED_PART_HEIGHT))
                    .children(self.changed_parts(cx));
                lines.child(
                    div()
                        .relative()
                        .flex_none()
                        .px(px(16.0))
                        .child(self.seek_line(cx))
                        .child(changed),
                )
            })
            .child(controls)
    }
}
