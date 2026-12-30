use editor_core::{Item, Operation, Overlay, TrackKind, Video};
use gpui::{App, Bounds, Context, MouseDownEvent, Pixels, Point, Window};

use super::super::dragged::{DraggedFile, DraggedMedia};
use super::drag::Dragged;
use super::rows::Rows;
use super::{Drag, ROWS_TOP, RULER_TOP, Scale, TimelineView};
use crate::session::{DropPlace, Session};

/// How close an edge has to come to a cut to stick to it.
pub(super) const SNAP_REACH: f32 = 8.0;

impl TimelineView {
    /// What is drawn under the pointer.
    pub(super) fn item_at(&self, (x, y): (f32, f32), session: &Session) -> Option<Item> {
        if y < ROWS_TOP {
            return None;
        }
        let video = session.video();
        let rows = Rows::of(video);
        let y = self.content_y(y);
        let row = rows.at(y)?;
        let frame = self.scale(video).frame(x);
        let is_on = |start: i64, duration: i64| (start..start + duration).contains(&frame);

        match row.kind {
            TrackKind::Effects => video
                .effects
                .iter()
                .rev()
                .find(|layer| is_on(layer.start, layer.duration))
                .map(|layer| Item::Effect(layer.effect_id)),
            TrackKind::Main => video
                .clip_at(frame)
                .map(|placed| Item::Clip(placed.clip.clip_id)),
            TrackKind::Overlays => video
                .overlays
                .iter()
                .find(|overlay| {
                    let item = Item::Overlay(overlay.overlay_id);
                    is_on(overlay.start, overlay.duration)
                        && rows
                            .of_item(video, item)
                            .is_some_and(|lane| lane.contains(y))
                })
                .map(|overlay| Item::Overlay(overlay.overlay_id)),
            TrackKind::Captions => video
                .caption_at(frame)
                .map(|caption| Item::Caption(caption.caption_id)),
            TrackKind::Text => video
                .titles
                .iter()
                .rev()
                .find(|title| title.track == row.track && is_on(title.start, title.duration))
                .map(|title| Item::Title(title.title_id)),
            TrackKind::Music => video
                .music
                .iter()
                .rev()
                .find(|music| music.track == row.track && is_on(music.start, music.duration))
                .map(|music| Item::Music(music.music_id)),
        }
    }

    /// What a frame drawn from one corner to the other touches.
    fn items_within(&self, from: (f32, f32), to: (f32, f32), session: &Session) -> Vec<Item> {
        let video = session.video();
        let rows = Rows::of(video);
        let scale = self.scale(video);
        let (first, last) = (scale.frame(from.0.min(to.0)), scale.frame(from.0.max(to.0)));
        let (top, bottom) = (
            self.content_y(from.1.min(to.1)),
            self.content_y(from.1.max(to.1)),
        );

        video
            .items()
            .into_iter()
            .filter(|item| {
                rows.of_item(video, *item)
                    .is_some_and(|row| top < row.top + row.height && bottom > row.top)
            })
            .filter(|item| {
                video
                    .span(*item)
                    .is_some_and(|(start, end)| start <= last && end > first)
            })
            .collect()
    }

    /// Selecting several and starting to drag them. `true` when the press is taken care of.
    pub(super) fn press_on_several(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (x, y) = self.place(event.position);
        let session = self.session.read(cx);
        let item = self.item_at((x, y), session);
        let picked = session.picked();

        let Some(item) = item else {
            // The ruler scrubs; a drag on the empty rows draws a frame around what to select.
            if y < ROWS_TOP {
                return false;
            }
            self.drag = Some(Drag::Frame {
                from: (x, y),
                to: (x, y),
            });
            self.session
                .update(cx, |session, cx| session.select(None, cx));
            self.seek_to(x, window, cx);
            return true;
        };

        if event.modifiers.shift || event.modifiers.secondary(cx) {
            self.session
                .update(cx, |session, cx| session.toggle_pick(item, cx));
            return true;
        }
        if picked.len() < 2 || !picked.contains(&item) {
            return false;
        }

        self.pressed = Some((item, x));
        self.drag = match item {
            Item::Clip(clip_id) => Some(Drag::Clip {
                clip_id,
                from_x: x,
                x,
            }),
            Item::Overlay(overlay_id) => {
                let video = self.session.read(cx).video();
                let of_the_group =
                    |overlay: &&Overlay| picked.contains(&Item::Overlay(overlay.overlay_id));
                let others = video
                    .overlays
                    .iter()
                    .filter(of_the_group)
                    .filter(|overlay| overlay.overlay_id != overlay_id)
                    .cloned()
                    .collect();
                video
                    .overlays
                    .iter()
                    .find(|overlay| overlay.overlay_id == overlay_id)
                    .map(|overlay| Drag::Overlay {
                        overlay: Box::new(overlay.clone()),
                        others,
                        edge: None,
                        from_x: x,
                        has_started: false,
                    })
            }
            Item::Title(_) | Item::Music(_) | Item::Effect(_) => {
                let video = self.session.read(cx).video();
                let others = picked
                    .iter()
                    .filter(|other| **other != item)
                    .filter(|other| std::mem::discriminant(*other) == std::mem::discriminant(&item))
                    .filter_map(|other| Dragged::of(video, *other))
                    .collect();
                Dragged::of(video, item).map(|dragged| Drag::Item {
                    dragged,
                    others,
                    rows: Rows::of(video),
                    edge: None,
                    from: (x, y),
                    has_started: false,
                })
            }
            _ => None,
        };
        true
    }

    /// A press on one of several that did not turn into a drag selects just that one.
    pub(super) fn end_press(&mut self, x: f32, cx: &mut Context<Self>) {
        if let Some((item, from_x)) = self.pressed.take()
            && (x - from_x).abs() < super::DRAG_START
        {
            self.session
                .update(cx, |session, cx| session.select_item(item, cx));
        }
    }

    pub(super) fn draw_frame(&mut self, at: (f32, f32), cx: &mut Context<Self>) {
        let Some(Drag::Frame { from, to }) = &mut self.drag else {
            return;
        };
        *to = at;
        let from = *from;
        let items = self.items_within(from, at, self.session.read(cx));
        self.session
            .update(cx, |session, cx| session.pick(items, cx));
        cx.notify();
    }

    /// The right button selects what it is on, so that the menu is about it.
    pub(super) fn point_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = self.place(event.position);
        let session = self.session.read(cx);
        let frame = self.scale(session.video()).frame(x);
        let is_in_range = session
            .range()
            .is_some_and(|(from, to)| (from..to).contains(&frame));
        // The menu is then about the range.
        if y >= RULER_TOP && is_in_range {
            return;
        }
        match self.item_at((x, y), session) {
            Some(item) if !session.picked().contains(&item) => {
                self.session
                    .update(cx, |session, cx| session.select_item(item, cx));
            }
            Some(_) => {}
            None => {
                self.session
                    .update(cx, |session, cx| session.select(None, cx));
                self.seek_to(x, window, cx);
            }
        }
    }

    /// Moves an edge of the overlay onto a cut, a mark or the playhead when it is close to one.
    pub(super) fn snapped(
        &self,
        edges: &[i64],
        by: i64,
        moved: &[Item],
        video: &Video,
        scale: &Scale,
        cx: &App,
    ) -> i64 {
        if !self.is_snapping {
            return by;
        }
        let session = self.session.read(cx);
        let playhead = session.playback.read(cx).frame();
        let targets = video
            .placed_clips()
            .map(|placed| placed.start)
            .chain([video.duration(), playhead])
            .chain(video.markers.iter().copied());
        let reach = scale.frames_in(SNAP_REACH);

        let beat_offsets = edges
            .iter()
            .flat_map(|edge| self.beats_near(session, *edge + by, reach, moved));
        targets
            .flat_map(|target| edges.iter().map(move |edge| target - (edge + by)))
            .chain(beat_offsets)
            .filter(|off| off.abs() <= reach)
            .min_by_key(|off| off.abs())
            .map_or(by, |off| by + off)
    }

    /// The operation that moves the other selected overlays with the dragged one.
    pub(super) fn moved_together(
        video: &Video,
        first: Overlay,
        others: &[Overlay],
        by: i64,
    ) -> Operation {
        let video_id = video.video_id;
        let others = others.iter().map(|overlay| {
            let last = (video.duration() - overlay.duration).max(0);
            Overlay {
                start: (overlay.start + by).clamp(0, last),
                ..overlay.clone()
            }
        });
        let operations = [first]
            .into_iter()
            .chain(others)
            .map(|overlay| Operation::UpdateOverlay { video_id, overlay })
            .collect();

        Operation::Batch { operations }
    }

    fn drop_place(&self, position: Point<Pixels>, cx: &App) -> DropPlace {
        let (x, y) = self.place(position);
        let video = self.session.read(cx).video();
        let rows = Rows::of(video);
        let y = self.content_y(y);

        DropPlace {
            frame: self.scale(video).frame(x).clamp(0, video.duration()),
            is_over_the_video: y < rows.main_top(),
            track: rows
                .at(y)
                .filter(|row| row.kind == TrackKind::Music)
                .map(|row| row.track),
        }
    }

    /// Shows where a dragged file would land.
    pub(super) fn point_drop(
        &mut self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let dropping = bounds.contains(&position).then(|| self.place(position).0);
        if dropping != self.dropping {
            self.dropping = dropping;
            cx.notify();
        }
    }

    pub(super) fn drop_media(
        &mut self,
        media: &DraggedMedia,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.drop_place(window.mouse_position(), cx);
        let moment = media.1.clone();
        let media = media.0.clone();
        self.dropping = None;
        self.session.update(cx, |session, cx| {
            session.drop_media(media, moment, place, window, cx)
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
        files: Vec<(std::path::PathBuf, Option<(String, bool)>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.drop_place(window.mouse_position(), cx);
        self.dropping = None;
        self.session.update(cx, |session, cx| {
            session.drop_files(files, place, window, cx)
        });
    }
}
