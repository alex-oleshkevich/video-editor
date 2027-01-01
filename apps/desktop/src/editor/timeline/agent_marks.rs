use std::time::{Duration, Instant};

use editor_core::{ChangeKind, ClipId, Item, ItemChange, TrackKind, Video};
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, Window, canvas, div, point, prelude::FluentBuilder, px,
};

use super::rows::{Row, Rows};
use super::{ClipPicture, HEADS_WIDTH, ROWS_TOP, Scale, TimelineView, slot_pictures};
use crate::agent_layer::{
    LABEL_HEIGHT, STAGGER, Show, TRAVEL, Turn, brightness, cursor, is_label_flipped,
};
use crate::session::Session;
use crate::theme;

/// How long the cursor takes to reach the next change.
const GLIDE: Duration = Duration::from_millis(300);
const RING_FILL: f32 = 0.12;
const TRIM_FILL: f32 = 0.08;
const RING_RADIUS: f32 = 6.0;
const GLOW_BLUR: f32 = 14.0;
const GLOW_OPACITY: f32 = 0.45;
/// How high a flying clip lifts off its row.
const LIFT: f32 = 6.0;
const EDGE_WIDTH: f32 = 8.0;
const SEAM_WIDTH: f32 = 3.0;
const SEAM_OVERHANG: f32 = 5.0;
const TRANSITION_SIZE: f32 = 34.0;
/// How far into a changed item the cursor points.
const CURSOR_INTO: f32 = 60.0;
const CURSOR_MARGIN: f32 = 24.0;
const RESTING_OPACITY: f32 = 0.6;
/// The room over the rows for what lifts off the top one.
pub const ABOVE_ROWS: f32 = 8.0;

/// What the timeline was drawn with.
pub(super) struct Ground {
    pub scale: Scale,
    pub rows: Rows,
    pub scroll_y: f32,
    pub width: f32,
    pub height: f32,
}

/// Where one item is on the timeline.
#[derive(Clone, Copy)]
struct Place {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

impl Ground {
    fn row(&self, video: &Video, change: &ItemChange) -> Option<Row> {
        match change.kind {
            ChangeKind::Removed { track } => Some(self.rows.of_gone(kind_of(change.item), track)),
            _ => self.rows.of_item(video, change.item),
        }
    }

    /// Where these frames of a row are, when they can be seen.
    fn place(&self, row: Row, (start, end): (i64, i64)) -> Option<Place> {
        let left = self.scale.x(start);
        let place = Place {
            left,
            top: ROWS_TOP + row.top - self.scroll_y,
            width: self.scale.x(end) - left,
            height: row.height,
        };
        let is_across = place.left < self.width && place.left + place.width >= HEADS_WIDTH;
        let is_down = place.top < self.height && place.top + place.height > ROWS_TOP;

        (is_across && is_down).then_some(place)
    }
}

fn kind_of(item: Item) -> TrackKind {
    match item {
        Item::Clip(_) => TrackKind::Main,
        Item::Overlay(_) => TrackKind::Overlays,
        Item::Title(_) => TrackKind::Text,
        Item::Caption(_) => TrackKind::Captions,
        Item::Music(_) => TrackKind::Music,
        Item::Effect(_) => TrackKind::Effects,
    }
}

/// What the agent changes, drawn over the timeline. It is a view of its own: an animation draws it
/// alone, and the timeline under it stays as it was.
pub(super) struct AgentMarks {
    session: Entity<Session>,
    ground: Option<Ground>,
    /// Where the cursor was drawn last.
    cursor: Option<(f32, f32)>,
    /// Where it glides from, for the show that began then.
    glide: Option<(Instant, (f32, f32))>,
    _changed: [Subscription; 2],
}

impl AgentMarks {
    pub fn new(
        session: Entity<Session>,
        timeline: &Entity<TimelineView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let layer = session.read(cx).agent_layer.clone();

        Self {
            _changed: [
                cx.observe(&layer, |_, _, cx| cx.notify()),
                cx.observe(timeline, |_, _, cx| cx.notify()),
            ],
            session,
            ground: None,
            cursor: None,
            glide: None,
        }
    }

    pub fn set_ground(&mut self, ground: Ground, cx: &mut Context<Self>) {
        self.ground = Some(ground);
        cx.notify();
    }

    /// The marks of one change, `age` after they began. The last of them lie on top.
    fn marks(
        &self,
        ground: &Ground,
        change: &ItemChange,
        place: Place,
        (age, travel): (Duration, f32),
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let opacity = brightness(age);
        let video = self.session.read(cx).video();
        let at = |frame| ground.scale.x(frame);

        match change.kind {
            ChangeKind::New | ChangeKind::Changed => {
                vec![ring(place, RING_FILL, opacity).into_any_element()]
            }
            ChangeKind::Removed { .. } => vec![old_place(place, opacity).into_any_element()],
            ChangeKind::Transition { at: cut, .. } => {
                let mark = Place {
                    left: at(cut) - TRANSITION_SIZE / 2.0,
                    top: place.top + (place.height - TRANSITION_SIZE) / 2.0,
                    width: TRANSITION_SIZE,
                    height: TRANSITION_SIZE,
                };
                vec![ring(mark, RING_FILL, opacity).into_any_element()]
            }
            ChangeKind::Cut { at: cut, .. } => {
                let seam = div()
                    .absolute()
                    .left(px(at(cut) - SEAM_WIDTH / 2.0))
                    .top(px(place.top - SEAM_OVERHANG))
                    .w(px(SEAM_WIDTH))
                    .h(px(place.height + SEAM_OVERHANG * 2.0))
                    .rounded(px(2.0))
                    .bg(theme::agent())
                    .shadow(vec![glow()])
                    .opacity(opacity);
                vec![seam.into_any_element()]
            }
            ChangeKind::Trimmed { from } => {
                let is_start = is_start_trimmed(change, from);
                let edge = trimmed_edge(ground, change, from, travel);
                let bar = div()
                    .absolute()
                    .left(px(if is_start { edge } else { edge - EDGE_WIDTH }))
                    .top(px(place.top))
                    .w(px(EDGE_WIDTH))
                    .h(px(place.height))
                    .map(|bar| {
                        if is_start {
                            bar.rounded_l(px(RING_RADIUS))
                        } else {
                            bar.rounded_r(px(RING_RADIUS))
                        }
                    })
                    .bg(theme::agent())
                    .opacity(opacity);
                vec![
                    ring(place, TRIM_FILL, opacity).into_any_element(),
                    bar.into_any_element(),
                ]
            }
            ChangeKind::Moved { from } => {
                let old = Place {
                    left: at(from.0),
                    width: at(from.1) - at(from.0),
                    ..place
                };
                let mut marks = vec![old_place(old, opacity).into_any_element()];
                if travel >= 1.0 {
                    marks.push(ring(place, RING_FILL, opacity).into_any_element());
                    return marks;
                }
                let flying = Place {
                    left: lerp(old.left, place.left, travel),
                    top: place.top - LIFT * (travel * std::f32::consts::PI).sin(),
                    ..place
                };
                let slot = frame_at(place).bg(theme::raised());
                marks.push(slot.into_any_element());
                match change.item {
                    Item::Clip(clip_id) => marks.extend(
                        self.ghost(ground, video, clip_id, flying, cx)
                            .map(IntoElement::into_any_element),
                    ),
                    _ => marks.push(frame_at(flying).bg(theme::raised()).into_any_element()),
                }
                marks.push(ring(flying, RING_FILL, 1.0).into_any_element());
                marks
            }
        }
    }

    /// The picture of a clip that flies to its new place.
    fn ghost(
        &self,
        ground: &Ground,
        video: &Video,
        clip_id: ClipId,
        place: Place,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let session = self.session.read(cx);
        let clip = video.clips.iter().find(|clip| clip.clip_id == clip_id)?;
        let media = session.project().media(clip.media_id)?;
        let first = ((HEADS_WIDTH - place.left) / super::THUMBNAIL_WIDTH).floor();
        let visible = place.width.min(ground.width - place.left);
        let slots =
            first.max(0.0) as usize..(visible / super::THUMBNAIL_WIDTH).ceil().max(0.0) as usize;
        let pictures = slot_pictures(session, clip, media, &ground.scale, slots, place.width);
        let picture = ClipPicture {
            name: None,
            is_silent: false,
            is_picked: false,
            left: place.left,
            right: place.left + place.width,
            pictures,
            is_first: false,
            is_last: false,
            shift: None,
            has_sound: false,
            wave: Vec::new(),
            trimmed_duration: None,
        };
        let top = place.top;

        Some(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| picture.paint(bounds, top, window),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }
}

impl Render for AgentMarks {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marks = div().size_full().relative();
        let layer = self.session.read(cx).agent_layer.clone();
        let layer = layer.read(cx);
        let turn = layer.turn;
        let Some((ground, show)) = self.ground.as_ref().zip(layer.show.as_ref()) else {
            self.cursor = None;
            return marks;
        };
        let is_over = show.is_over();
        let is_still = cx.reduce_motion();
        if !is_over && !is_still {
            window.request_animation_frame();
        }
        let video = self.session.read(cx).video();
        let (width, height) = (ground.width, ground.height);

        let mut seen: Vec<(Place, ItemChange)> = show
            .changes
            .iter()
            .filter(|_| !is_over)
            .filter_map(|change| {
                let row = ground.row(video, change)?;
                Some((ground.place(row, change.span)?, *change))
            })
            .collect();
        seen.sort_by(|a, b| a.0.left.total_cmp(&b.0.left));

        let spread = STAGGER / seen.len().saturating_sub(1).max(1) as u32;
        let elapsed = show.since.elapsed();
        let drawn: Vec<_> = seen
            .iter()
            .enumerate()
            .flat_map(|(nth, (place, change))| {
                let age = elapsed.saturating_sub(spread * nth as u32);
                // Without motion everything is at its end at once.
                let when = if is_still {
                    (STAGGER, 1.0)
                } else {
                    (age, travel(elapsed))
                };
                self.marks(ground, change, *place, when, cx)
            })
            .collect();

        let target = seen
            .first()
            .map(|(place, change)| target(ground, change, *place, travel(elapsed)));
        let pointer = self.pointer(show, target, turn, is_still);
        let pointer = pointer.map(|(at, label, opacity)| {
            let at = (
                at.0.clamp(
                    HEADS_WIDTH + 2.0,
                    (width - CURSOR_MARGIN).max(HEADS_WIDTH + 2.0),
                ),
                at.1.clamp(
                    ROWS_TOP,
                    (height - CURSOR_MARGIN - LABEL_HEIGHT).max(ROWS_TOP),
                ),
            );
            let is_flipped = label
                .as_ref()
                .is_some_and(|label| is_label_flipped(label, at.0, width));
            cursor(at, label, is_flipped, opacity)
        });

        marks.children(drawn).children(pointer)
    }
}

impl AgentMarks {
    /// Where the cursor is drawn, with what label and how bright.
    fn pointer(
        &mut self,
        show: &Show,
        target: Option<(f32, f32)>,
        turn: Turn,
        is_still: bool,
    ) -> Option<((f32, f32), Option<SharedString>, f32)> {
        if turn == Turn::Halted {
            self.cursor = None;
            return None;
        }
        // Between two edits of a turn it rests where it was.
        if show.is_over() {
            let resting = self.cursor.filter(|_| turn == Turn::Working)?;
            return Some((resting, None, RESTING_OPACITY));
        }
        let target = target?;
        let from = match self.glide {
            Some((since, from)) if since == show.since => from,
            _ => self.cursor.unwrap_or(target),
        };
        self.glide = Some((show.since, from));
        let way = if is_still {
            1.0
        } else {
            eased(show.since.elapsed().as_secs_f32() / GLIDE.as_secs_f32())
        };
        let at = (lerp(from.0, target.0, way), lerp(from.1, target.1, way));
        self.cursor = Some(at);

        Some((at, Some(show.label.clone()), 1.0))
    }
}

/// What the cursor points at for this change.
fn target(ground: &Ground, change: &ItemChange, place: Place, travel: f32) -> (f32, f32) {
    let at = |frame| ground.scale.x(frame);
    let middle = place.top + place.height / 2.0;
    let into = place.left + (place.width / 2.0).min(CURSOR_INTO);
    let x = match change.kind {
        ChangeKind::Moved { from } => {
            lerp(at(from.0), place.left, travel) + (place.width / 2.0).min(CURSOR_INTO)
        }
        ChangeKind::Trimmed { from } => {
            let into_edge = if is_start_trimmed(change, from) {
                EDGE_WIDTH / 2.0
            } else {
                -EDGE_WIDTH / 2.0
            };
            trimmed_edge(ground, change, from, travel) + into_edge
        }
        ChangeKind::Cut { at: cut, .. } => at(cut) + 2.0,
        ChangeKind::Transition { at: cut, .. } => at(cut) + 6.0,
        ChangeKind::New | ChangeKind::Removed { .. } | ChangeKind::Changed => into,
    };

    (x, middle)
}

/// A clip keeps its place when its start is trimmed, so only the end of its block moves.
fn is_start_trimmed(change: &ItemChange, from: (i64, i64)) -> bool {
    !matches!(change.item, Item::Clip(_)) && change.span.0 != from.0
}

/// The edge of a trimmed item on its way from the old length to the new one.
fn trimmed_edge(ground: &Ground, change: &ItemChange, from: (i64, i64), travel: f32) -> f32 {
    let (start, end) = change.span;
    let (old, new) = if is_start_trimmed(change, from) {
        (from.0, start)
    } else {
        (start + from.1 - from.0, end)
    };

    lerp(ground.scale.x(old), ground.scale.x(new), travel)
}

fn travel(elapsed: Duration) -> f32 {
    eased(elapsed.as_secs_f32() / TRAVEL.as_secs_f32())
}

/// Slow at both ends.
fn eased(way: f32) -> f32 {
    let way = way.clamp(0.0, 1.0);

    way * way * (3.0 - 2.0 * way)
}

fn lerp(from: f32, to: f32, way: f32) -> f32 {
    from + (to - from) * way
}

fn frame_at(place: Place) -> Div {
    div()
        .absolute()
        .left(px(place.left + 1.0))
        .top(px(place.top))
        .w(px((place.width - 2.0).max(1.0)))
        .h(px(place.height))
        .rounded(px(RING_RADIUS))
}

fn ring(place: Place, fill: f32, opacity: f32) -> Div {
    frame_at(place)
        .border_2()
        .border_color(theme::agent())
        .bg(theme::agent().opacity(fill))
        .shadow(vec![glow()])
        .opacity(opacity)
}

fn old_place(place: Place, opacity: f32) -> Div {
    frame_at(place)
        .border_1()
        .border_dashed()
        .border_color(theme::agent())
        .opacity(opacity)
}

fn glow() -> BoxShadow {
    BoxShadow {
        color: theme::agent().opacity(GLOW_OPACITY),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(GLOW_BLUR),
        spread_radius: px(0.0),
        inset: false,
    }
}
