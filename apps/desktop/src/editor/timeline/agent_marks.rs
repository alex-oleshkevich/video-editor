use std::time::{Duration, Instant};

use editor_core::{ChangeKind, ClipId, Item, ItemChange, TrackKind, Video};
use gpui::{
    AnyElement, BoxShadow, Context, Div, Entity, FontWeight, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, canvas,
    div, point, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;

use super::rows::{FILM_HEIGHT, Row, Rows};
use super::{ClipPicture, HEADS_WIDTH, ROWS_TOP, Scale, TimelineView, slot_pictures};
use crate::agent_layer::{
    COME_IN, LABEL_HEIGHT, Look, STAGGER, TRAVEL, Turn, cursor, is_label_flipped,
};
use crate::language::tr;
use crate::parts::{clock_text, icon, plain_button};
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
const EYE_SIZE: f32 = 20.0;
const EYE_LINE_WIDTH: f32 = 2.0;
const PILL_HEIGHT: f32 = 24.0;
const PILL_INSET: f32 = 12.0;
/// The pill stands this far under the top of the clips.
const PILL_DROP: f32 = 15.0;
const MICROS_PER_SECOND: i64 = 1_000_000;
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
    /// A removed item is where its kind is, and nowhere when it was the last one.
    fn row(&self, video: &Video, item: Item) -> Option<Row> {
        let row = self.rows.of_item(video, item);
        row.or_else(|| self.rows.get(kind_of(item), 0))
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

/// What the cursor goes to: where, since when and with what words.
struct Aim {
    at: (f32, f32),
    since: Instant,
    label: SharedString,
}

/// What the agent changes, drawn over the timeline. It is a view of its own: an animation draws it
/// alone, and the timeline under it stays as it was.
pub(super) struct AgentMarks {
    session: Entity<Session>,
    timeline: WeakEntity<TimelineView>,
    ground: Option<Ground>,
    pointer: Pointer,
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
            timeline: timeline.downgrade(),
            ground: None,
            pointer: Pointer::default(),
        }
    }

    pub fn set_ground(&mut self, ground: Ground, cx: &mut Context<Self>) {
        self.ground = Some(ground);
        cx.notify();
    }

    /// The marks of one change, this bright and this far on their way. The last of them lie on top.
    fn marks(
        &self,
        ground: &Ground,
        change: &ItemChange,
        place: Place,
        (opacity, travel): (f32, f32),
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let video = self.session.read(cx).video();
        let at = |frame| ground.scale.x(frame);

        match change.kind {
            ChangeKind::New | ChangeKind::Changed => {
                vec![ring(place, RING_FILL, opacity).into_any_element()]
            }
            ChangeKind::Removed => vec![old_place(place, opacity).into_any_element()],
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
        let Some(ground) = &self.ground else {
            return marks;
        };
        if layer.show.is_none() && layer.look.is_none() {
            self.pointer.at = None;
            return marks;
        }
        let video = self.session.read(cx).video();
        let is_still = cx.reduce_motion();
        let (width, height) = (ground.width, ground.height);
        let (mut drawn, mut aim, mut pill) = (Vec::new(), None, None);
        let mut is_moving = false;

        if let Some(show) = &layer.show {
            let is_over = show.is_over();
            is_moving = !is_over;
            let mut seen = Vec::new();
            let mut hidden = Vec::new();
            for change in show.changes.iter().filter(|_| !is_over || show.has_pill) {
                let Some(row) = ground.row(video, change.item) else {
                    continue;
                };
                match ground.place(row, change.span) {
                    Some(place) => seen.push((place, *change)),
                    None => hidden.push(*change),
                }
            }
            let middle = ground.scale.frame((HEADS_WIDTH + width) / 2.0);
            pill = hidden
                .into_iter()
                .filter(|_| show.has_pill)
                .min_by_key(|change| (change.span.0 - middle).abs())
                .map(|change| self.pill(ground, change, video, cx));

            seen.retain(|_| !is_over);
            seen.sort_by(|a, b| a.0.left.total_cmp(&b.0.left));
            let spread = if show.is_glow {
                Duration::ZERO
            } else {
                STAGGER / seen.len().saturating_sub(1).max(1) as u32
            };
            let elapsed = show.since.elapsed();
            for (nth, (place, change)) in seen.iter().enumerate() {
                // Without motion everything is at its end at once.
                let when = if is_still {
                    (1.0, 1.0)
                } else {
                    let age = elapsed.saturating_sub(spread * nth as u32);
                    (show.brightness(age), travel(elapsed))
                };
                drawn.extend(self.marks(ground, change, *place, when, cx));
            }
            let along = if is_still { 1.0 } else { travel(elapsed) };
            aim = seen
                .first()
                .filter(|_| !show.is_glow)
                .map(|(place, change)| Aim {
                    at: target(ground, change, *place, along),
                    since: show.since,
                    label: show.label.clone(),
                });
        }

        if let Some(Look { frames, since }) = &layer.look {
            let age = since.elapsed();
            is_moving |= age < GLIDE;
            let opacity = if is_still {
                1.0
            } else {
                (age.as_secs_f32() / COME_IN.as_secs_f32()).min(1.0)
            };
            let (eyes, at) = eyes(ground, frames, opacity);
            drawn.extend(eyes);
            // The newest of what the agent does has the cursor.
            let is_newest = aim.as_ref().is_none_or(|aim| aim.since < *since);
            if let Some(at) = at.filter(|_| is_newest) {
                aim = Some(Aim {
                    at,
                    since: *since,
                    label: tr("Looking at frames", "Смотрит кадры").into(),
                });
            }
        }

        if is_moving && !is_still {
            window.request_animation_frame();
        }
        let pointer = self.pointer.place(ground, aim, turn, is_still);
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

        marks.children(drawn).children(pill).children(pointer)
    }
}

/// The cursor of the agent on the timeline. It is kept as a time and a height in the rows, so a
/// scroll or a zoom takes it along.
#[derive(Default)]
struct Pointer {
    /// Where it was drawn last.
    at: Option<(i64, f32)>,
    /// Where it glides from, to what was aimed at then.
    glide: Option<(Instant, (i64, f32))>,
}

impl Pointer {
    /// Where the cursor is drawn now, with what label and how bright.
    fn place(
        &mut self,
        ground: &Ground,
        aim: Option<Aim>,
        turn: Turn,
        is_still: bool,
    ) -> Option<((f32, f32), Option<SharedString>, f32)> {
        if turn == Turn::Halted {
            self.at = None;
            return None;
        }
        let kept = |(x, y): (f32, f32)| (ground.scale.micros(x), y + ground.scroll_y);
        let shown =
            |(micros, y): (i64, f32)| (ground.scale.x_of_micros(micros), y - ground.scroll_y);
        // Between two edits of a turn it rests where it was, or out of sight with that place.
        let Some(aim) = aim else {
            let resting = self.at.filter(|_| turn == Turn::Working).map(shown)?;
            let is_seen = (HEADS_WIDTH..ground.width).contains(&resting.0)
                && (ROWS_TOP..ground.height).contains(&resting.1);
            return is_seen.then_some((resting, None, RESTING_OPACITY));
        };
        let from = match self.glide {
            Some((since, from)) if since == aim.since => from,
            _ => self.at.unwrap_or_else(|| kept(aim.at)),
        };
        self.glide = Some((aim.since, from));
        let from = shown(from);
        let way = if is_still {
            1.0
        } else {
            eased(aim.since.elapsed().as_secs_f32() / GLIDE.as_secs_f32())
        };
        let at = (lerp(from.0, aim.at.0, way), lerp(from.1, aim.at.1, way));
        self.at = Some(kept(at));

        Some((at, Some(aim.label), 1.0))
    }
}

impl AgentMarks {
    /// The offer to scroll to the nearest change that is out of view.
    fn pill(
        &self,
        ground: &Ground,
        change: ItemChange,
        video: &Video,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (item, start) = (change.item, change.span.0);
        let is_before = ground.scale.x(start) < HEADS_WIDTH;
        let seconds = video.frame_rate.frames_to_micros(start) / MICROS_PER_SECOND;
        let label = format!(
            "{}, {}",
            tr("More changes", "Ещё правки"),
            clock_text(seconds)
        );
        let tip = tr("Show on the timeline", "Показать на таймлайне");
        let top = ROWS_TOP + ground.rows.main_top() - ground.scroll_y + PILL_DROP;
        let chevron = |name| icon(name, px(14.0), theme::background());

        plain_button("agent-more", label.clone())
            // The press is not also one on the clips under it.
            .occlude()
            .absolute()
            .top(px(top.clamp(
                ROWS_TOP,
                (ground.height - PILL_HEIGHT).max(ROWS_TOP),
            )))
            .map(|pill| {
                if is_before {
                    pill.left(px(HEADS_WIDTH + PILL_INSET))
                } else {
                    pill.right(px(PILL_INSET))
                }
            })
            .h(px(PILL_HEIGHT))
            .px(px(8.0))
            .gap(px(4.0))
            .rounded_full()
            .bg(theme::agent())
            .shadow_md()
            .text_color(theme::background())
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .when(is_before, |pill| pill.child(chevron("chevron-left")))
            .child(label)
            .when(!is_before, |pill| pill.child(chevron("chevron-right")))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(move |marks, _, _, cx| marks.show_change(item, start, cx)))
    }

    fn show_change(&mut self, item: Item, start: i64, cx: &mut Context<Self>) {
        let _ = self
            .timeline
            .update(cx, |timeline, cx| timeline.reveal(item, start, cx));
        let layer = self.session.read(cx).agent_layer.clone();
        layer.update(cx, |layer, cx| layer.close_pill(cx));
    }
}

/// A mark on the clips at each frame the agent looks at, and where the cursor stands among them.
fn eyes(ground: &Ground, frames: &[i64], opacity: f32) -> (Vec<AnyElement>, Option<(f32, f32)>) {
    let top = ROWS_TOP + ground.rows.main_top() - ground.scroll_y;
    let seen: Vec<f32> = frames
        .iter()
        .map(|frame| ground.scale.x(*frame))
        .filter(|x| (HEADS_WIDTH..ground.width).contains(x))
        .collect();
    let at = seen
        .get(seen.len() / 2)
        .map(|x| (x + EYE_SIZE / 2.0, top + FILM_HEIGHT / 2.0));
    let marks = seen
        .into_iter()
        .flat_map(|x| {
            let line = div()
                .absolute()
                .left(px(x - EYE_LINE_WIDTH / 2.0))
                .top(px(top))
                .w(px(EYE_LINE_WIDTH))
                .h(px(FILM_HEIGHT))
                .bg(theme::agent())
                .opacity(opacity);
            let eye = div()
                .absolute()
                .left(px(x - EYE_SIZE / 2.0))
                .top(px(top + (FILM_HEIGHT - EYE_SIZE) / 2.0))
                .size(px(EYE_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme::agent())
                .opacity(opacity)
                .child(icon("eye", px(13.0), theme::background()));
            [line.into_any_element(), eye.into_any_element()]
        })
        .collect();

    (marks, at)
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
        ChangeKind::New | ChangeKind::Removed | ChangeKind::Changed => into,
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
