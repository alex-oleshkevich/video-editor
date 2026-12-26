use editor_core::{CaptionId, MediaKind, Operation, Overlay, Title, TrackKind, VideoId};
use editor_engine::{PlayerFailure, TitleRuler, caption_layer, overlay_corners};
use gpui::{
    Bounds, Context, Corners, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point,
    Render, SharedString, Size, Styled, Subscription, WeakEntity, Window, canvas, div, point, px,
    size,
};
use gpui_component::menu::ContextMenuExt;

mod in_place;

use super::compare::Compare;
use super::crop;
use super::menus;
use super::platform_view;
use crate::files;
use crate::language::{Language, tr};
use crate::parts::icon;
use crate::playback::Playback;
use crate::session::{CaptionSelection, Session};
use crate::theme;

const TOP_MARGIN: Pixels = px(28.0);
const BOTTOM_MARGIN: Pixels = px(26.0);
const SIDE_MARGIN: Pixels = px(24.0);
pub(super) const CORNER_RADIUS: Pixels = px(10.0);
const HINT_WIDTH: f32 = 240.0;
const FRAME_PADDING: Pixels = px(6.0);
const HANDLE_SIZE: Pixels = px(8.0);
const HANDLE_REACH: Pixels = px(10.0);
const MIN_TITLE_SCALE: f32 = 20.0;
const MIN_OVERLAY_SCALE: f32 = 10.0;
const MAX_SCALE: f32 = 400.0;
/// The middle of the frame, in thousandths, and how close a thing must come to stick to it.
const MIDDLE: i32 = 500;
const MIDDLE_REACH: i32 = 12;

/// What can be picked up on the picture. An overlay comes with the size of its source and how far into it the playhead is.
#[derive(Clone)]
enum Item {
    Title(Title),
    Overlay(Overlay, (u32, u32), i64),
}

impl Item {
    fn center(&self) -> (i32, i32) {
        match self {
            Self::Title(title) => (title.center_x, title.center_y),
            Self::Overlay(overlay, ..) => (overlay.center_x, overlay.center_y),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Title(title), Self::Title(other)) => title.title_id == other.title_id,
            (Self::Overlay(overlay, ..), Self::Overlay(other, ..)) => {
                overlay.overlay_id == other.overlay_id
            }
            _ => false,
        }
    }

    fn moved_to(mut self, (x, y): (i32, i32)) -> Self {
        match &mut self {
            Self::Title(title) => (title.center_x, title.center_y) = (x, y),
            Self::Overlay(overlay, ..) => (overlay.center_x, overlay.center_y) = (x, y),
        }
        self
    }

    fn resized(mut self, by: f32) -> Self {
        let resize = |percent: &mut u32, smallest: f32| {
            *percent = (*percent as f32 * by).clamp(smallest, MAX_SCALE).round() as u32;
        };
        match &mut self {
            Self::Title(title) => resize(&mut title.scale_percent, MIN_TITLE_SCALE),
            Self::Overlay(overlay, ..) => resize(&mut overlay.scale_percent, MIN_OVERLAY_SCALE),
        }
        self
    }

    fn update(self, video_id: VideoId) -> Operation {
        match self {
            Self::Title(title) => Operation::UpdateTitle { video_id, title },
            Self::Overlay(overlay, ..) => Operation::UpdateOverlay { video_id, overlay },
        }
    }
}

struct Drag {
    item: Item,
    from: Point<Pixels>,
    is_resize: bool,
    has_started: bool,
}

/// The picture in the middle. It redraws on every video frame, so nothing else lives here.
pub struct PreviewView {
    session: Entity<Session>,
    playback: Entity<Playback>,
    ruler: TitleRuler,
    /// Where the picture is in the window.
    place: Bounds<Pixels>,
    /// Where the preview itself starts.
    origin: Point<Pixels>,
    drag: Option<Drag>,
    editing: Option<in_place::InPlace>,
    pub(super) compare: Compare,
    _changed: [Subscription; 2],
}

impl PreviewView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&playback, |_, _, cx| cx.notify()),
            ],
            session,
            playback,
            ruler: TitleRuler::default(),
            place: Bounds::default(),
            origin: Point::default(),
            drag: None,
            editing: None,
            compare: Compare::default(),
        }
    }

    /// The corners of the frame around an item, from the top left, clockwise. An overlay turns.
    fn item_corners(&mut self, item: &Item) -> [Point<Pixels>; 4] {
        let (width, height) = self.place_in_pixels();
        match item {
            Item::Title(title) => {
                let bounds = self.ruler.bounds(title, width, height);
                let bounds = self.in_window(bounds.x, bounds.y, bounds.width, bounds.height);
                corners(bounds.dilate(FRAME_PADDING))
            }
            Item::Overlay(overlay, source, frames_in) => {
                overlay_corners(overlay, *frames_in, *source, width, height)
                    .map(|(x, y)| self.place.origin + point(px(x), px(y)))
            }
        }
    }

    /// The upright box that holds the frame.
    fn item_box(&mut self, item: &Item) -> Bounds<Pixels> {
        let [first, rest @ ..] = self.item_corners(item);
        let (from, to) = rest.iter().fold((first, first), |(from, to), corner| {
            (
                point(from.x.min(corner.x), from.y.min(corner.y)),
                point(to.x.max(corner.x), to.y.max(corner.y)),
            )
        });

        Bounds::from_corners(from, to)
    }

    /// The caption on screen and its box.
    fn caption_box(&mut self, cx: &Context<Self>) -> Option<(CaptionId, Bounds<Pixels>)> {
        let frame = self.playback.read(cx).frame();
        let video = self.session.read(cx).video();
        let caption_id = video.caption_at(frame)?.caption_id;
        let layer = caption_layer(video, frame)?;
        let (width, height) = self.place_in_pixels();
        let bounds = self.ruler.caption_bounds(&layer, width, height);

        Some((
            caption_id,
            self.in_window(bounds.x, bounds.y, bounds.width, bounds.height),
        ))
    }

    fn place_in_pixels(&self) -> (u32, u32) {
        let side = |length: Pixels| f32::from(length).max(1.0) as u32;
        (side(self.place.size.width), side(self.place.size.height))
    }

    fn in_window(&self, x: i32, y: i32, width: u32, height: u32) -> Bounds<Pixels> {
        Bounds::new(
            self.place.origin + point(px(x as f32), px(y as f32)),
            size(px(width as f32), px(height as f32)),
        )
    }

    /// From the bottom one to the top one.
    fn items_on_screen(&self, cx: &Context<Self>) -> Vec<Item> {
        let frame = self.playback.read(cx).frame();
        let session = self.session.read(cx);
        let video = session.video();
        let is_on = |start: i64, duration: i64| (start..start + duration).contains(&frame);

        let overlays = video
            .overlays
            .iter()
            .filter(|_| !video.tracks.overlays.is_hidden)
            .filter(|overlay| is_on(overlay.start, overlay.duration))
            .filter_map(|overlay| {
                let media = session.project().media(overlay.media_id)?;
                (media.kind != MediaKind::Audio).then(|| {
                    let size = (media.width, media.height);
                    Item::Overlay(overlay.clone(), size, frame - overlay.start)
                })
            });
        let titles = video
            .titles_by_track()
            .into_iter()
            .filter(|title| !video.tracks.get(TrackKind::Text, title.track).is_hidden)
            .filter(|title| is_on(title.start, title.duration))
            .map(|title| Item::Title(title.clone()));

        overlays.chain(titles).collect()
    }

    fn selected(&self, cx: &Context<Self>) -> Option<Item> {
        let session = self.session.read(cx);
        let title = session.selected_title().cloned().map(Item::Title);
        // Only its identity is used, so the size of the source is not looked up.
        let overlay = session
            .selected_overlay()
            .map(|overlay| Item::Overlay(overlay.clone(), (0, 0), 0));

        title.or(overlay)
    }

    fn selected_caption_box(&mut self, cx: &Context<Self>) -> Option<Bounds<Pixels>> {
        let Some(CaptionSelection::Phrase(selected)) = self.session.read(cx).selected_captions()
        else {
            return None;
        };

        let (caption_id, bounds) = self.caption_box(cx)?;
        (caption_id == selected).then(|| bounds.dilate(FRAME_PADDING))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() && self.press_in_text(event, window, cx) {
            return;
        }
        let selected = self.selected(cx);
        let items = self.items_on_screen(cx);

        let hit = items.into_iter().rev().find_map(|item| {
            let bounds = self.item_box(&item);
            let is_resize = selected
                .as_ref()
                .is_some_and(|selected| selected.is_same(&item))
                && self.item_corners(&item).into_iter().any(|corner| {
                    Bounds::centered_at(corner, size(HANDLE_REACH * 2.0, HANDLE_REACH * 2.0))
                        .contains(&event.position)
                });
            (is_resize || bounds.contains(&event.position)).then_some((item, is_resize))
        });

        match hit {
            Some((item, is_resize)) => {
                if event.click_count == 2
                    && let Item::Title(title) = &item
                {
                    let target = in_place::Target::Title(title.title_id);
                    window.prevent_default();
                    self.start_editing(target, Some(event.position), window, cx);
                    return;
                }
                self.session.update(cx, |session, cx| match &item {
                    Item::Title(title) => session.select_title(title.title_id, cx),
                    Item::Overlay(overlay, ..) => session.select_overlay(overlay.overlay_id, cx),
                });
                self.drag = Some(Drag {
                    item,
                    from: event.position,
                    is_resize,
                    has_started: false,
                });
                cx.notify();
            }
            None => {
                let caption = self
                    .caption_box(cx)
                    .filter(|(_, bounds)| bounds.dilate(FRAME_PADDING).contains(&event.position));
                let has_selection =
                    selected.is_some() || self.session.read(cx).selected_captions().is_some();
                self.session.update(cx, |session, cx| match caption {
                    Some((caption_id, _)) => {
                        session.select_captions(CaptionSelection::Phrase(caption_id), cx);
                    }
                    None if has_selection => session.select(None, cx),
                    None => {}
                });
                if event.click_count == 2
                    && let Some((caption_id, _)) = caption
                {
                    let target = in_place::Target::Caption(caption_id);
                    window.prevent_default();
                    self.start_editing(target, Some(event.position), window, cx);
                }
            }
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.place;
        if self.compare.is_splitting {
            self.compare.move_to(event.position.x, place);
            cx.notify();
            return;
        }
        if self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.is_selecting)
        {
            self.drag_in_text(event.position, cx);
            return;
        }
        let Some(drag) = &mut self.drag else {
            return;
        };

        let (center_x, center_y) = drag.item.center();
        let item = if drag.is_resize {
            let center = place.origin
                + point(
                    place.size.width * (center_x as f32 / 1000.0),
                    place.size.height * (center_y as f32 / 1000.0),
                );
            let grown =
                (event.position - center).magnitude() / (drag.from - center).magnitude().max(1.0);
            drag.item.clone().resized(grown as f32)
        } else {
            let moved = event.position - drag.from;
            let thousandths = |length: Pixels, side: Pixels| (length / side * 1000.0) as i32;
            drag.item.clone().moved_to((
                near_middle(center_x + thousandths(moved.x, place.size.width)),
                near_middle(center_y + thousandths(moved.y, place.size.height)),
            ))
        };

        let is_first = !drag.has_started;
        drag.has_started = true;
        self.session.update(cx, |session, cx| {
            let operation = item.update(session.video_id());
            if is_first {
                session.apply(operation, window, cx);
            } else {
                session.apply_drag(operation, window, cx);
            }
        });
    }
}

fn near_middle(center: i32) -> i32 {
    if (center - MIDDLE).abs() <= MIDDLE_REACH {
        MIDDLE
    } else {
        center.clamp(0, 1000)
    }
}

fn corners(bounds: Bounds<Pixels>) -> [Point<Pixels>; 4] {
    [
        bounds.origin,
        bounds.top_right(),
        bounds.bottom_right(),
        bounds.bottom_left(),
    ]
}

fn paint_item_frame(
    place: Bounds<Pixels>,
    frame: [Point<Pixels>; 4],
    (is_at_middle_x, is_at_middle_y): (bool, bool),
    window: &mut Window,
) {
    let line = |origin, size| gpui::fill(Bounds::new(origin, size), theme::accent());
    if is_at_middle_x {
        let top = point(place.center().x, place.top());
        window.paint_quad(line(top, size(px(1.0), place.size.height)));
    }
    if is_at_middle_y {
        let left = point(place.left(), place.center().y);
        window.paint_quad(line(left, size(place.size.width, px(1.0))));
    }

    let mut border = PathBuilder::stroke(px(1.0));
    border.add_polygon(&frame, true);
    if let Ok(border) = border.build() {
        window.paint_path(border, theme::white());
    }
    for corner in frame {
        let handle = Bounds::centered_at(corner, size(HANDLE_SIZE, HANDLE_SIZE));
        window.paint_quad(gpui::fill(handle, theme::white()).corner_radii(px(2.0)));
    }
}

/// While a button is down the mouse belongs to the dragged thing, also outside of the picture.
fn follow_mouse(preview: &WeakEntity<PreviewView>, window: &mut Window) {
    let moving = preview.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.capture() {
            let _ = moving.update(cx, |preview, cx| preview.mouse_move(event, window, cx));
        }
    });

    let releasing = preview.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase.capture() {
            let _ = releasing.update(cx, |preview, cx| {
                preview.drag = None;
                preview.compare.is_splitting = false;
                cx.notify();
            });
        }
    });
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let before = session.compare.clone().map(|project| {
            let folder = session.folder().to_owned();
            (folder, project, session.video_id())
        });
        let compare_parts = match before {
            Some(before) => {
                let frame = self.playback.read(cx).frame();
                let place = self.place;
                self.compare.render_before(before, frame, place, window, cx);
                self.compare.parts(place, self.origin, cx)
            }
            None => {
                self.compare = Compare::default();
                Vec::new()
            }
        };
        let paint_before = (!compare_parts.is_empty()).then(|| self.compare.painter());
        let is_selecting = self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.is_selecting);
        let is_dragging = self.drag.is_some() || self.compare.is_splitting || is_selecting;
        let marks = self.marks(cx);
        let hidden_input = self.hidden_input(cx);
        let selected = self.selected(cx).and_then(|selected| {
            self.items_on_screen(cx)
                .into_iter()
                .find(|item| item.is_same(&selected))
        });
        let item_frame = selected.filter(|_| marks.is_none()).map(|item| {
            let is_moved = self.drag.as_ref().is_some_and(|drag| !drag.is_resize);
            let (x, y) = item.center();
            let guides = (is_moved && x == MIDDLE, is_moved && y == MIDDLE);
            (self.item_corners(&item), guides)
        });
        let caption_frame = self.selected_caption_box(cx).filter(|_| marks.is_none());
        let preview = cx.weak_entity();
        let measured = cx.weak_entity();

        let session = self.session.read(cx);
        let video = session.video();
        let video_size = size(px(video.width as f32), px(video.height as f32));
        let is_empty = video.clips.is_empty();
        let is_cropping = crop::is_cropping(session, cx);
        let interface = platform_view::shown_rules(video.platform, cx).filter(|_| !is_cropping);

        let playback = self.playback.read(cx);
        let picture = playback
            .picture()
            .filter(|_| !is_empty && playback.failure.is_none());
        let has_failed = playback.failure.is_some();
        let copying = session.importing().filter(|_| is_empty).cloned();
        let broken_file = match playback.failure {
            Some(PlayerFailure::Frame(frame)) => video
                .clip_at(frame)
                .and_then(|placed| session.project().media(placed.clip.media_id))
                .map(files::source_name),
            _ => None,
        };
        let missing = playback
            .missing_overlay
            .filter(|_| !is_empty && !has_failed)
            .and_then(|media_id| session.project().media(media_id))
            .map(|media| missing_text(&files::source_name(media)));
        let playback = self.playback.clone();

        let hint = if has_failed {
            Some(failure_text(broken_file).into_any_element())
        } else if let Some((name, percent)) = copying {
            Some(copying_text(name, percent).into_any_element())
        } else if is_empty {
            Some(tr("Drop videos here", "Перетащите сюда видео").into_any_element())
        } else {
            None
        };

        let crop_frame = crop::overlay(&self.session, self.place, cx.entity_id(), cx);
        let session = self.session.clone();
        let cropped = self.session.clone();

        div()
            .size_full()
            .relative()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|preview, _, _, cx| {
                    preview.drag = None;
                    preview.compare.is_splitting = false;
                    if let Some(editing) = &mut preview.editing {
                        editing.is_selecting = false;
                    }
                    cx.notify();
                }),
            )
            // The menu is about what is under the pointer.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|preview, event, window, cx| {
                    preview.mouse_down(event, window, cx);
                    preview.drag = None;
                    preview.compare.is_splitting = false;
                }),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // The crop screen shows the whole picture, in all the room there is.
                        let shape = if is_cropping { bounds.size } else { video_size };
                        let place = fit(bounds, shape);
                        let scale = window.scale_factor();
                        let pixels = |length: Pixels| (f32::from(length) * scale).round() as u32;
                        let target = (pixels(place.size.width), pixels(place.size.height));

                        // A notify during painting is lost, and the frames would stay behind.
                        window.defer(cx, move |window, cx| {
                            let _ = measured.update(cx, |preview, cx| {
                                preview.origin = bounds.origin;
                                if preview.place != place {
                                    preview.place = place;
                                    cx.notify();
                                }
                            });
                            playback.update(cx, |playback, cx| {
                                playback.set_size(target, window, cx);
                            });
                            crop::fit_into(&cropped, place.size, window, cx);
                        });
                        place
                    },
                    move |bounds, place, window, _| {
                        let corners = Corners::all(CORNER_RADIUS);
                        window.paint_quad(
                            gpui::fill(place, theme::surface()).corner_radii(CORNER_RADIUS),
                        );
                        if let Some(picture) = picture
                            && let Err(error) =
                                window.paint_image(place, place, corners, picture, 0, false)
                        {
                            tracing::warn!(%error, "cannot draw the picture");
                        }
                        if let Some(paint_before) = paint_before {
                            paint_before(place, window);
                        }
                        if let Some(rules) = interface {
                            platform_view::paint_interface(place, rules, window);
                        }
                        if let Some((frame, guides)) = item_frame {
                            let mask = Some(gpui::ContentMask { bounds });
                            window.with_content_mask(mask, |window| {
                                paint_item_frame(place, frame, guides, window);
                            });
                        }
                        if let Some(frame) = caption_frame {
                            let border = gpui::BorderStyle::Solid;
                            window.paint_quad(gpui::outline(frame, theme::white(), border));
                        }
                        if let Some(marks) = marks {
                            marks.paint(window);
                        }
                        if is_dragging {
                            follow_mouse(&preview, window);
                        }
                    },
                )
                .size_full(),
            )
            .children(compare_parts)
            .children(crop_frame)
            .children(hidden_input)
            .children(hint.map(|hint| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0))
                    .text_color(theme::muted())
                    .child(div().max_w(px(HINT_WIDTH)).text_center().child(hint))
            }))
            .children(missing.map(|missing| {
                div()
                    .absolute()
                    .bottom(px(4.0))
                    .left_0()
                    .w_full()
                    .px(SIDE_MARGIN)
                    .flex()
                    .justify_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .child(icon("warning", px(16.0), theme::text()))
                    .child(div().min_w_0().truncate().child(missing))
            }))
            .context_menu(move |menu, _, cx| menus::on_preview(menu, &session, cx))
    }
}

fn copying_text(name: SharedString, percent: u64) -> Div {
    div()
        .w(px(HINT_WIDTH))
        .max_w_full()
        .flex()
        .flex_col()
        .items_center()
        .child(tr("Copying the video", "Копируется видео"))
        .child(div().max_w_full().truncate().child(name))
        .child(format!("{percent} %"))
}

fn failure_text(broken_file: Option<String>) -> SharedString {
    match (broken_file, Language::current()) {
        (None, _) => tr(
            "Cannot draw the picture",
            "Не получается нарисовать картинку",
        )
        .into(),
        (Some(name), Language::English) => format!(
            "Could not open “{name}”. Put it back into the project folder or delete the clip"
        )
        .into(),
        (Some(name), Language::Russian) => {
            format!("Не удалось открыть «{name}». Верните файл в папку проекта или удалите клип")
                .into()
        }
    }
}

fn missing_text(name: &str) -> SharedString {
    match Language::current() {
        Language::English => format!("Left out, could not open “{name}”").into(),
        Language::Russian => format!("Не показано: не удалось открыть «{name}»").into(),
    }
}

fn fit(area: Bounds<Pixels>, video: Size<Pixels>) -> Bounds<Pixels> {
    let room = size(
        area.size.width - SIDE_MARGIN * 2.0,
        area.size.height - TOP_MARGIN - BOTTOM_MARGIN,
    );
    let scale = (room.width / video.width).min(room.height / video.height);
    let fitted = size(video.width * scale, video.height * scale);
    let origin = point(
        area.left() + (area.size.width - fitted.width) / 2.0,
        area.top() + TOP_MARGIN + (room.height - fitted.height) / 2.0,
    );

    Bounds::new(origin, fitted)
}
