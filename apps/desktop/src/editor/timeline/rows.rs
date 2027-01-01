use std::cell::Cell;
use std::rc::Rc;

use editor_core::{Item, Landing, MAX_TRACKS, Overlay, Track, TrackKind, Video};
use gpui::{Bounds, Pixels, Point, Size, point, px, size};
use gpui_component::scroll::ScrollbarHandle;

const TEXT_HEIGHT: f32 = 24.0;
const OVERLAY_HEIGHT: f32 = 32.0;
/// Between overlays of the same moment.
const LANE_GAP: f32 = 2.0;
pub const FILM_HEIGHT: f32 = 54.0;
const SOUND_HEIGHT: f32 = 30.0;
pub const ROW_GAP: f32 = 4.0;

#[derive(Clone, Copy, PartialEq)]
pub struct Row {
    pub kind: TrackKind,
    pub track: u32,
    /// From the top of the first row.
    pub top: f32,
    pub height: f32,
}

impl Row {
    pub fn contains(&self, y: f32) -> bool {
        (self.top..self.top + self.height).contains(&y)
    }
}

/// How far the rows are scrolled, shared with the scrollbar.
#[derive(Clone, Default)]
pub struct RowsScroll {
    pub offset: Rc<Cell<f32>>,
    pub content: Rc<Cell<f32>>,
    pub view: Rc<Cell<Bounds<Pixels>>>,
}

impl ScrollbarHandle for RowsScroll {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.view.get()
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(0.0), px(-self.offset.get()))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let most = (self.content.get() - f32::from(self.view.get().size.height)).max(0.0);
        self.offset.set((-f32::from(offset.y)).clamp(0.0, most));
    }

    fn content_size(&self) -> Size<Pixels> {
        size(self.view.get().size.width, px(self.content.get()))
    }
}

/// Where the keyboard takes the selection.
#[derive(Clone, Copy)]
pub enum Toward {
    Previous,
    Next,
    Above,
    Below,
}

/// The rows of the tracks, from the top one down. The one place that knows where a track is.
#[derive(Clone, Default)]
pub struct Rows {
    pub list: Vec<Row>,
    pub height: f32,
    /// A track that is not there yet, which only a drag adds.
    pub new_row: Option<Row>,
    /// The lane of each overlay, counted from the bottom of their row.
    lanes: Vec<u32>,
    /// The lane of an overlay that is being dragged in.
    coming_lane: u32,
}

impl Rows {
    pub fn of(video: &Video) -> Self {
        Self::with(video, None, None)
    }

    /// The rows with room for what is being dragged in, also on a track that is not there yet.
    /// `room` is the kind of what is held: its room is there wherever the pointer is, so that no
    /// row moves under it. `coming` is where it would land now.
    pub fn with(video: &Video, room: Option<TrackKind>, coming: Option<&Landing>) -> Self {
        let tracks = &video.tracks;
        let coming_on = |kind| coming.filter(|landing| landing.row().0 == kind);
        let is_held = |kind| room == Some(kind) || coming_on(kind).is_some();
        let has_text_row = !video.titles.is_empty() || !tracks.text.is_empty();
        let has_music_row = !video.music.is_empty() || !tracks.music.is_empty();
        let count = |kind, has_row: bool| {
            let count = video.track_count(kind);
            // One more, unless an empty track that is already there takes any landing.
            let is_full = room == Some(kind)
                && has_row
                && !(0..count).any(|track| video.is_free_track(kind, track, (0, i64::MAX), &[]));
            let more = u32::from(is_full);
            let coming = coming_on(kind).map_or(0, |landing| landing.row().1 + 1);
            (count + more).min(MAX_TRACKS).max(coming)
        };
        let has_text = has_text_row || is_held(TrackKind::Text);
        let has_captions = !video.captions.is_empty() || tracks.captions != Track::default();
        let has_overlay_row = !video.overlays.is_empty() || tracks.overlays != Track::default();
        let has_overlays = has_overlay_row || is_held(TrackKind::Overlays);
        let has_music = has_music_row || is_held(TrackKind::Music);
        let has_effect_row = !video.effects.is_empty() || tracks.effects != Track::default();
        let lanes = lanes(&video.overlays);
        let coming_lane = coming_on(TrackKind::Overlays).map_or(0, |landing| {
            let end = landing.start + landing.duration;
            lane_over(&video.overlays, &lanes, (landing.start, end))
        });
        let mut rows = Self {
            lanes,
            coming_lane,
            ..Self::default()
        };

        if has_text {
            for track in (0..count(TrackKind::Text, has_text_row)).rev() {
                rows.push(TrackKind::Text, track, TEXT_HEIGHT);
            }
        }
        if has_captions {
            rows.push(TrackKind::Captions, 0, TEXT_HEIGHT);
        }
        if has_effect_row || is_held(TrackKind::Effects) {
            rows.push(TrackKind::Effects, 0, TEXT_HEIGHT);
        }
        if has_overlays {
            let held_lane = u32::from(room == Some(TrackKind::Overlays));
            let above = rows.lanes.iter().map(|lane| lane + held_lane).max();
            let above = above.unwrap_or(0).max(rows.coming_lane);
            let height = OVERLAY_HEIGHT + above as f32 * (OVERLAY_HEIGHT + LANE_GAP);
            rows.push(TrackKind::Overlays, 0, height);
        }
        rows.push(TrackKind::Main, 0, FILM_HEIGHT);
        if has_music {
            for track in 0..count(TrackKind::Music, has_music_row) {
                rows.push(TrackKind::Music, track, SOUND_HEIGHT);
            }
        }

        rows.new_row = rows.list.iter().copied().find(|row| {
            let is_past = |has_row: bool| !has_row || row.track >= video.track_count(row.kind);
            match row.kind {
                TrackKind::Text => is_past(has_text_row),
                TrackKind::Music => is_past(has_music_row),
                TrackKind::Overlays => !has_overlay_row,
                TrackKind::Effects => !has_effect_row,
                _ => false,
            }
        });

        rows
    }

    fn push(&mut self, kind: TrackKind, track: u32, height: f32) {
        self.list.push(Row {
            kind,
            track,
            top: self.height,
            height,
        });
        self.height += height + ROW_GAP;
    }

    pub fn at(&self, y: f32) -> Option<Row> {
        self.list.iter().find(|row| row.contains(y)).copied()
    }

    pub fn get(&self, kind: TrackKind, track: u32) -> Option<Row> {
        self.list
            .iter()
            .find(|row| row.kind == kind && row.track == track)
            .copied()
    }

    /// The top of the video's own row: what is dropped above it goes over the video.
    pub fn main_top(&self) -> f32 {
        self.get(TrackKind::Main, 0).map_or(0.0, |row| row.top)
    }

    /// The item next to `from` in its track, or the one nearest to it in the next track that has
    /// any.
    pub fn neighbor(&self, video: &Video, from: Item, toward: Toward) -> Option<Item> {
        let mut placed: Vec<(f32, i64, i64, Item)> = video
            .items()
            .into_iter()
            .filter_map(|item| {
                let (start, end) = video.span(item)?;
                Some((self.of_item(video, item)?.top, start, end, item))
            })
            .collect();
        placed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

        let at = placed.iter().position(|(.., item)| *item == from)?;
        let (top, frame, ..) = placed[at];
        let next_top = match toward {
            Toward::Previous => {
                let previous = placed.get(at.checked_sub(1)?)?;
                return (previous.0 == top).then_some(previous.3);
            }
            Toward::Next => {
                let next = placed.get(at + 1)?;
                return (next.0 == top).then_some(next.3);
            }
            Toward::Above => placed[..at].iter().rev().find(|other| other.0 < top)?.0,
            Toward::Below => placed[at..].iter().find(|other| other.0 > top)?.0,
        };

        placed
            .iter()
            .filter(|other| other.0 == next_top)
            .min_by_key(|(_, start, end, _)| (start - frame).max(frame - (end - 1)).max(0))
            .map(|(.., item)| *item)
    }

    /// Where what is being dragged in is drawn.
    pub fn of_landing(&self, landing: &Landing) -> Option<Row> {
        match landing.row() {
            (TrackKind::Overlays, _) => self.lane(self.coming_lane),
            (kind, track) => self.get(kind, track),
        }
    }

    fn lane(&self, from_bottom: u32) -> Option<Row> {
        let row = self.get(TrackKind::Overlays, 0)?;
        let from_bottom = from_bottom as f32 * (OVERLAY_HEIGHT + LANE_GAP);

        Some(Row {
            top: row.top + row.height - OVERLAY_HEIGHT - from_bottom,
            height: OVERLAY_HEIGHT,
            ..row
        })
    }

    /// Where an item was that is not there any more. With its whole row gone, that is over the top of
    /// the clips, and for a sound under them.
    pub fn of_gone(&self, kind: TrackKind, track: u32) -> Row {
        let kept = self.get(kind, track).or_else(|| self.get(kind, 0));
        kept.unwrap_or_else(|| {
            let is_sound = kind == TrackKind::Music;
            Row {
                kind,
                track,
                top: if is_sound {
                    self.height
                } else {
                    self.main_top()
                },
                height: if is_sound { SOUND_HEIGHT } else { TEXT_HEIGHT },
            }
        })
    }

    /// Where the item is: its track's row, and for an overlay its own lane of that row.
    pub fn of_item(&self, video: &Video, item: Item) -> Option<Row> {
        match item {
            Item::Clip(_) => self.get(TrackKind::Main, 0),
            Item::Overlay(overlay_id) => {
                let at = video
                    .overlays
                    .iter()
                    .position(|overlay| overlay.overlay_id == overlay_id)?;
                self.lane(*self.lanes.get(at)?)
            }
            Item::Caption(_) => self.get(TrackKind::Captions, 0),
            Item::Effect(_) => self.get(TrackKind::Effects, 0),
            Item::Title(title_id) => {
                let title = video
                    .titles
                    .iter()
                    .find(|title| title.title_id == title_id)?;
                self.get(TrackKind::Text, title.track)
            }
            Item::Music(music_id) => {
                let music = video
                    .music
                    .iter()
                    .find(|music| music.music_id == music_id)?;
                self.get(TrackKind::Music, music.track)
            }
        }
    }
}

/// The lane of each overlay. One goes above every earlier one it shares a moment with, which is
/// how the picture stacks them.
fn lanes(overlays: &[Overlay]) -> Vec<u32> {
    let mut lanes: Vec<u32> = Vec::with_capacity(overlays.len());
    for overlay in overlays {
        let span = (overlay.start, overlay.start + overlay.duration);
        lanes.push(lane_over(overlays, &lanes, span));
    }

    lanes
}

/// The lane above those of the overlays that already have one and share a moment with these frames.
fn lane_over(overlays: &[Overlay], lanes: &[u32], (start, end): (i64, i64)) -> u32 {
    overlays
        .iter()
        .zip(lanes)
        .filter(|(below, _)| below.start < end && start < below.start + below.duration)
        .map(|(_, lane)| lane + 1)
        .max()
        .unwrap_or(0)
}
