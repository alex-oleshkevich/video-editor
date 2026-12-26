use std::sync::Arc;

use editor_core::{
    Clip, ClipId, Crop, Framing, Handle, Operation, Percent, Placement, Project, Target, VideoId,
    drag_crop, framed, moved_crop, shaped_crop,
};
use editor_engine::clip_corners;
use gpui::{
    App, Bounds, Context, DispatchPhase, Div, Entity, EntityId, FocusHandle, FontWeight, Global,
    HitboxBehavior, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Render, Size,
    Stateful, StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, point, px,
    size,
};

use crate::language::tr;
use crate::parts::{SlidePhase, Slider, button, icon, plain_button, primary_button};
use crate::session::{RightTab, Session};
use crate::theme;

const THOUSAND: f32 = 1000.0;
const HANDLE_REACH: f32 = 14.0;
const CORNER_LENGTH: f32 = 18.0;
const EDGE_LENGTH: f32 = 24.0;
const HANDLE_WIDTH: f32 = 4.0;
const DIM: f32 = 0.65;
const STRAIGHTEN_LIMIT: i32 = 45;
const QUARTER: i32 = 90;
const FULL_TURN: i32 = 360;
const TILE_HEIGHT: f32 = 64.0;
const SHAPE_BOX_HEIGHT: f32 = 26.0;
const HANDLES: [Handle; 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ratio {
    Free,
    AsVideo,
    Tall,
    Portrait,
    Square,
    Wide,
}

const RATIOS: [[Ratio; 3]; 2] = [
    [Ratio::Free, Ratio::AsVideo, Ratio::Tall],
    [Ratio::Portrait, Ratio::Square, Ratio::Wide],
];

#[derive(Clone, Copy)]
struct Drag {
    handle: Option<Handle>,
    from: (i32, i32),
    crop: Crop,
}

#[derive(Clone)]
struct Cropping {
    clip_id: ClipId,
    draft: Placement,
    fills: bool,
    ratio: Ratio,
    project: Arc<Project>,
    /// Where the preview draws while the mode is open.
    area: Size<Pixels>,
    drag: Option<Drag>,
}

#[derive(Default)]
struct CropMode(Option<Cropping>);

impl Global for CropMode {}

fn current<'a>(session: &Session, cx: &'a App) -> Option<&'a Cropping> {
    let cropping = cx.try_global::<CropMode>()?.0.as_ref()?;
    let is_same_clip = session
        .selected_clip()
        .is_some_and(|placed| placed.clip.clip_id == cropping.clip_id);

    (is_same_clip && Arc::ptr_eq(session.project(), &cropping.project)).then_some(cropping)
}

pub fn is_cropping(session: &Session, cx: &App) -> bool {
    current(session, cx).is_some()
}

fn set_placement(session: &Session, clip_id: ClipId, placement: Placement) -> Operation {
    Operation::SetPlacement {
        video_id: session.video_id(),
        target: Target::ClipId(clip_id),
        placement,
    }
}

fn filled(session: &Session, placement: Placement) -> Option<Placement> {
    let video = session.video();
    let media = session
        .project()
        .media(session.selected_clip()?.clip.media_id)?;

    framed(
        Framing::Fill,
        placement,
        (media.width, media.height),
        (video.width, video.height),
    )
}

/// The clip as the crop screen shows it: the whole picture, still, in the middle of the area.
fn shown_whole(
    clip: &Clip,
    draft: Placement,
    (source_width, source_height): (u32, u32),
    area: Size<Pixels>,
) -> Clip {
    let (width, height) = (f32::from(area.width), f32::from(area.height));
    let (source_width, source_height) = (source_width.max(1) as f32, source_height.max(1) as f32);
    let (sin, cos) = (draft.rotation_degrees as f32).to_radians().sin_cos();
    let (sin, cos) = (sin.abs(), cos.abs());
    let whole = (width / (source_width * cos + source_height * sin))
        .min(height / (source_width * sin + source_height * cos));
    let covering = (width / source_width).max(height / source_height);
    let placement = Placement {
        scale_percent: Some((whole / covering * 100.0) as Percent),
        rotation_degrees: draft.rotation_degrees,
        is_mirrored: draft.is_mirrored,
        ..Placement::default()
    };

    Clip {
        placement: Some(placement),
        keyframes: Vec::new(),
        camera: None,
        background: None,
        transition: None,
        ..clip.clone()
    }
}

/// A copy of the project for the preview only: the whole picture of the clip and nothing over it.
fn preview_copy(project: &Project, video_id: VideoId, cropping: &Cropping) -> Project {
    let mut preview = project.clone();
    let Some(video) = preview
        .videos
        .iter_mut()
        .find(|video| video.video_id == video_id)
    else {
        return preview;
    };
    video.overlays.clear();
    video.titles.clear();
    video.captions.clear();
    for clip in &mut video.clips {
        clip.transition = None;
        if clip.clip_id == cropping.clip_id
            && let Some(media) = project.media(clip.media_id)
        {
            let source = (media.width, media.height);
            *clip = shown_whole(clip, cropping.draft, source, cropping.area);
        }
    }

    preview
}

fn set_mode(
    cropping: Option<Cropping>,
    session: &Entity<Session>,
    window: &mut Window,
    cx: &mut App,
) {
    let state = session.read(cx);
    let (video_id, playback) = (state.video_id(), state.playback.clone());
    let mut project = state.project().clone();
    if let Some(cropping) = &cropping {
        project = Arc::new(preview_copy(&project, video_id, cropping));
    }

    cx.set_global(CropMode(cropping));
    playback.update(cx, |playback, cx| {
        playback.set_project(project, video_id, window, cx);
    });
    session.update(cx, |_, cx| cx.notify());
}

/// The preview tells where it draws, which the size of the picture there depends on.
pub fn fit_into(session: &Entity<Session>, area: Size<Pixels>, window: &mut Window, cx: &mut App) {
    let Some(mut cropping) = current(session.read(cx), cx).cloned() else {
        return;
    };
    if cropping.area != area {
        cropping.area = area;
        set_mode(Some(cropping), session, window, cx);
    }
}

pub fn start(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let state = session.read(cx);
    if is_cropping(state, cx) {
        return;
    }
    let Some((start, duration, clip_id, draft)) = state.selected_clip().map(|placed| {
        let placement = placed.clip.placement.unwrap_or_default();
        (
            placed.start,
            placed.clip.duration,
            placed.clip.clip_id,
            placement,
        )
    }) else {
        return;
    };
    let unchanged = set_placement(state, clip_id, draft);
    if unchanged.locked_track(state.video()).is_some() {
        session.update(cx, |session, cx| session.apply(unchanged, window, cx));
        return;
    }

    let fills = filled(state, draft) == Some(draft);
    let playback = state.playback.clone();
    playback.update(cx, |playback, cx| {
        if playback.is_playing() {
            playback.toggle(window, cx);
        }
        if !(start..start + duration).contains(&playback.frame()) {
            playback.seek(start, window, cx);
        }
    });
    session.update(cx, |session, _| session.tab = RightTab::Properties);
    let video = session.read(cx).video();
    let area = size(px(video.width as f32), px(video.height as f32));
    let cropping = Cropping {
        clip_id,
        draft,
        fills,
        ratio: Ratio::Free,
        project: session.read(cx).project().clone(),
        area,
        drag: None,
    };
    set_mode(Some(cropping), session, window, cx);
}

fn change(
    session: &Entity<Session>,
    change: impl FnOnce(&mut Placement),
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(mut cropping) = current(session.read(cx), cx).cloned() {
        change(&mut cropping.draft);
        set_mode(Some(cropping), session, window, cx);
        return;
    }

    let state = session.read(cx);
    let Some(placed) = state.selected_clip() else {
        return;
    };
    let mut placement = placed.clip.placement.unwrap_or_default();
    let fills = filled(state, placement) == Some(placement);
    change(&mut placement);
    if fills {
        placement = filled(state, placement).unwrap_or(placement);
    }
    let operation = set_placement(state, placed.clip.clip_id, placement);
    session.update(cx, |session, cx| session.apply(operation, window, cx));
}

pub fn rotate(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let turn = |placement: &mut Placement| {
        placement.rotation_degrees = (placement.rotation_degrees + QUARTER) % FULL_TURN;
    };
    change(session, turn, window, cx);
}

pub fn mirror(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let flip = |placement: &mut Placement| placement.is_mirrored = !placement.is_mirrored;
    change(session, flip, window, cx);
}

pub fn finish(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let Some(cropping) = current(session.read(cx), cx).cloned() else {
        return;
    };
    let Some(before) = session
        .read(cx)
        .selected_clip()
        .map(|placed| placed.clip.placement.unwrap_or_default())
    else {
        return;
    };
    let mut placement = cropping.draft;
    placement.crop = placement.crop.filter(|crop| *crop != Crop::default());
    if cropping.fills {
        placement = filled(session.read(cx), placement).unwrap_or(Placement {
            scale_percent: before.scale_percent,
            center_x: before.center_x,
            center_y: before.center_y,
            ..placement
        });
    }

    set_mode(None, session, window, cx);
    if before != placement {
        let operation = set_placement(session.read(cx), cropping.clip_id, placement);
        session.update(cx, |session, cx| session.apply(operation, window, cx));
    }
}

pub fn cancel(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    set_mode(None, session, window, cx);
}

fn shape(session: &Session, ratio: Ratio, cx: &App) -> Option<f32> {
    let video = session.video();
    let placed = session.selected_clip()?;
    let media = session.project().media(placed.clip.media_id)?;
    let turns = current(session, cx).map_or(0, |cropping| cropping.draft.rotation_degrees);
    let is_sideways = (turns as f32 / QUARTER as f32).round() as i32 % 2 != 0;
    let mut wanted = match ratio {
        Ratio::Free => return None,
        Ratio::AsVideo => video.width as f32 / video.height as f32,
        Ratio::Tall => 9.0 / 16.0,
        Ratio::Portrait => 4.0 / 5.0,
        Ratio::Square => 1.0,
        Ratio::Wide => 16.0 / 9.0,
    };
    if is_sideways {
        wanted = 1.0 / wanted;
    }

    Some(wanted * media.height as f32 / media.width.max(1) as f32)
}

#[derive(Clone, Copy)]
struct Boxes {
    area: Bounds<Pixels>,
    picture: [Point<Pixels>; 4],
    kept: [Point<Pixels>; 4],
    is_mirrored: bool,
}

impl Boxes {
    fn find(session: &Session, area: Bounds<Pixels>, cx: &App) -> Option<Self> {
        let cropping = current(session, cx)?;
        let placed = session.selected_clip()?;
        let media = session.project().media(placed.clip.media_id)?;
        let frames_in = (session.playback.read(cx).frame() - placed.start)
            .clamp(0, (placed.clip.duration - 1).max(0));
        let source = (media.width, media.height);
        let clip = shown_whole(placed.clip, cropping.draft, source, area.size);
        let placement = clip.placement.unwrap_or_default();
        let corners = |crop| {
            clip_corners(
                &clip,
                &Placement { crop, ..placement },
                frames_in,
                session.video().frame_rate,
                source,
                f32::from(area.size.width) as u32,
                f32::from(area.size.height) as u32,
            )
            .map(|(x, y)| area.origin + point(px(x), px(y)))
        };

        Some(Self {
            area,
            picture: corners(None),
            kept: corners(cropping.draft.crop),
            is_mirrored: placement.is_mirrored,
        })
    }

    fn kept_at(&self, across: f32, down: f32) -> Point<Pixels> {
        let [first, right, _, bottom] = self.kept;

        first + (right - first) * across + (bottom - first) * down
    }

    fn handle_at(&self, (across, down): Handle) -> Point<Pixels> {
        self.kept_at((across + 1) as f32 / 2.0, (down + 1) as f32 / 2.0)
    }

    fn on_source(&self, at: Point<Pixels>) -> (i32, i32) {
        let [first, right, _, bottom] = self.picture;
        let share = |side| share_along(at - first, side);
        let across = share(right - first);
        let across = if self.is_mirrored {
            1.0 - across
        } else {
            across
        };

        (
            (across * THOUSAND).round() as i32,
            (share(bottom - first) * THOUSAND).round() as i32,
        )
    }

    fn grab(&self, at: Point<Pixels>) -> Option<Option<Handle>> {
        let reach = size(px(HANDLE_REACH * 2.0), px(HANDLE_REACH * 2.0));
        let handle = HANDLES
            .into_iter()
            .find(|handle| Bounds::centered_at(self.handle_at(*handle), reach).contains(&at));
        if let Some((across, down)) = handle {
            let across = if self.is_mirrored { -across } else { across };
            return Some(Some((across, down)));
        }

        let [first, right, _, bottom] = self.kept;
        let is_within = |side| (0.0..=1.0).contains(&share_along(at - first, side));
        (is_within(right - first) && is_within(bottom - first)).then_some(None)
    }
}

fn share_along(way: Point<Pixels>, side: Point<Pixels>) -> f32 {
    let (side_x, side_y) = (f32::from(side.x), f32::from(side.y));
    let along = f32::from(way.x) * side_x + f32::from(way.y) * side_y;

    along / (side_x * side_x + side_y * side_y).max(1.0)
}

pub fn overlay(
    session: &Entity<Session>,
    area: Bounds<Pixels>,
    preview: EntityId,
    cx: &App,
) -> Option<impl IntoElement> {
    let boxes = Boxes::find(session.read(cx), area, cx)?;
    let session = session.clone();

    Some(
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                paint(&boxes, window);

                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    cx.stop_propagation();
                    let Some(handle) = boxes.grab(event.position) else {
                        return;
                    };
                    let from = boxes.on_source(event.position);
                    update(cx, |cropping| {
                        cropping.drag = Some(Drag {
                            handle,
                            from,
                            crop: cropping.draft.crop.unwrap_or_default(),
                        });
                    });
                });

                let moved = session.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let Some(cropping) = current(moved.read(cx), cx) else {
                        return;
                    };
                    let Some(drag) = cropping.drag else {
                        return;
                    };
                    let shape = shape(moved.read(cx), cropping.ratio, cx);
                    let to = boxes.on_source(event.position);
                    let crop = match drag.handle {
                        Some(handle) => drag_crop(drag.crop, handle, to, shape),
                        None => moved_crop(drag.crop, (to.0 - drag.from.0, to.1 - drag.from.1)),
                    };
                    update(cx, |cropping| cropping.draft.crop = Some(crop));
                    cx.notify(preview);
                });

                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        update(cx, |cropping| cropping.drag = None);
                    }
                });
            },
        )
        .absolute()
        .inset_0(),
    )
}

fn update(cx: &mut App, change: impl FnOnce(&mut Cropping)) {
    if let Some(cropping) = &mut cx.default_global::<CropMode>().0 {
        change(cropping);
    }
}

fn paint(boxes: &Boxes, window: &mut Window) {
    // Filled even-odd, so the inner outline is a hole.
    let area = boxes.area;
    let mut outside = PathBuilder::fill();
    outside.add_polygon(
        &[
            area.origin,
            area.top_right(),
            area.bottom_right(),
            area.bottom_left(),
        ],
        true,
    );
    outside.add_polygon(&boxes.picture, true);
    if let Ok(outside) = outside.build() {
        window.paint_path(outside, theme::background());
    }

    let mut dim = PathBuilder::fill();
    dim.add_polygon(&boxes.picture, true);
    dim.add_polygon(&boxes.kept, true);
    if let Ok(dim) = dim.build() {
        window.paint_path(dim, theme::black().opacity(DIM));
    }

    let mut lines = PathBuilder::stroke(px(1.0));
    for third in [1.0 / 3.0, 2.0 / 3.0] {
        lines.move_to(boxes.kept_at(third, 0.0));
        lines.line_to(boxes.kept_at(third, 1.0));
        lines.move_to(boxes.kept_at(0.0, third));
        lines.line_to(boxes.kept_at(1.0, third));
    }
    if let Ok(lines) = lines.build() {
        window.paint_path(lines, theme::white().opacity(0.35));
    }
    let mut border = PathBuilder::stroke(px(1.0));
    border.add_polygon(&boxes.kept, true);
    if let Ok(border) = border.build() {
        window.paint_path(border, theme::white());
    }

    let mut handles = PathBuilder::stroke(px(HANDLE_WIDTH));
    let toward = |from: Point<Pixels>, to: Point<Pixels>, length: f32| {
        let way = to - from;
        let whole = f32::from(way.x).hypot(f32::from(way.y)).max(1.0);
        from + way * (length / whole)
    };
    for handle @ (across, down) in HANDLES {
        let at = boxes.handle_at(handle);
        if across != 0 && down != 0 {
            handles.move_to(toward(at, boxes.handle_at((0, down)), CORNER_LENGTH));
            handles.line_to(at);
            handles.line_to(toward(at, boxes.handle_at((across, 0)), CORNER_LENGTH));
        } else {
            let end = boxes.handle_at(if across == 0 { (1, down) } else { (across, 1) });
            handles.move_to(toward(at, end, -EDGE_LENGTH / 2.0));
            handles.line_to(toward(at, end, EDGE_LENGTH / 2.0));
        }
    }
    if let Ok(handles) = handles.build() {
        window.paint_path(handles, theme::white());
    }
}

pub struct CropPanel {
    session: Entity<Session>,
    focus: FocusHandle,
    was_cropping: bool,
    _changed: Subscription,
}

impl CropPanel {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _changed: cx.observe_in(&session, window, |panel, session, window, cx| {
                let has_mode = cx
                    .try_global::<CropMode>()
                    .is_some_and(|mode| mode.0.is_some());
                if has_mode && !is_cropping(session.read(cx), cx) {
                    cancel(&session, window, cx);
                }
                let is_cropping = is_cropping(session.read(cx), cx);
                if is_cropping && !panel.was_cropping {
                    window.focus(&panel.focus, cx);
                }
                panel.was_cropping = is_cropping;
                cx.notify();
            }),
            session,
            focus: cx.focus_handle(),
            was_cropping: false,
        }
    }

    fn tile(&self, ratio: Ratio, chosen: Ratio) -> Stateful<Div> {
        let (id, name, width, height) = match ratio {
            Ratio::Free => ("ratio-free", tr("Free", "Свободно"), 24.0, 20.0),
            Ratio::AsVideo => ("ratio-video", tr("As video", "Как в видео"), 28.0, 16.0),
            Ratio::Tall => ("ratio-9-16", "9:16", 14.0, 26.0),
            Ratio::Portrait => ("ratio-4-5", "4:5", 20.0, 25.0),
            Ratio::Square => ("ratio-1-1", "1:1", 21.0, 21.0),
            Ratio::Wide => ("ratio-16-9", "16:9", 28.0, 16.0),
        };
        let is_chosen = ratio == chosen;
        let session = self.session.clone();

        plain_button(id, name)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .aria_selected(is_chosen)
            .flex_1()
            .h(px(TILE_HEIGHT))
            .flex_col()
            .justify_center()
            .gap(px(6.0))
            .bg(theme::raised())
            .border_1()
            .border_color(if is_chosen {
                theme::white()
            } else {
                theme::raised()
            })
            .hover(|style| style.bg(theme::track()))
            .text_size(px(12.0))
            .text_color(if is_chosen {
                theme::text()
            } else {
                theme::muted()
            })
            .child(
                div().h(px(SHAPE_BOX_HEIGHT)).flex().items_center().child(
                    div()
                        .w(px(width))
                        .h(px(height))
                        .rounded(px(3.0))
                        .border(px(1.0))
                        .border_color(theme::muted()),
                ),
            )
            .child(name)
            .on_click(move |_, _, cx| {
                let shape = shape(session.read(cx), ratio, cx);
                update(cx, |cropping| {
                    cropping.ratio = ratio;
                    if let Some(shape) = shape {
                        cropping.draft.crop = Some(shaped_crop(shape));
                    }
                });
                session.update(cx, |_, cx| cx.notify());
            })
    }

    fn wide(
        &self,
        id: &'static str,
        icon_name: Option<&str>,
        label: &'static str,
    ) -> Stateful<Div> {
        button(id, label)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .flex_1()
            .h(px(36.0))
            .justify_center()
            .gap(px(8.0))
            .bg(theme::raised())
            .hover(|style| style.bg(theme::track()))
            .text_size(px(13.0))
            .children(icon_name.map(|name| icon(name, px(16.0), theme::text())))
            .child(label)
    }
}

impl Render for CropPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let Some((chosen, turns)) =
            current(session, cx).map(|cropping| (cropping.ratio, cropping.draft.rotation_degrees))
        else {
            return div();
        };
        let quarters = (turns as f32 / QUARTER as f32).round() as i32 * QUARTER;
        let tilt = turns - quarters;
        let range = (2 * STRAIGHTEN_LIMIT) as f32;
        let session = self.session.clone();
        let straighten = Slider::new(
            "straighten",
            tr("Straighten", "Выровнять"),
            (tilt + STRAIGHTEN_LIMIT) as f32 / range,
            move |position, _: SlidePhase, window, cx| {
                let tilt = (position * range).round() as i32 - STRAIGHTEN_LIMIT;
                let set = |placement: &mut Placement| placement.rotation_degrees = quarters + tilt;
                change(&session, set, window, cx);
            },
        )
        .centered();

        let act = |act: fn(&Entity<Session>, &mut Window, &mut App)| {
            let session = self.session.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| act(&session, window, cx)
        };
        let reset = act(|session, window, cx| {
            update(cx, |cropping| cropping.ratio = Ratio::Free);
            let as_shot = |placement: &mut Placement| {
                placement.crop = None;
                placement.rotation_degrees = 0;
                placement.is_mirrored = false;
            };
            change(session, as_shot, window, cx);
        });

        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && panel.focus.is_focused(window) {
                    finish(&panel.session, window, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .px(px(24.0))
            .gap(px(12.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Crop the picture", "Обрезать кадр")),
            )
            .children(RATIOS.map(|row| {
                div()
                    .flex()
                    .gap(px(12.0))
                    .children(row.map(|ratio| self.tile(ratio, chosen)))
            }))
            .child(
                div()
                    .mt(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .text_size(px(13.0))
                    .child(tr("Straighten", "Выровнять"))
                    .child(div().text_color(theme::muted()).child(format!("{tilt}°")))
                    .child(div().flex_1().child(straighten)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.0))
                    .child(
                        self.wide("crop-rotate", Some("rotate"), tr("Rotate", "Повернуть"))
                            .on_click(act(rotate)),
                    )
                    .child(
                        self.wide("crop-mirror", Some("mirror"), tr("Mirror", "Отразить"))
                            .on_click(act(mirror)),
                    ),
            )
            .child(
                div()
                    .mt(px(20.0))
                    .flex()
                    .gap(px(12.0))
                    .child(
                        self.wide("crop-reset", None, tr("Reset", "Сбросить"))
                            .on_click(reset),
                    )
                    .child(
                        primary_button("crop-done", tr("Done", "Готово"))
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.prevent_default();
                            })
                            .flex_1()
                            .h(px(36.0))
                            .on_click(act(finish)),
                    ),
            )
    }
}
