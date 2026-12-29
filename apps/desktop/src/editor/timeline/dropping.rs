use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use editor_core::{
    CaptionId, DEFAULT_MUSIC_VOLUME, Dropped, FrameRate, Landing, MediaId, Pointed, Refused,
    TrackKind, Video,
};
use gpui::{
    AnyElement, App, Bounds, Context, IntoElement, ParentElement, Pixels, Point, SharedString,
    Styled, Window, canvas, div, point, px, size,
};

use super::super::captions_panel::{import_subtitle_file, subtitle_file};
use super::super::dragged::TAG_HEIGHT;
use super::super::dragged::{
    DraggedCaptionStyle, DraggedFile, DraggedMedia, DraggedTitle, refusal_tag, show_refused, tag,
};
use super::rows::{Row, Rows};
use super::{BAR_STEP, GUTTER, HEADS_WIDTH, ROWS_TOP, START, Scale, TimelineView};
use crate::language::tr;
use crate::parts::clock_text;
use crate::session::{Session, TITLE_CENTER, loudest, source_frames};
use crate::theme;

/// How close to a side of the timeline something held makes it scroll.
const EDGE_ZONE: f32 = 40.0;
const EDGE_PIXELS_PER_SECOND: f32 = 600.0;
/// A slow frame does not make the scroll jump.
const EDGE_LONGEST_STEP: f32 = 0.05;
/// The label stays this far from the right side, so its words are not cut.
const LABEL_ROOM: f32 = 120.0;
const REASON_ROOM: f32 = 440.0;
const WAVE_INSET: f32 = 4.0;
const BLOCK_FILL: f32 = 0.18;
const HEAD_NAME_LEFT: f32 = 12.0;

/// What is held over the timeline.
#[derive(Clone)]
pub(super) enum Held {
    Source {
        dropped: Dropped,
        name: SharedString,
        media_id: Option<MediaId>,
    },
    /// Files from outside: their length is known once they are read.
    Files,
    Subtitles,
    CaptionStyle,
}

impl Held {
    pub(super) fn media(held: &DraggedMedia, rate: FrameRate) -> Self {
        let DraggedMedia(media, range) = held;
        let (_, dropped) = Session::dropped(media, rate, range.as_ref());

        Self::Source {
            dropped,
            name: media.name.clone().into(),
            media_id: Some(media.media_id),
        }
    }

    pub(super) fn title() -> Self {
        Self::Source {
            dropped: Dropped::Title,
            name: tr("Text", "Текст").into(),
            media_id: None,
        }
    }

    pub(super) fn file(file: &DraggedFile, rate: FrameRate) -> Self {
        let length = source_frames(file.kind, file.micros, rate);

        Self::Source {
            dropped: Dropped::file(file.kind, &file.path, length),
            name: file.name.clone().into(),
            media_id: None,
        }
    }
}

/// Where what is held would go if it were let go now.
pub(super) struct Dropping {
    held: Held,
    position: Point<Pixels>,
    pointed: Pointed,
    /// `None` for what is not known until it is read.
    landing: Option<Result<Landing, Refused>>,
    /// The one phrase a held caption style would change. `None` is all of them.
    phrase: Option<CaptionId>,
    /// The landing that needed a new track. Its row stays while the drag is over the timeline, so
    /// that the tracks do not move away from under the pointer.
    room: Option<Landing>,
}

impl Dropping {
    fn landed(&self) -> Option<Landing> {
        self.landing.and_then(Result::ok)
    }

    fn is_refused(&self) -> bool {
        matches!(self.landing, Some(Err(_)))
    }
}

impl TimelineView {
    /// Where what is held would go: over the timeline, or over the video.
    fn coming(&self, session: &Session) -> Option<Landing> {
        match &self.dropping {
            Some(dropping) => dropping.landed(),
            None => session.title_held_over_video,
        }
    }

    /// What the rows have to hold besides the tracks of the video.
    fn made_room_for(&self, session: &Session) -> Option<Landing> {
        let room = self.dropping.as_ref().and_then(|dropping| dropping.room);
        room.or_else(|| self.coming(session))
    }

    /// The rows of the video, with room for what is held.
    pub(super) fn rows_of(&self, session: &Session) -> Rows {
        Rows::with(session.video(), self.made_room_for(session).as_ref())
    }

    pub(super) fn point_drop(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        held: Held,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let mut pointed = Pointed {
            frame: scale.frame(x).clamp(0, video.duration()),
            track: row.map(|row| (row.kind, row.track)),
            is_over_the_video: self.content_y(y) < rows.main_top(),
        };
        let restyled = restyled_at(video, pointed, x < HEADS_WIDTH);
        let land = |pointed| match &held {
            Held::Source { dropped, .. } => {
                Some(session.project().landing(video, *dropped, pointed))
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
            Some(Ok(found)) if found.kind != TrackKind::Main && !found.is_cover => {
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
            let by = self.snapped(&edges, 0, &[], video, &scale, cx);
            if by != 0 {
                pointed.frame = (start + by).clamp(0, video.duration());
                landing = land(pointed);
            }
        }

        let room = landing
            .and_then(Result::ok)
            .filter(|landing| Rows::of(video).get(landing.kind, landing.track).is_none())
            .or_else(|| self.dropping.as_ref().and_then(|dropping| dropping.room));

        Dropping {
            held,
            position,
            pointed,
            landing,
            phrase: restyled.ok().flatten(),
            room,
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
        let Some(dropping) = self.dropping.as_ref().filter(|_| can_scroll) else {
            self.edge_scrolled_at = None;
            return;
        };

        let (position, held) = (dropping.position, dropping.held.clone());
        let now = Instant::now();
        let seconds = self
            .edge_scrolled_at
            .replace(now)
            .map_or(0.0, |at| (now - at).as_secs_f32().min(EDGE_LONGEST_STEP));
        let by = toward * EDGE_PIXELS_PER_SECOND * seconds;
        self.scroll = (self.scroll + by).clamp(0.0, max_scroll);
        self.dropping = Some(self.dropping_at(position, held, cx));
        window.request_animation_frame();
    }

    pub(super) fn drop_caption_style(
        &mut self,
        style: &DraggedCaptionStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let phrase = self.dropping.as_ref().and_then(|dropping| dropping.phrase);
        if self.take_drop().is_none() {
            return;
        }
        let style = style.0;
        self.session.update(cx, |session, cx| {
            session.set_caption_style(style, phrase, window, cx);
        });
    }

    /// What a drop takes: nothing where it is refused.
    fn take_drop(&mut self) -> Option<Pointed> {
        let dropping = self.dropping.take()?;
        (!dropping.is_refused()).then_some(dropping.pointed)
    }

    pub(super) fn drop_media(
        &mut self,
        media: &DraggedMedia,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.take_drop() else {
            return;
        };
        let DraggedMedia(media, moment) = media.clone();
        self.session.update(cx, |session, cx| {
            session.drop_media(media, moment, place, window, cx)
        });
    }

    pub(super) fn drop_title(
        &mut self,
        title: &DraggedTitle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.take_drop() else {
            return;
        };
        let style = title.0;
        self.session.update(cx, |session, cx| {
            session.add_title(style, place, TITLE_CENTER, window, cx);
        });
    }

    pub(super) fn drop_library_file(
        &mut self,
        file: &DraggedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files = vec![(
            file.path.clone(),
            Some((file.name.clone(), file.is_generated)),
        )];
        self.drop_paths(files, window, cx);
    }

    pub(super) fn drop_paths(
        &mut self,
        files: Vec<(PathBuf, Option<(String, bool)>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = self.take_drop() else {
            return;
        };
        let paths: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
        if let Some(path) = subtitle_file(&paths) {
            import_subtitle_file(self.session.clone(), path.clone(), window, cx);
            return;
        }
        self.session.update(cx, |session, cx| {
            session.drop_files(files, place, window, cx)
        });
    }

    /// The line where a clip would be put in, or where files from outside would start.
    pub(super) fn drop_line(&self, scale: &Scale) -> Option<f32> {
        let dropping = self.dropping.as_ref()?;
        match dropping.landing {
            Some(Ok(landing)) if landing.kind == TrackKind::Main => Some(scale.x(landing.start)),
            None if matches!(dropping.held, Held::Files) => Some(scale.x(dropping.pointed.frame)),
            _ => None,
        }
    }

    /// The row of a track that the drop would add.
    pub(super) fn coming_row(&self, rows: &Rows, session: &Session) -> Option<Row> {
        let landing = self.made_room_for(session)?;
        Rows::of(session.video())
            .get(landing.kind, landing.track)
            .is_none()
            .then(|| rows.get(landing.kind, landing.track))
            .flatten()
    }

    /// The block of what is held, at its real length, and the room of a new track.
    pub(super) fn drop_block(
        &self,
        session: &Session,
        scale: &Scale,
        rows: &Rows,
    ) -> Vec<AnyElement> {
        let scroll_y = self.rows_scroll.offset.get();
        let mut drawn = Vec::new();
        if let Some(row) = self.coming_row(rows, session) {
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

        if self.dropping.is_none() && session.phrase_held_over_video.is_some() {
            drawn.extend(self.restyled(session, scale, rows));
            return drawn;
        }

        let (name, media_id) = match self.dropping.as_ref().map(|dropping| &dropping.held) {
            Some(Held::Source { name, media_id, .. }) => (name.clone(), *media_id),
            Some(Held::CaptionStyle) => {
                drawn.extend(self.restyled(session, scale, rows));
                return drawn;
            }
            Some(Held::Files | Held::Subtitles) => return drawn,
            None => (tr("Text", "Текст").into(), None),
        };
        let Some(landing) = self
            .coming(session)
            .filter(|landing| landing.kind != TrackKind::Main)
        else {
            return drawn;
        };
        let Some(row) = rows.of_landing(&landing) else {
            return drawn;
        };

        let left = scale.x(landing.start) + 1.0;
        let right = scale.x(landing.start + landing.duration) - 1.0;
        let peaks = media_id
            .filter(|_| landing.kind == TrackKind::Music)
            .and_then(|media_id| session.peaks(media_id));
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
            .overflow_hidden();
        let block = match peaks {
            Some(peaks) => {
                let seen = (
                    (HEADS_WIDTH - left).max(0.0),
                    (self.width - left).min(right - left),
                );
                let micros_per_pixel = 1e6 / f64::from(scale.pixels_per_second);
                block.child(wave(peaks.clone(), seen, micros_per_pixel))
            }
            None => block.child(
                div()
                    .px(px(8.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(theme::text())
                    .child(div().min_w_0().truncate().child(name)),
            ),
        };
        drawn.push(block.into_any_element());

        drawn
    }

    /// A frame around each phrase that a held caption style would change.
    fn restyled(&self, session: &Session, scale: &Scale, rows: &Rows) -> Vec<AnyElement> {
        let phrase = match &self.dropping {
            Some(dropping) if dropping.is_refused() => return Vec::new(),
            Some(dropping) => dropping.phrase,
            None => session.phrase_held_over_video,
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

    /// The name of the row of a new track, where the heads of the others are.
    pub(super) fn drop_head(&self, rows: &Rows, session: &Session) -> Option<AnyElement> {
        let row = self.coming_row(rows, session)?;
        let top = row.top - self.rows_scroll.offset.get();

        Some(
            div()
                .absolute()
                .left(px(HEAD_NAME_LEFT))
                .top(px(top))
                .h(px(row.height))
                .flex()
                .items_center()
                .text_size(px(12.0))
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
            Some(Err(refused)) => refusal_tag(refused, session.refused_drop(refused))
                .left(px(x.min(self.width - REASON_ROOM).max(START)))
                .top(px(above(y))),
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
    pointed: Pointed,
    is_on_head: bool,
) -> Result<Option<CaptionId>, Refused> {
    if video.tracks.captions.is_locked {
        return Err(Refused::Locked(TrackKind::Captions, 0));
    }
    if pointed.track != Some((TrackKind::Captions, 0)) {
        return Err(Refused::NoPhrase);
    }
    if is_on_head {
        return Ok(None);
    }

    let phrase = video.caption_at(pointed.frame);
    phrase
        .map(|caption| Some(caption.caption_id))
        .ok_or(Refused::NoPhrase)
}

/// "0:09.5 · 6 s".
fn landing_text(start: i64, duration: i64) -> String {
    let point = tr(".", ",");
    let tenths = |micros: i64| (micros + 50_000) / 100_000;
    let (start, duration) = (tenths(start), tenths(duration));
    let fraction = match duration % 10 {
        0 => String::new(),
        tenth => format!("{point}{tenth}"),
    };

    format!(
        "{}{point}{} · {}{fraction} {}",
        clock_text(start / 10),
        start % 10,
        duration / 10,
        tr("s", "с")
    )
}

/// The sound of a block, drawn only where it is in sight.
fn wave(peaks: Arc<Vec<u8>>, (from, to): (f32, f32), micros_per_pixel: f64) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let room = f32::from(bounds.size.height) - 2.0 * WAVE_INSET;
            let mut x = (from / BAR_STEP).floor() * BAR_STEP + 2.0;
            while x < to {
                let micros = |x: f32| (f64::from(x) * micros_per_pixel) as i64;
                let level = loudest(&peaks, micros(x), micros(x + BAR_STEP))
                    * DEFAULT_MUSIC_VOLUME as f32
                    / 100.0;
                let height = (level.min(1.0) * room).max(2.0);
                let top = WAVE_INSET + (room - height) / 2.0;
                let bar = Bounds::new(
                    bounds.origin + point(px(x), px(top)),
                    size(px(2.0), px(height)),
                );
                window.paint_quad(gpui::fill(bar, theme::accent()));
                x += BAR_STEP;
            }
        },
    )
    .size_full()
}
