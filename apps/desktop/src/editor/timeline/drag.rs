use editor_core::{Caption, EffectLayer, Item, MusicClip, Operation, Title, TrackKind, Video};
use gpui::{Context, Window};

use super::rows::Rows;
use super::{DRAG_START, Drag, TimelineView};
use crate::session::Session;

/// A title, a caption or a piece of music as it was when its drag started.
#[derive(Clone)]
pub enum Dragged {
    Title(Box<Title>),
    Music(MusicClip),
    Caption(Box<Caption>),
    Effect(Box<EffectLayer>),
}

impl Dragged {
    pub fn of(video: &Video, item: Item) -> Option<Self> {
        match item {
            Item::Title(title_id) => video
                .titles
                .iter()
                .find(|title| title.title_id == title_id)
                .map(|title| Self::Title(Box::new(title.clone()))),
            Item::Music(music_id) => video
                .music
                .iter()
                .find(|music| music.music_id == music_id)
                .map(|music| Self::Music(music.clone())),
            Item::Caption(caption_id) => video
                .captions
                .iter()
                .find(|caption| caption.caption_id == caption_id)
                .map(|caption| Self::Caption(Box::new(caption.clone()))),
            Item::Effect(effect_id) => video
                .effects
                .iter()
                .find(|layer| layer.effect_id == effect_id)
                .map(|layer| Self::Effect(Box::new(layer.clone()))),
            _ => None,
        }
    }

    pub fn item(&self) -> Item {
        match self {
            Self::Title(title) => Item::Title(title.title_id),
            Self::Music(music) => Item::Music(music.music_id),
            Self::Caption(caption) => Item::Caption(caption.caption_id),
            Self::Effect(layer) => Item::Effect(layer.effect_id),
        }
    }

    fn kind(&self) -> TrackKind {
        match self {
            Self::Title(_) => TrackKind::Text,
            Self::Music(_) => TrackKind::Music,
            Self::Caption(_) => TrackKind::Captions,
            Self::Effect(_) => TrackKind::Effects,
        }
    }

    pub fn span(&self) -> (i64, i64) {
        match self {
            Self::Title(title) => (title.start, title.duration),
            Self::Music(music) => (music.start, music.duration),
            Self::Caption(caption) => (caption.start, caption.duration),
            Self::Effect(layer) => (layer.start, layer.duration),
        }
    }

    pub fn track(&self) -> u32 {
        match self {
            Self::Title(title) => title.track,
            Self::Music(music) => music.track,
            Self::Caption(_) | Self::Effect(_) => 0,
        }
    }
}

/// Where the edges of the others on the same track leave room for one.
fn room(video: &Video, dragged: &Dragged) -> (i64, i64) {
    let (start, duration) = dragged.span();
    let spans: Vec<(i64, i64)> = match dragged {
        Dragged::Title(own) => video
            .titles
            .iter()
            .filter(|title| title.track == own.track && title.title_id != own.title_id)
            .map(|title| (title.start, title.start + title.duration))
            .collect(),
        Dragged::Music(own) => video
            .music
            .iter()
            .filter(|music| music.track == own.track && music.music_id != own.music_id)
            .map(|music| (music.start, music.start + music.duration))
            .collect(),
        Dragged::Caption(own) => video
            .captions
            .iter()
            .filter(|caption| caption.caption_id != own.caption_id)
            .map(|caption| (caption.start, caption.start + caption.duration))
            .collect(),
        Dragged::Effect(_) => Vec::new(),
    };
    let from = spans
        .iter()
        .map(|(_, end)| *end)
        .filter(|end| *end <= start)
        .max()
        .unwrap_or(0);
    let to = spans
        .iter()
        .map(|(other, _)| *other)
        .filter(|other| *other >= start + duration)
        .min()
        .unwrap_or(video.duration())
        .max(start + duration);

    (from, to)
}

impl TimelineView {
    /// Moves or trims a title or music, with `by` frames along time and onto `target`.
    fn changed(
        session: &Session,
        dragged: &Dragged,
        edge: Option<editor_core::Edge>,
        by: i64,
        target: u32,
        moved: &[Item],
    ) -> Operation {
        use editor_core::Edge;

        let video = session.video();
        let video_id = video.video_id;
        let (start, duration) = dragged.span();
        let (from, to) = room(video, dragged);
        let (start, duration, head) = match edge {
            // There is one row of captions: one stops at the next.
            None if matches!(dragged, Dragged::Caption(_)) => {
                let start = (start + by).min(to - duration).max(from);
                (start, duration, 0)
            }
            None => {
                let last = (video.duration() - duration).max(0);
                ((start + by).clamp(0, last), duration, 0)
            }
            Some(Edge::End) => (start, (duration + by).clamp(1, (to - start).max(1)), 0),
            Some(Edge::Start) => {
                let mut earliest = from - start;
                // Sound cannot start before its file does.
                if let Dragged::Music(music) = dragged
                    && let Some(media) = session.project().media(music.media_id)
                {
                    let ticks = media.time_base.ticks_to_micros(music.source_start);
                    earliest = earliest.max(-video.frame_rate.micros_to_frames(ticks));
                }
                let by = by.clamp(earliest.min(0), duration - 1);
                (start + by, duration - by, by)
            }
        };
        let track = match edge {
            None => video.free_track(dragged.kind(), target, (start, duration), moved),
            Some(_) => dragged.track(),
        };

        match dragged {
            Dragged::Effect(layer) => Operation::SetEffectLayer {
                video_id,
                layer: layer.with_span(start, duration, head),
            },
            Dragged::Caption(caption) => Operation::UpdateCaption {
                video_id,
                caption: Caption {
                    start,
                    duration,
                    ..(**caption).clone()
                },
            },
            Dragged::Title(title) => Operation::UpdateTitle {
                video_id,
                title: Title {
                    start,
                    duration,
                    track,
                    ..(**title).clone()
                },
            },
            Dragged::Music(music) => {
                let time_base = session.project().media(music.media_id);
                let head_ticks = time_base.map_or(0, |media| {
                    let micros = video.frame_rate.frames_to_micros(head);
                    media.time_base.micros_to_ticks(micros)
                });
                Operation::UpdateMusic {
                    video_id,
                    music: MusicClip {
                        start,
                        duration,
                        track,
                        source_start: (music.source_start + head_ticks).max(0),
                        keyframes: music.keyframes_from(head),
                        ..music.clone()
                    },
                }
            }
        }
    }

    /// The track under the pointer. Past the highest one of a kind there is a new one:
    /// above for text, below for sound.
    fn pointed_track(rows: &Rows, y: f32, own: &Dragged) -> u32 {
        let kind = own.kind();
        let highest = rows
            .list
            .iter()
            .filter(|row| row.kind == kind)
            .max_by_key(|row| row.track);
        let Some(highest) = highest else {
            return own.track();
        };

        match rows.at(y) {
            Some(row) if row.kind == kind => row.track,
            _ if kind == TrackKind::Text && y < highest.top => highest.track + 1,
            _ if kind == TrackKind::Music && y >= highest.top + highest.height => highest.track + 1,
            _ => own.track(),
        }
    }

    pub(super) fn drag_item(
        &mut self,
        (x, y): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Drag::Item {
            dragged,
            others,
            rows,
            edge,
            from,
            has_started,
        }) = &self.drag
        else {
            return;
        };
        let is_first = !has_started;
        let is_still = (x - from.0).abs() < DRAG_START && (y - from.1).abs() < DRAG_START;
        if is_first && is_still {
            return;
        }
        let session = self.session.read(cx);
        let video = session.video();
        let scale = self.scale(video);
        let (start, duration) = dragged.span();
        let edges: &[i64] = match edge {
            None => &[start, start + duration],
            Some(editor_core::Edge::Start) => &[start],
            Some(editor_core::Edge::End) => &[start + duration],
        };
        let mut moved = vec![dragged.item()];
        moved.extend(others.iter().map(Dragged::item));

        // A move to another track alone must not slide the item along time.
        let by = if (x - from.0).abs() < DRAG_START {
            0
        } else {
            self.snapped(
                edges,
                scale.frames_in(x - from.0),
                &moved,
                video,
                &scale,
                false,
                cx,
            )
        };
        let target = if (y - from.1).abs() < DRAG_START {
            dragged.track()
        } else {
            Self::pointed_track(rows, self.content_y(y), dragged)
        };
        let first = Self::changed(session, dragged, *edge, by, target, &moved);
        let operation = if others.is_empty() {
            first
        } else {
            let others = others
                .iter()
                .map(|other| Self::changed(session, other, None, by, other.track(), &moved));
            Operation::Batch {
                operations: [first].into_iter().chain(others).collect(),
            }
        };
        let steps = session.applied_steps();
        self.session.update(cx, |session, cx| {
            if is_first {
                session.apply(operation, window, cx);
            } else {
                session.apply_drag(operation, window, cx);
            }
        });

        // A refused first step must not make the next one replace an older edit.
        let is_applied = self.session.read(cx).applied_steps() > steps;
        if let Some(Drag::Item { has_started, .. }) = &mut self.drag {
            *has_started |= is_applied;
        }
    }
}
