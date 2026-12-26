use std::rc::Rc;
use std::sync::Arc;

use editor_core::{Media, MediaKind};
use gpui::{
    AnyElement, App, ClickEvent, Decorations, Div, ElementId, Empty, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ObjectFit, ParentElement, Pixels, RenderImage,
    RenderOnce, SharedString, Size, Stateful, StatefulInteractiveElement, Styled, StyledImage, Svg,
    Window,
    accesskit::{Role, Toggled},
    div, img,
    prelude::*,
    px, size, svg,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{TitleBar, window_paddings};

use crate::app::close_window;
use crate::editor::TITLE_HEIGHT;
use crate::language::tr;
use crate::theme;

pub const BUTTON_SIZE: Pixels = px(32.0);
const QUIET_PADDING: f32 = 6.0;
const ICON_SIZE: Pixels = px(20.0);
const CLOSE_WIDTH: Pixels = px(40.0);
const KNOB_SIZE: f32 = 12.0;
const SLIDER_HEIGHT: Pixels = px(28.0);
const SLIDER_STEP: f32 = 0.05;
pub const TILE_WIDTH: f32 = 126.0;
pub const TILE_HEIGHT: f32 = 96.0;

pub fn icon(name: &str, size: Pixels, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(size)
        .flex_none()
        .text_color(color)
}

pub fn window_room(window: &Window) -> Size<Pixels> {
    let shadow = window_paddings(window);
    let viewport = window.viewport_size();

    size(
        viewport.width - shadow.left - shadow.right,
        viewport.height - shadow.top - shadow.bottom,
    )
}

/// Whether what a view shows differs from the last time, so that it redraws only then.
pub fn is_news<T: PartialEq>(last: &mut Option<T>, now: T) -> bool {
    let news = last.as_ref() != Some(&now);
    *last = Some(now);

    news
}

pub fn window_bar() -> WindowBar {
    WindowBar::default()
}

#[derive(Default, IntoElement)]
pub struct WindowBar {
    children: Vec<AnyElement>,
}

impl ParentElement for WindowBar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for WindowBar {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let needs_close =
            cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Server);
        let mut bar = TitleBar::new()
            .h(TITLE_HEIGHT)
            .bg(theme::background())
            .text_color(theme::text())
            .border_b_0()
            .on_close_window(|_, window, cx| close_window(window, cx))
            .when(needs_close, |bar| bar.pr(CLOSE_WIDTH));
        bar.extend(self.children);

        div()
            .relative()
            .flex_none()
            .child(bar)
            .when(needs_close, |frame| {
                let close = icon_button(
                    "close-window",
                    "close",
                    tr("Close window", "Закрыть окно"),
                    theme::text(),
                )
                .on_click(|_, window, cx| close_window(window, cx));

                frame.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(CLOSE_WIDTH)
                        .h(TITLE_HEIGHT)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(close),
                )
            })
    }
}

pub fn window_bar_group() -> Div {
    div()
        .flex()
        .items_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub fn icon_button(
    id: impl Into<ElementId>,
    name: &str,
    label: &'static str,
    color: Hsla,
) -> Stateful<Div> {
    button(id, label)
        .size(BUTTON_SIZE)
        .justify_center()
        .child(icon(name, ICON_SIZE, color))
}

/// A button with the usual hover: the caller adds the size and the content.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain_button(id, label).hover(|style| style.bg(theme::raised()))
}

/// For a caller with a hover of its own: an element takes one hover style only.
pub fn plain_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(8.0))
        .cursor_pointer()
        .focus_visible(|style| style.border_1().border_color(theme::accent()))
}

pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();

    plain_button(id, label.clone())
        .h(BUTTON_SIZE)
        .px(px(16.0))
        .justify_center()
        .bg(theme::white())
        .hover(|style| style.bg(theme::white().opacity(0.9)))
        .text_color(theme::black())
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

pub fn quiet_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();

    plain_button(id, label.clone())
        .h(BUTTON_SIZE)
        .px(px(QUIET_PADDING))
        .mx(px(-QUIET_PADDING))
        .hover(|style| style.opacity(0.8))
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_on: bool,
) -> Stateful<Div> {
    let (track, knob, knob_left) = if is_on {
        (theme::text(), theme::background(), 18.0)
    } else {
        (theme::track(), theme::text(), 2.0)
    };

    plain_button(id, label)
        .role(Role::Switch)
        .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
        .relative()
        .w(px(36.0))
        .h(px(20.0))
        .rounded(px(10.0))
        .bg(track)
        .hover(|style| style.opacity(0.9))
        .child(
            div()
                .absolute()
                .left(px(knob_left))
                .top(px(2.0))
                .size(px(16.0))
                .rounded(px(8.0))
                .bg(knob),
        )
}

type OnChoose = Rc<dyn Fn(usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Segmented {
    id: &'static str,
    options: Vec<SharedString>,
    selected: usize,
    on_choose: OnChoose,
}

impl Segmented {
    pub fn new(
        id: &'static str,
        options: impl IntoIterator<Item = impl Into<SharedString>>,
        selected: usize,
        on_choose: impl Fn(usize, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id,
            options: options.into_iter().map(Into::into).collect(),
            selected,
            on_choose: Rc::new(on_choose),
        }
    }
}

impl RenderOnce for Segmented {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let options = self.options.into_iter().enumerate().map(|(index, label)| {
            let is_selected = index == self.selected;
            let on_choose = self.on_choose.clone();

            let hover = if is_selected {
                theme::track()
            } else {
                theme::raised()
            };

            plain_button((self.id, index), label.clone())
                .aria_selected(is_selected)
                .flex_1()
                .h_full()
                .justify_center()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_selected {
                    theme::text()
                } else {
                    theme::muted()
                })
                .hover(move |style| style.bg(hover))
                .when(is_selected, |option| option.bg(theme::track()))
                .on_click(move |_, window, cx| on_choose(index, window, cx))
                .child(label)
        });

        div()
            .id(self.id)
            .role(Role::Group)
            .flex()
            .h(BUTTON_SIZE)
            .rounded(px(8.0))
            .bg(theme::raised())
            .children(options)
    }
}

type OnSlide = Rc<dyn Fn(f32, SlidePhase, &mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlidePhase {
    Start,
    Move,
}

#[derive(Clone)]
struct SliderDrag(ElementId);

/// The value is from 0 to 1.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    label: &'static str,
    value: f32,
    is_centered: bool,
    on_slide: OnSlide,
}

impl Slider {
    pub fn new(
        id: impl Into<ElementId>,
        label: &'static str,
        value: f32,
        on_slide: impl Fn(f32, SlidePhase, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            label,
            value: value.clamp(0.0, 1.0),
            is_centered: false,
            on_slide: Rc::new(on_slide),
        }
    }

    /// The filled part grows from the middle, for values that can go both ways.
    pub fn centered(mut self) -> Self {
        self.is_centered = true;
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| {
            (gpui::Bounds::default(), cx.focus_handle().tab_stop(true))
        });
        let focus = state.read(cx).1.clone();
        let value = self.value;
        let is_centered = self.is_centered;
        let position_to_value = |x: Pixels, bounds: gpui::Bounds<Pixels>| {
            let room = f32::from(bounds.size.width) - KNOB_SIZE;
            ((f32::from(x - bounds.left()) - KNOB_SIZE / 2.0) / room).clamp(0.0, 1.0)
        };

        let on_down = self.on_slide.clone();
        let on_move = self.on_slide.clone();
        let on_key = self.on_slide;
        let drag = SliderDrag(self.id.clone());
        let drag_id = self.id.clone();

        div()
            .id(self.id)
            .key_context("Slider")
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_numeric_value(f64::from(value))
            .tab_index(0)
            .track_focus(&focus)
            .relative()
            .w_full()
            .h(SLIDER_HEIGHT)
            .rounded(px(6.0))
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme::accent()))
            .on_mouse_down(MouseButton::Left, {
                let state = state.clone();
                move |event, window, cx| {
                    window.focus(&focus, cx);
                    let value = position_to_value(event.position.x, state.read(cx).0);
                    on_down(value, SlidePhase::Start, window, cx);
                    cx.stop_propagation();
                }
            })
            .on_drag(drag, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move::<SliderDrag>(move |event, window, cx| {
                if event.drag(cx).0 == drag_id {
                    let value = position_to_value(event.event.position.x, event.bounds);
                    on_move(value, SlidePhase::Move, window, cx);
                }
            })
            .on_key_down(move |event, window, cx| {
                let step = match event.keystroke.key.as_str() {
                    "left" | "down" => -SLIDER_STEP,
                    "right" | "up" => SLIDER_STEP,
                    _ => return,
                };
                on_key(
                    (value + step).clamp(0.0, 1.0),
                    SlidePhase::Start,
                    window,
                    cx,
                );
                cx.stop_propagation();
            })
            .child(
                gpui::canvas(
                    move |new_bounds, _, cx| state.update(cx, |state, _| state.0 = new_bounds),
                    move |bounds, (), window, _| paint_slider(bounds, value, is_centered, window),
                )
                .size_full(),
            )
    }
}

fn paint_slider(bounds: gpui::Bounds<Pixels>, value: f32, is_centered: bool, window: &mut Window) {
    let middle = bounds.center().y;
    let knob_left = bounds.left() + (bounds.size.width - px(KNOB_SIZE)) * value;
    let knob_center = knob_left + px(KNOB_SIZE / 2.0);
    let track = |from: Pixels, to: Pixels| {
        gpui::Bounds::from_corners(
            gpui::point(from.min(to), middle - px(1.0)),
            gpui::point(from.max(to), middle + px(1.0)),
        )
    };
    let filled_from = if is_centered {
        bounds.center().x
    } else {
        bounds.left()
    };

    window.paint_quad(
        gpui::fill(track(bounds.left(), bounds.right()), theme::track()).corner_radii(px(1.0)),
    );
    window.paint_quad(
        gpui::fill(track(filled_from, knob_center), theme::muted()).corner_radii(px(1.0)),
    );
    window.paint_quad(
        gpui::fill(
            gpui::Bounds::new(
                gpui::point(knob_left, middle - px(KNOB_SIZE / 2.0)),
                gpui::size(px(KNOB_SIZE), px(KNOB_SIZE)),
            ),
            theme::text(),
        )
        .corner_radii(px(KNOB_SIZE / 2.0)),
    );
}

pub fn popover_surface() -> Div {
    div()
        .occlude()
        .rounded(px(16.0))
        .border_1()
        .border_color(theme::line())
        .bg(theme::surface())
}

/// Covers the window behind a dialog. A click on it closes the dialog.
pub fn dialog_shade(
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    dialog: AnyElement,
) -> Stateful<Div> {
    div()
        .id("dialog-shade")
        .absolute()
        .top(TITLE_HEIGHT)
        .bottom_0()
        .left_0()
        .right_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::shade())
        .on_click(on_close)
        .child(
            div()
                .id("dialog")
                .role(Role::Dialog)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(dialog),
        )
}

/// The box of one line of text in the settings.
pub fn field() -> Div {
    div()
        .h(px(48.0))
        .px(px(16.0))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(12.0))
        .bg(theme::raised())
        .text_size(px(15.0))
}

/// A full width button of a panel.
pub fn wide_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain_button(id, label)
        .w_full()
        .h(px(40.0))
        .justify_center()
        .gap(px(8.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
}

pub fn media_tile_content(media: &Media, picture: Option<Arc<RenderImage>>) -> Vec<AnyElement> {
    let mut content = Vec::new();
    content.extend(picture.map(|picture| {
        img(picture)
            .size_full()
            .rounded(px(8.0))
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    }));

    if media.kind == MediaKind::Audio {
        let label = div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .px(px(8.0))
            .text_size(px(12.0))
            .line_height(px(16.0))
            .child(icon("sound", px(20.0), theme::text()))
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .child(media.name.clone()),
            );
        content.push(label.into_any_element());
    }
    if media.kind == MediaKind::Video {
        let micros = media.time_base.ticks_to_micros(media.duration);
        content.push(length_badge(micros).into_any_element());
    }

    content
}

pub fn length_badge(micros: i64) -> Div {
    div()
        .absolute()
        .right(px(4.0))
        .bottom(px(4.0))
        .px(px(4.0))
        .rounded(px(4.0))
        .bg(theme::shade())
        .text_size(px(12.0))
        .line_height(px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::white())
        .child(clock_text(micros / 1_000_000))
}

/// `0:07`, or `1:02:07` for a long video.
pub fn clock_text(seconds: i64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

pub fn search_field(input: &Entity<InputState>, width: f32) -> Div {
    div()
        .w(px(width))
        .h(BUTTON_SIZE)
        .px(px(12.0))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.0))
        .rounded(px(12.0))
        .bg(theme::raised())
        .child(icon("search", px(16.0), theme::muted()))
        .child(Input::new(input).appearance(false).px_0())
}
