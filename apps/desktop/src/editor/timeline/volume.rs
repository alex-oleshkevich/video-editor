use editor_core::{Item, Keyframe, MusicClip, MusicId, Operation, Property, TrackKind, value_at};
use gpui::{Bounds, Context, PathBuilder, Pixels, Window, point, px};

use super::rows::{Row, Rows};
use super::{Drag, HEADS_WIDTH, ROWS_TOP, Scale, TimelineView};
use crate::session::Session;
use crate::theme;

// The loudest a point of music can be pulled to, the same as the volume slider.
const TOP_PERCENT: f32 = 100.0;
const PADDING: f32 = 4.0;
const STEP: f32 = 4.0;
const DOT_SIZE: f32 = 7.0;
const DOT_REACH: f32 = 7.0;
const LINE_REACH: f32 = 4.0;

/// The volume of one piece of music as it is drawn over its row.
pub(super) struct VolumeLine {
    line: Vec<(f32, f32)>,
    dots: Vec<(f32, f32)>,
}

/// Where a percent is on a row, and back.
#[derive(Clone, Copy)]
struct Levels {
    bottom: f32,
    height: f32,
}

impl Levels {
    fn of(top: f32, row: Row) -> Self {
        Self {
            bottom: top + row.height - PADDING,
            height: row.height - 2.0 * PADDING,
        }
    }

    fn y(self, percent: f32) -> f32 {
        self.bottom - percent.min(TOP_PERCENT) / TOP_PERCENT * self.height
    }

    fn percent(self, y: f32) -> i32 {
        ((self.bottom - y) / self.height * TOP_PERCENT)
            .clamp(0.0, TOP_PERCENT)
            .round() as i32
    }
}

fn level_at(music: &MusicClip, frame: i64) -> f32 {
    value_at(
        &music.keyframes,
        Property::VolumePercent,
        frame,
        music.volume_percent as f32,
    )
}

/// The only selected music: the one whose points can be pulled.
fn selected(session: &Session) -> Option<&MusicClip> {
    let picked = session.picked();
    let &[Item::Music(music_id)] = picked.as_slice() else {
        return None;
    };
    session
        .video()
        .music
        .iter()
        .find(|music| music.music_id == music_id)
}

impl TimelineView {
    pub(super) fn volume_lines(
        &self,
        session: &Session,
        scale: &Scale,
        rows: &Rows,
    ) -> Vec<VolumeLine> {
        let picked = selected(session).map(|music| music.music_id);

        session
            .video()
            .music
            .iter()
            .filter_map(|music| {
                let is_selected = picked == Some(music.music_id);
                if music.keyframes.is_empty() && !is_selected {
                    return None;
                }
                let row = rows.get(TrackKind::Music, music.track)?;
                let top = self.screen_y(row);
                let left = scale.x(music.start);
                let right = scale.x(music.start + music.duration).min(self.width);
                let start = left.max(HEADS_WIDTH);
                if top < ROWS_TOP || top > self.height || start >= right {
                    return None;
                }

                let levels = Levels::of(top, row);
                let at = |x: f32| {
                    let frame = scale.frame(x) - music.start;
                    (x, levels.y(level_at(music, frame)))
                };
                let steps = ((right - start) / STEP).ceil() as usize;
                let line = (0..=steps)
                    .map(|step| at((start + step as f32 * STEP).min(right)))
                    .collect();
                let dots = music
                    .keyframes
                    .iter()
                    .filter(|_| is_selected)
                    .map(|keyframe| {
                        let x = scale.x(music.start + keyframe.at);
                        (x, levels.y(keyframe.value as f32))
                    })
                    .filter(|(x, _)| (start..=right).contains(x))
                    .collect();
                Some(VolumeLine { line, dots })
            })
            .collect()
    }

    /// Takes a point of the selected music, or puts a new one where its line is pressed.
    pub(super) fn press_volume(
        &mut self,
        (x, y): (f32, f32),
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let session = self.session.read(cx);
        let video = session.video();
        let Some(music) = selected(session) else {
            return false;
        };
        let Some(row) = Rows::of(video).get(TrackKind::Music, music.track) else {
            return false;
        };
        let scale = self.scale(video);
        let levels = Levels::of(self.screen_y(row), row);
        let frame = scale.frame(x) - music.start;
        if y < ROWS_TOP || !(0..=music.duration).contains(&frame) {
            return false;
        }

        let near = music.keyframes.iter().position(|keyframe| {
            let dot = (
                scale.x(music.start + keyframe.at),
                levels.y(keyframe.value as f32),
            );
            (dot.0 - x).abs() <= DOT_REACH && (dot.1 - y).abs() <= DOT_REACH
        });
        let music_id = music.music_id;
        let (index, has_started) = match near {
            Some(index) if click_count == 2 => {
                let mut points = music.keyframes.clone();
                points.remove(index);
                self.set_points(music_id, points, false, window, cx);
                return true;
            }
            Some(index) => (index, false),
            None => {
                let line = levels.y(level_at(music, frame));
                if (line - y).abs() > LINE_REACH {
                    return false;
                }
                let mut points = music.keyframes.clone();
                let index = points.partition_point(|keyframe| keyframe.at < frame);
                if points.get(index).is_some_and(|next| next.at == frame) {
                    return false;
                }
                let value = levels.percent(line);
                points.insert(
                    index,
                    Keyframe {
                        at: frame,
                        property: Property::VolumePercent,
                        value,
                    },
                );
                if !self.set_points(music_id, points, false, window, cx) {
                    return true;
                }
                (index, true)
            }
        };
        self.drag = Some(Drag::Point {
            music_id,
            index,
            from: (x, y),
            has_started,
        });

        true
    }

    pub(super) fn drag_point(
        &mut self,
        (x, y): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Drag::Point {
            music_id,
            index,
            from,
            has_started,
        }) = self.drag
        else {
            return;
        };
        if !has_started && (x - from.0).abs() < 1.0 && (y - from.1).abs() < 1.0 {
            return;
        }
        let session = self.session.read(cx);
        let video = session.video();
        let Some(music) = video.music.iter().find(|music| music.music_id == music_id) else {
            return;
        };
        let Some(row) = Rows::of(video).get(TrackKind::Music, music.track) else {
            return;
        };
        let mut points = music.keyframes.clone();
        // A point stays between its neighbours.
        let first = index
            .checked_sub(1)
            .and_then(|before| points.get(before))
            .map_or(0, |before| before.at + 1);
        let last = points
            .get(index + 1)
            .map_or(music.duration, |next| next.at - 1);
        let Some(keyframe) = points.get_mut(index) else {
            return;
        };
        let frame = self.scale(video).frame(x) - music.start;
        keyframe.at = frame.clamp(first, last.max(first));
        keyframe.value = Levels::of(self.screen_y(row), row).percent(y);

        // The press that made the point is one step with the pull that follows it.
        let is_applied = self.set_points(music_id, points, has_started, window, cx);
        if let Some(Drag::Point { has_started, .. }) = &mut self.drag {
            *has_started |= is_applied;
        }
    }

    /// `false` when the change was refused, as on a locked track.
    fn set_points(
        &mut self,
        music_id: MusicId,
        keyframes: Vec<Keyframe>,
        is_dragging: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let session = self.session.read(cx);
        let video = session.video();
        let Some(music) = video.music.iter().find(|music| music.music_id == music_id) else {
            return false;
        };
        if music.keyframes == keyframes {
            return is_dragging;
        }
        let operation = Operation::UpdateMusic {
            video_id: session.video_id(),
            music: MusicClip {
                keyframes,
                ..music.clone()
            },
        };
        let steps = session.applied_steps();
        self.session.update(cx, |session, cx| {
            if is_dragging {
                session.apply_drag(operation, window, cx);
            } else {
                session.apply(operation, window, cx);
            }
        });

        is_dragging || self.session.read(cx).applied_steps() > steps
    }
}

impl VolumeLine {
    pub(super) fn paint(self, bounds: Bounds<Pixels>, window: &mut Window) {
        let place = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
        let mut path = PathBuilder::stroke(px(1.0));
        for (index, &at) in self.line.iter().enumerate() {
            if index == 0 {
                path.move_to(place(at));
            } else {
                path.line_to(place(at));
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, theme::accent());
        }
        for (x, y) in self.dots {
            let dot = Bounds::new(
                place((x - DOT_SIZE / 2.0, y - DOT_SIZE / 2.0)),
                gpui::size(px(DOT_SIZE), px(DOT_SIZE)),
            );
            window.paint_quad(gpui::fill(dot, theme::white()).corner_radii(px(DOT_SIZE / 2.0)));
        }
    }
}
