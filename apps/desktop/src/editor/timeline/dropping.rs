use std::path::PathBuf;
use std::time::Instant;

use editor_core::{
    CaptionId, Dropped, FrameRate, Landing, LandsOn, MediaId, Over, Pointed, Refused, TrackKind,
    Video, VideoId,
};
use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, ParentElement, Pixels, Point, SharedString,
    Styled, Window, div, prelude::FluentBuilder, px,
};

use super::super::captions_panel::{import_subtitle_file, subtitle_file};
use super::super::dragged::TAG_HEIGHT;
use super::super::dragged::{Dragged, REASON_ROOM, refusal_tag, show_refused, tag};
use super::super::effects_panel::effect_name;
use super::super::keep_opened_timeline;
use super::super::text_panel::sticker_name;
use super::rows::{FILM_HEIGHT, Row, Rows};
use super::{GUTTER, HEADS_WIDTH, MARK_SIZE, ROWS_TOP, START, Scale, TimelineView};
use crate::language::tr;
use crate::parts::{clock_text, icon};
use crate::session::{FileDropped, HeldOverVideo, Session};
use crate::theme;

/// Between the name of a clip and its "Muted" mark.
const CLIP_WORDS_TOP: f32 = 20.0;
const CLIP_WORDS_HEIGHT: f32 = 14.0;
/// How close to a side of the timeline something held makes it scroll.
const EDGE_ZONE: f32 = 40.0;
const EDGE_PIXELS_PER_SECOND: f32 = 600.0;
/// A slow frame does not make the scroll jump.
const EDGE_LONGEST_STEP: f32 = 0.05;
/// The label stays this far from the right side, so its words are not cut.
const LABEL_ROOM: f32 = 120.0;
const BLOCK_FILL: f32 = 0.18;
const HEAD_NAME_LEFT: f32 = 12.0;
const LIT_CUT_WIDTH: f32 = 4.0;

#[derive(Clone)]
pub(super) enum Held {
    Source {
        dropped: Dropped,
        name: SharedString,
        media_id: Option<MediaId>,
        /// Where in the source it starts, in its own ticks.
        source_start: i64,
        /// A source of the project or a file of the library. `None` for what is not a file.
        file: Option<PathBuf>,
    },
    /// Files from outside: their length is known once they are read.
    Files,
    Subtitles,
    CaptionStyle,
}

impl Held {
    pub(super) fn of(dragged: &Dragged, rate: FrameRate) -> Self {
        if let Some(tile) = dragged.tile(rate) {
            let media_id = if let Dragged::Media { media, .. } = dragged {
                Some(media.media_id)
            } else {
                None
            };

            return Self::Source {
                dropped: tile.dropped,
                name: tile.name.to_owned().into(),
                media_id,
                source_start: tile.source_start,
                file: Some(tile.file.to_owned()),
            };
        }
        let (dropped, name) = match dragged {
            Dragged::CaptionStyle(_) => return Self::CaptionStyle,
            Dragged::Sticker(kind) => (Dropped::Sticker, sticker_name(*kind).into()),
            Dragged::Effect(kind) => (Dropped::Effect, effect_name(*kind).into()),
            Dragged::Transition(_) => (Dropped::Transition, tr("Transition", "Переход").into()),
            // A picture or a sound has a tile and is answered above.
            Dragged::Title(_) | Dragged::Media { .. } | Dragged::File(_) => {
                (Dropped::Title, tr("Text", "Текст").into())
            }
        };

        Self::Source {
            dropped,
            name,
            media_id: None,
            source_start: 0,
            file: None,
        }
    }

    /// The kind of track that what is held may add. A found moment only joins the video.
    fn room(&self) -> Option<TrackKind> {
        match self {
            Self::Source { dropped, .. } => match dropped {
                Dropped::Picture { .. } => Some(TrackKind::Overlays),
                Dropped::Sound { .. } => Some(TrackKind::Music),
                Dropped::Title => Some(TrackKind::Text),
                Dropped::Sticker => Some(TrackKind::Overlays),
                Dropped::Effect => Some(TrackKind::Effects),
                Dropped::Moment { .. } | Dropped::Transition => None,
            },
            Self::Files | Self::Subtitles | Self::CaptionStyle => None,
        }
    }
}

/// Where what is held would go if it were let go now.
pub(super) struct Dropping {
    held: Held,
    position: Point<Pixels>,
    video_id: VideoId,
    pointed: Pointed,
    /// `None` for what is not known until it is read.
    landing: Option<Result<Landing, Refused>>,
    /// The one phrase a held caption style would change. `None` is all of them.
    phrase: Option<CaptionId>,
}

impl Dropping {
    pub(super) fn landed(&self) -> Option<Landing> {
        self.landing.and_then(Result::ok)
    }

    fn is_refused(&self) -> bool {
        matches!(self.landing, Some(Err(_)))
    }

    /// Whether it shows what `other` showed, for the same video.
    fn is_same(&self, other: &Self) -> bool {
        (self.video_id, self.pointed, self.landing, self.phrase)
            == (other.video_id, other.pointed, other.landing, other.phrase)
    }
}

impl TimelineView {
    /// Where what is held would go: over the timeline, or over the video.
    pub(super) fn coming(&self, session: &Session) -> Option<Landing> {
        match (&self.dropping, &session.held_over_video) {
            (Some(dropping), _) => dropping.landed(),
            (None, Some(HeldOverVideo::Block(landing, _))) => Some(*landing),
            (None, _) => None,
        }
    }

    pub(super) fn rows_of(&self, session: &Session) -> Rows {
        Rows::with(session.video(), self.room, self.coming(session).as_ref())
    }

    pub(super) fn point_drop(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        held: Held,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only footage can cover a jump, so only for it does a green screen matter.
        if let Held::Source {
            dropped: Dropped::Picture {
                is_footage: true, ..
            },
            file: Some(file),
            ..
        } = &held
        {
            self.session
                .update(cx, |session, cx| session.read_green_screen(file, cx));
        }
        let layer = self.session.read(cx).agent_layer.clone();
        layer.update(cx, |layer, cx| layer.hide(cx));
        if self.scroll_after_drag.is_none() {
            self.scroll_after_drag = Some(self.scroll_below_main(cx));
        }
        // A drag from a panel reports here while still over the panel, so the room is made then.
        let has_video = self.session.read(cx).video().duration() > 0;
        let room = held.room().filter(|_| has_video);
        self.is_room_new |= room.is_some() && room != self.room;
        self.room = room;

        let was_refused = self.dropping.as_ref().is_some_and(Dropping::is_refused);
        self.dropping = bounds
            .contains(&position)
            .then(|| self.dropping_at(position, held, cx));
        let is_refused = self.dropping.as_ref().is_some_and(Dropping::is_refused);
        show_refused(is_refused, was_refused, window, cx);
        cx.notify();
    }

    fn dropping_at(&self, position: Point<Pixels>, held: Held, cx: &App) -> Dropping {
        let (x, y) = self.place(position);
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        let rows = self.rows_of(session);
        let row = (y >= ROWS_TOP)
            .then(|| rows.at(self.content_y(y)))
            .flatten();
        let track = row.map(|row| (row.kind, row.track));
        // An effect and a transition take what is under the pointer, so the head of a track is no
        // frame of them. The others go to the nearest one.
        let takes_what_is_there = matches!(
            held,
            Held::Source {
                dropped: Dropped::Effect | Dropped::Transition,
                ..
            }
        );
        let frame = if !takes_what_is_there {
            scale.frame(x).clamp(0, video.duration())
        } else if x < HEADS_WIDTH {
            -1
        } else {
            scale.frame(x).max(0)
        };
        let mut pointed = Pointed {
            frame,
            over: Over::Timeline {
                track,
                is_above_main: self.content_y(y) < rows.main_top(),
            },
            is_following: false,
        };
        let restyled = restyled_at(video, (track, pointed.frame), x < HEADS_WIDTH);
        let land = |pointed| match &held {
            Held::Source { dropped, file, .. } => {
                let has_screen = file.as_ref().and_then(|file| session.green_screen(file));
                let dropped = dropped.with_green_screen(has_screen);
                Some(session.project().landing(video, dropped, pointed))
            }
            Held::Files => None,
            Held::Subtitles if video.duration() == 0 => Some(Err(Refused::NoVideo)),
            Held::Subtitles => video
                .tracks
                .captions
                .is_locked
                .then_some(Err(Refused::Locked(TrackKind::Captions, 0))),
            Held::CaptionStyle => restyled.err().map(Err),
        };

        let mut landing = land(pointed);
        let edges = match landing {
            Some(Ok(found))
                if matches!(found.on, LandsOn::Track(kind, _) if kind != TrackKind::Main)
                    && !found.is_cover =>
            {
                let end = found.start + found.duration;
                // An end cut to the video would stick to it and hold the start where it is.
                if end < video.duration() {
                    vec![found.start, end]
                } else {
                    vec![found.start]
                }
            }
            None if matches!(held, Held::Files) => vec![pointed.frame],
            _ => Vec::new(),
        };
        if let Some(&start) = edges.first() {
            let by = self.snapped(&edges, 0, &[], video, &scale, true, cx);
            if by != 0 {
                pointed.frame = (start + by).clamp(0, video.duration());
                landing = land(pointed);
            }
        }

        Dropping {
            held,
            position,
            video_id: video.video_id,
            pointed,
            landing,
            phrase: restyled.ok().flatten(),
        }
    }

    /// Works out again what is held over the timeline: the video may have changed under it.
    pub(super) fn point_again(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(dropping) = &self.dropping {
            let was_refused = dropping.is_refused();
            let now = self.dropping_at(dropping.position, dropping.held.clone(), cx);
            show_refused(now.is_refused(), was_refused, window, cx);
            self.dropping = Some(now);
        }
    }

    /// Scrolls while something is held near a side, also when the pointer rests.
    pub(super) fn scroll_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let toward = self.dropping.as_ref().map_or(0.0, |dropping| {
            let (x, _) = self.place(dropping.position);
            if x < START + EDGE_ZONE {
                -1.0
            } else if x > self.width - EDGE_ZONE {
                1.0
            } else {
                0.0
            }
        });
        let max_scroll = self.max_scroll(self.session.read(cx).video());
        let can_scroll =
            (toward < 0.0 && self.scroll > 0.0) || (toward > 0.0 && self.scroll < max_scroll);
        if !can_scroll {
            self.edge_scrolled_at = None;
            return;
        }

        let now = Instant::now();
        let seconds = self
            .edge_scrolled_at
            .replace(now)
            .map_or(0.0, |at| (now - at).as_secs_f32().min(EDGE_LONGEST_STEP));
        let by = toward * EDGE_PIXELS_PER_SECOND * seconds;
        self.scroll = (self.scroll + by).clamp(0.0, max_scroll);
        window.request_animation_frame();
    }

    pub(super) fn drop_dragged(
        &mut self,
        dragged: &Dragged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dropping) = self.take_drop(cx) else {
            return;
        };
        keep_opened_timeline(cx);
        let (pointed, phrase) = (dropping.pointed, dropping.phrase);
        let landing = dropping.landed();
        match (dragged, dropping.held, landing) {
            (Dragged::Media { media, range, .. }, _, Some(landing)) => {
                let (media, range) = (media.clone(), range.clone());
                self.session.update(cx, |session, cx| {
                    session.drop_media(media, range, landing, pointed, window, cx)
                });
            }
            (Dragged::File(file), Held::Source { dropped, .. }, Some(landing)) => {
                let session = self.session.read(cx);
                let dropped = dropped.with_green_screen(session.green_screen(&file.path));
                let shown = session.shown(dropped, landing, pointed);
                let files = vec![FileDropped::from_library(file, shown)];
                self.session.update(cx, |session, cx| {
                    session.drop_files(files, pointed, window, cx)
                });
            }
            (Dragged::Title(style), _, Some(landing)) => {
                let style = *style;
                self.session.update(cx, |session, cx| {
                    session.add_title(style, landing, window, cx);
                });
            }
            (Dragged::CaptionStyle(style), ..) => {
                let style = *style;
                self.session.update(cx, |session, cx| {
                    session.set_caption_style(style, phrase, window, cx);
                });
            }
            (Dragged::Sticker(kind), _, Some(landing)) => {
                let kind = *kind;
                self.session.update(cx, |session, cx| {
                    session.drop_sticker(kind, landing, pointed, window, cx);
                });
            }
            (Dragged::Effect(kind), _, Some(landing)) => {
                let kind = *kind;
                self.session.update(cx, |session, cx| {
                    session.drop_effect(kind, landing, window, cx);
                });
            }
            (
                Dragged::Transition(kind),
                _,
                Some(Landing {
                    on: LandsOn::CutAfter(clip_id),
                    ..
                }),
            ) => {
                let kind = *kind;
                self.session.update(cx, |session, cx| {
                    let placed = session.video().placed_clip(clip_id);
                    let there = placed.and_then(|placed| placed.clip.transition);
                    // Set again, it would count as chosen by hand and make a step.
                    if there.is_none_or(|there| there.kind != kind) {
                        session.set_transition(clip_id, kind, window, cx);
                    }
                });
            }
            (
                Dragged::Media { .. }
                | Dragged::File(_)
                | Dragged::Title(_)
                | Dragged::Sticker(_)
                | Dragged::Effect(_)
                | Dragged::Transition(_),
                ..,
            ) => {}
        }
    }

    /// Once no drag is left. The rows are back to the real ones, so the scroll is too.
    pub(in crate::editor) fn let_go(&mut self, window: &mut Window, cx: &mut App) {
        self.forget_drop(window, cx);
        if let Some(below_main) = self.scroll_after_drag.take() {
            // The preview takes its held title away one frame later, so only the real rows count.
            let rows = Rows::of(self.session.read(cx).video());
            self.rows_scroll
                .offset
                .set((rows.main_top() + below_main).max(0.0));
            self.rows_shown = rows.list.len();
        }
    }

    /// Lets go of where the held thing would be dropped, and of the cursor that refused it.
    pub(in crate::editor) fn forget_drop(&mut self, window: &mut Window, cx: &mut App) {
        let was_refused = self
            .dropping
            .take()
            .is_some_and(|dropping| dropping.is_refused());
        self.room = None;
        show_refused(false, was_refused, window, cx);
    }

    /// What a release does now: nothing where it is refused, or where it is not what was shown.
    fn take_drop(&mut self, cx: &App) -> Option<Dropping> {
        let below_main = self.scroll_below_main(cx);
        let shown = self.dropping.as_ref()?;
        // Asked while the rows are still as drawn.
        let now = self.dropping_at(shown.position, shown.held.clone(), cx);
        let is_as_shown = !now.is_refused() && now.is_same(shown);
        self.dropping = None;
        if !is_as_shown {
            return None;
        }
        self.scroll_after_drag = Some(below_main);
        Some(now)
    }

    fn scroll_below_main(&self, cx: &App) -> f32 {
        self.rows_scroll.offset.get() - self.rows_of(self.session.read(cx)).main_top()
    }

    pub(super) fn drop_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dropping) = self.take_drop(cx) else {
            return;
        };
        keep_opened_timeline(cx);
        if let Some(path) = subtitle_file(&paths) {
            import_subtitle_file(self.session.clone(), path.clone(), window, cx);
            return;
        }
        let files = paths.into_iter().map(FileDropped::outside).collect();
        self.session.update(cx, |session, cx| {
            session.drop_files(files, dropping.pointed, window, cx)
        });
    }

    /// The line where a clip would be put in, or where files from outside would start.
    pub(super) fn drop_line(&self, scale: &Scale) -> Option<f32> {
        let dropping = self.dropping.as_ref()?;
        match dropping.landing {
            Some(Ok(landing)) if matches!(landing.on, LandsOn::Track(TrackKind::Main, _)) => {
                Some(scale.x(landing.start))
            }
            None if matches!(dropping.held, Held::Files) => Some(scale.x(dropping.pointed.frame)),
            _ => None,
        }
    }

    /// The sound held over a music row: where it would be, its source and where it starts in it.
    pub(super) fn held_sound(&self) -> Option<(Landing, MediaId, i64)> {
        let dropping = self.dropping.as_ref()?;
        let Held::Source {
            media_id: Some(media_id),
            source_start,
            ..
        } = dropping.held
        else {
            return None;
        };
        let landing = dropping.landed()?;

        matches!(landing.on, LandsOn::Track(TrackKind::Music, _)).then_some((
            landing,
            media_id,
            source_start,
        ))
    }

    pub(super) fn drop_block(
        &self,
        session: &Session,
        scale: &Scale,
        rows: &Rows,
        new_row: Option<Row>,
    ) -> Vec<AnyElement> {
        let scroll_y = self.rows_scroll.offset.get();
        let mut drawn = Vec::new();
        if let Some(row) = new_row {
            let new_track = div()
                .absolute()
                .left(px(HEADS_WIDTH))
                .right(px(GUTTER))
                .top(px(row.top - scroll_y))
                .h(px(row.height))
                .rounded(px(6.0))
                .border_1()
                .border_dashed()
                .border_color(theme::track());
            drawn.push(new_track.into_any_element());
        }

        let name = match (&self.dropping, &session.held_over_video) {
            (Some(dropping), _) => match &dropping.held {
                Held::Source { name, .. } => Some(name.clone()),
                Held::CaptionStyle => {
                    drawn.extend(self.restyled(session, scale, rows));
                    None
                }
                Held::Files | Held::Subtitles => None,
            },
            (None, Some(HeldOverVideo::Phrase(..))) => {
                drawn.extend(self.restyled(session, scale, rows));
                None
            }
            (None, Some(HeldOverVideo::Block(_, name))) => Some(name.clone()),
            (None, None) => None,
        };
        let Some((name, landing)) = name.zip(self.coming(session)) else {
            return drawn;
        };
        // A cut has no length: it is lit instead.
        if matches!(landing.on, LandsOn::CutAfter(_)) {
            return drawn;
        }
        let Some(row) = rows.of_landing(&landing) else {
            return drawn;
        };

        let left = scale.x(landing.start) + 1.0;
        let right = scale.x(landing.start + landing.duration) - 1.0;
        // A sound that is already measured shows its wave instead of its name.
        let has_wave = self
            .held_sound()
            .is_some_and(|(_, media_id, _)| session.peaks(media_id).is_some());
        // The clip under it has its name at the top and "Muted" at the bottom.
        let is_on_clip = matches!(landing.on, LandsOn::Clip(_));
        let block = div()
            .absolute()
            .left(px(left))
            .top(px(row.top - scroll_y))
            .w(px((right - left).max(2.0)))
            .h(px(row.height))
            .rounded(px(6.0))
            .border_1()
            .border_color(theme::accent())
            .bg(theme::accent().opacity(BLOCK_FILL))
            .overflow_hidden()
            .when(!has_wave, |block| {
                block.child(
                    div()
                        // A scrolled block starts behind the heads: its words stay in view.
                        .pl(px((HEADS_WIDTH - left).max(0.0) + 8.0))
                        .pr(px(8.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .when(is_on_clip, |words| words.items_start())
                        .text_size(px(11.0))
                        .text_color(theme::text())
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(is_on_clip, |words| {
                                    words
                                        .mt(px(CLIP_WORDS_TOP))
                                        .h(px(CLIP_WORDS_HEIGHT))
                                        .line_height(px(CLIP_WORDS_HEIGHT))
                                        .px(px(4.0))
                                        .rounded(px(4.0))
                                        .bg(theme::accent())
                                        .text_color(theme::white())
                                })
                                .child(name),
                        ),
                )
            });
        drawn.push(block.into_any_element());

        drawn
    }

    /// Every cut in view while a transition is held, and the one it would take standing out.
    pub(super) fn lit_cuts(&self, video: &Video, scale: &Scale, rows: &Rows) -> Vec<AnyElement> {
        let Some(dropping) = self.dropping.as_ref().filter(|dropping| {
            matches!(
                dropping.held,
                Held::Source {
                    dropped: Dropped::Transition,
                    ..
                }
            )
        }) else {
            return Vec::new();
        };
        let nearest = dropping.landed().map(|landing| landing.start);
        let top = rows.main_top() - self.rows_scroll.offset.get();

        let mut cuts: Vec<_> = video
            .placed_clips()
            .skip(1)
            .map(|placed| (placed.start, scale.x(placed.start)))
            .filter(|(_, x)| (HEADS_WIDTH..self.width).contains(x))
            .collect();
        // The nearest is drawn last, over its neighbors.
        cuts.sort_by_key(|(cut, _)| nearest == Some(*cut));

        cuts.into_iter()
            .map(|(cut, x)| {
                if nearest == Some(cut) {
                    div()
                        .absolute()
                        .left(px(x - MARK_SIZE / 2.0))
                        .top(px(top + (FILM_HEIGHT - MARK_SIZE) / 2.0))
                        .size(px(MARK_SIZE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(theme::accent())
                        .child(icon("transition", px(12.0), theme::white()))
                } else {
                    div()
                        .absolute()
                        .left(px(x - LIT_CUT_WIDTH / 2.0))
                        .top(px(top))
                        .w(px(LIT_CUT_WIDTH))
                        .h(px(FILM_HEIGHT))
                        .rounded(px(2.0))
                        .bg(theme::white())
                }
                .into_any_element()
            })
            .collect()
    }

    /// A frame around each phrase that a held caption style would change.
    fn restyled(&self, session: &Session, scale: &Scale, rows: &Rows) -> Vec<AnyElement> {
        let phrase = match (&self.dropping, &session.held_over_video) {
            (Some(dropping), _) if dropping.is_refused() => return Vec::new(),
            (Some(dropping), _) => dropping.phrase,
            (None, Some(HeldOverVideo::Phrase(_, phrase))) => Some(*phrase),
            (None, _) => None,
        };
        let Some(row) = rows.get(TrackKind::Captions, 0) else {
            return Vec::new();
        };
        let top = row.top - self.rows_scroll.offset.get();

        session
            .video()
            .captions
            .iter()
            // All of them leaves a phrase with its own style as it is.
            .filter(|caption| match phrase {
                Some(phrase) => caption.caption_id == phrase,
                None => caption.style.is_none(),
            })
            .filter_map(|caption| {
                let left = scale.x(caption.start) + 1.0;
                let right = scale.x(caption.start + caption.duration) - 1.0;
                (right > HEADS_WIDTH && left < self.width).then(|| {
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px((right - left).max(2.0)))
                        .h(px(row.height))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(theme::accent())
                        .bg(theme::accent().opacity(BLOCK_FILL))
                        .into_any_element()
                })
            })
            .collect()
    }

    pub(super) fn drop_head(&self, new_row: Option<Row>) -> Option<AnyElement> {
        let row = new_row?;
        let top = row.top - self.rows_scroll.offset.get();

        Some(
            div()
                .absolute()
                .left(px(HEAD_NAME_LEFT))
                .top(px(top))
                .h(px(row.height))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(theme::muted())
                .child(tr("New track", "Новая дорожка"))
                .into_any_element(),
        )
    }

    /// When the held thing would start and how long it is, or why it cannot be let go here.
    pub(super) fn drop_label(
        &self,
        session: &Session,
        scale: &Scale,
        rows: &Rows,
    ) -> Option<AnyElement> {
        let dropping = self.dropping.as_ref()?;
        let video = session.video();
        let (x, y) = self.place(dropping.position);
        let above = |row_top: f32| (row_top - TAG_HEIGHT - 2.0).max(ROWS_TOP - TAG_HEIGHT);

        let label = match dropping.landing {
            Some(Ok(landing)) if matches!(landing.on, LandsOn::CutAfter(_)) => {
                let row = rows.of_landing(&landing)?;
                let left = scale.x(landing.start).min(self.width - LABEL_ROOM);
                // The cut can lie beyond an edge and its row below: the tag stays in view.
                let top = above(self.screen_y(row)).min(self.height - TAG_HEIGHT);
                tag()
                    .left(px(left.max(START)))
                    .top(px(top))
                    .bg(theme::accent())
                    .text_color(theme::white())
                    .child(moment_text(
                        video.frame_rate.frames_to_micros(landing.start),
                    ))
            }
            Some(Ok(landing)) => {
                let row = rows.of_landing(&landing)?;
                let rate = video.frame_rate;
                let text = landing_text(
                    rate.frames_to_micros(landing.start),
                    rate.frames_to_micros(landing.duration),
                );
                let left = scale.x(landing.start).min(self.width - LABEL_ROOM);
                tag()
                    .left(px(left.max(START)))
                    .top(px(above(self.screen_y(row))))
                    .bg(theme::accent())
                    .text_color(theme::white())
                    .child(text)
            }
            // By the pointer, not the rows: the name of what is held starts under it.
            Some(Err(refused)) => refusal_tag(refused, session.refused_drop(refused))
                .left(px(x.min(self.width - REASON_ROOM).max(START)))
                .top(px((y - TAG_HEIGHT - 2.0).max(0.0))),
            None => {
                let text = match dropping.held {
                    Held::CaptionStyle if dropping.phrase.is_some() => {
                        tr("This phrase", "Эта фраза")
                    }
                    Held::CaptionStyle => tr("All captions", "Все субтитры"),
                    Held::Subtitles => tr("Captions from the file", "Субтитры из файла"),
                    Held::Source { .. } | Held::Files => return None,
                };
                tag()
                    .left(px(x.min(self.width - LABEL_ROOM).max(START)))
                    .top(px(above(y)))
                    .bg(theme::accent())
                    .text_color(theme::white())
                    .child(text)
            }
        };

        Some(label.into_any_element())
    }
}

/// What a caption style held here changes: one phrase, or all of them (`None`).
fn restyled_at(
    video: &Video,
    (track, frame): (Option<(TrackKind, u32)>, i64),
    is_on_head: bool,
) -> Result<Option<CaptionId>, Refused> {
    if video.tracks.captions.is_locked {
        return Err(Refused::Locked(TrackKind::Captions, 0));
    }
    if track != Some((TrackKind::Captions, 0)) {
        return Err(Refused::NoPhrase);
    }
    if is_on_head {
        return Ok(None);
    }

    let phrase = video.caption_at(frame);
    phrase
        .map(|caption| Some(caption.caption_id))
        .ok_or(Refused::NoPhrase)
}

fn tenths(micros: i64) -> i64 {
    (micros + 50_000) / 100_000
}

/// "0:09.5".
fn moment_text(micros: i64) -> String {
    let tenths = tenths(micros);

    format!("{}{}{}", clock_text(tenths / 10), tr(".", ","), tenths % 10)
}

/// "0:09.5 · 6 s".
fn landing_text(start: i64, duration: i64) -> String {
    let point = tr(".", ",");
    let duration = tenths(duration);
    let fraction = match duration % 10 {
        0 => String::new(),
        tenth => format!("{point}{tenth}"),
    };

    format!(
        "{} · {}{fraction} {}",
        moment_text(start),
        duration / 10,
        tr("s", "с")
    )
}
