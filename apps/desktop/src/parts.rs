use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_core::{FrameRate, Media, MediaKind};
use gpui::{
    Animation, AnimationElement, AnimationExt, AnyElement, App, ClickEvent, Decorations, Div,
    ElementId, Entity, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels, RenderImage,
    RenderOnce, ScrollHandle, SharedString, Size, SpringAnimation, SpringConfig, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, StyledImage, Svg, Transformation, Window,
    WindowControlArea,
    accesskit::{Role, Toggled},
    canvas, div, img, percentage, point,
    prelude::*,
    px, relative, size, svg,
};
use gpui_component::animation::ease_out_cubic;
use gpui_component::input::{Input, InputState};
use gpui_component::{TITLE_BAR_HEIGHT, TitleBar, window_paddings};

use crate::app::close_window;
use crate::editor::TITLE_HEIGHT;
use crate::language::tr;
use crate::theme;

pub const BUTTON_SIZE: Pixels = px(28.0);
const QUIET_PADDING: f32 = 6.0;
const ICON_SIZE: Pixels = px(16.0);
const CLOSE_WIDTH: Pixels = px(40.0);
const KNOB_SIZE: f32 = 12.0;
const SLIDER_HEIGHT: Pixels = px(28.0);
const SEEK_HEIGHT: Pixels = px(22.0);
const SEEK_TRACK: f32 = 4.0;
const CUT_GAP: f32 = 4.0;
const SLIDER_STEP: f32 = 0.05;
const SPIN_MILLIS: u64 = 1000;
/// How long something takes to appear, and how far it moves: the numbers of the library's popups.
const APPEAR: Duration = Duration::from_millis(150);
const TRAVEL: Pixels = px(8.0);
/// Critically damped, at rest after about `APPEAR`.
const SLIDE_SPRING: SpringConfig = SpringConfig::new(1600.0, 80.0, 1.0);
/// In shares of the way to go.
const SLIDE_SETTLED: f32 = 0.005;
const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_HUNDREDTH: i64 = 10_000;
pub const TILE_WIDTH: f32 = 126.0;
pub const TILE_HEIGHT: f32 = 96.0;

pub fn icon(name: &str, size: Pixels, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(size)
        .flex_none()
        .text_color(color)
}

/// The mark of work that goes on. The id is that of its turn, so it is unique among its neighbors.
pub fn spinner(id: impl Into<ElementId>) -> Div {
    div()
        .relative()
        .size(px(16.0))
        .flex_none()
        .child(icon("spinner-track", px(16.0), theme::track()))
        .child(
            icon("spinner", px(16.0), theme::text())
                .absolute()
                .top_0()
                .left_0()
                .with_animation(
                    id,
                    Animation::new(Duration::from_millis(SPIN_MILLIS)).repeat(),
                    |arc, turn| arc.with_transformation(Transformation::rotate(percentage(turn))),
                ),
        )
}

fn appear() -> Animation {
    Animation::new(APPEAR).with_easing(ease_out_cubic)
}

pub fn fade_in<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(id, appear(), |element, delta| element.opacity(delta))
}

/// Fades in while it moves to `top` from `from` pixels below it.
fn slide_in<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    top: Pixels,
    from: Pixels,
    element: E,
) -> AnimationElement<E> {
    element.with_animation(id, appear(), move |element, delta| {
        element.top(top + from * (1.0 - delta)).opacity(delta)
    })
}

/// A popup comes down into place, as the library's own do.
pub fn drop_in<E: IntoElement + Styled + 'static>(
    id: impl Into<ElementId>,
    top: Pixels,
    popup: E,
) -> AnimationElement<E> {
    slide_in(id, top, -TRAVEL, popup)
}

/// Clears from over an area that changed at `since`. Fading the area itself would redraw its cached
/// view on every frame; the veil takes no clicks.
pub fn veil(id: impl Into<ElementId>, since: Instant) -> Option<AnimationElement<Div>> {
    (since.elapsed() < APPEAR).then(|| {
        div()
            .absolute()
            .inset_0()
            .bg(theme::background())
            .with_animation(id, appear(), |veil, delta| veil.opacity(1.0 - delta))
    })
}

/// Goes to a new target from where it is; drawn for the first time, it stands there.
fn slide_to(target: f32) -> SpringAnimation<f32> {
    SpringAnimation::new(SLIDE_SPRING)
        .to(target)
        .with_epsilon(SLIDE_SETTLED)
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

/// What to give the keys back to when the thing now opening closes. Nothing after a mouse press:
/// the keys then go to the default of the screen.
pub fn opener(window: &Window, cx: &App) -> Option<FocusHandle> {
    window
        .focused(cx)
        .filter(|_| window.last_input_was_keyboard())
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
        .text_size(px(12.0))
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
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// A second action of a panel, with a ground so it does not read as plain text.
pub fn raised_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();

    plain_button(id, label.clone())
        .h(BUTTON_SIZE)
        .px(px(QUIET_PADDING))
        .justify_center()
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

pub fn switch(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    is_on: bool,
) -> Stateful<Div> {
    let (track, knob, place) = if is_on {
        (theme::text(), theme::background(), 1.0)
    } else {
        (theme::track(), theme::text(), 0.0)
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
                .top(px(2.0))
                .size(px(16.0))
                .rounded(px(8.0))
                .bg(knob)
                .with_spring("knob", slide_to(place), |knob, place| {
                    knob.left(px(2.0 + 16.0 * place))
                }),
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
        let count = self.options.len();
        // The options are of one width. A caller with nothing chosen gives an index past the last.
        let pill = (self.selected < count).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(relative(1.0 / count as f32))
                .rounded(px(8.0))
                .bg(theme::track())
                .with_spring(
                    "pill",
                    slide_to(self.selected as f32),
                    move |pill, place| pill.left(relative(place / count as f32)),
                )
        });
        let options = self.options.into_iter().enumerate().map(|(index, label)| {
            let is_selected = index == self.selected;
            let on_choose = self.on_choose.clone();

            plain_button((self.id, index), label.clone())
                .aria_selected(is_selected)
                .flex_1()
                .h_full()
                .justify_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_selected {
                    theme::text()
                } else {
                    theme::muted()
                })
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
            .children(pill)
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
struct SliderState {
    bounds: gpui::Bounds<Pixels>,
    focus: FocusHandle,
    /// The pointer went down on the slider and is still down.
    is_held: bool,
}

fn slider_value(x: Pixels, bounds: gpui::Bounds<Pixels>) -> f32 {
    let room = f32::from(bounds.size.width) - KNOB_SIZE;
    ((f32::from(x - bounds.left()) - KNOB_SIZE / 2.0) / room).clamp(0.0, 1.0)
}

/// Follows the pointer of a held slider. A drag of GPUI would draw the whole window on every move.
fn follow_slider(state: Entity<SliderState>, on_slide: OnSlide, window: &mut Window) {
    let held = state.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        let slider = held.read(cx);
        if !phase.capture() || !slider.is_held {
            return;
        }
        if event.pressed_button == Some(MouseButton::Left) {
            let value = slider_value(event.position.x, slider.bounds);
            on_slide(value, SlidePhase::Move, window, cx);
        } else {
            held.update(cx, |slider, _| slider.is_held = false);
        }
    });
    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
        if phase.capture() {
            state.update(cx, |slider, _| slider.is_held = false);
        }
    });
}

/// The value is from 0 to 1.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    label: &'static str,
    value: f32,
    is_centered: bool,
    /// Where the clips meet, for a slider that seeks through the video.
    cuts: Option<Vec<f32>>,
    step: f32,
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
            cuts: None,
            step: SLIDER_STEP,
            on_slide: Rc::new(on_slide),
        }
    }

    /// The filled part grows from the middle, for values that can go both ways.
    pub fn centered(mut self) -> Self {
        self.is_centered = true;
        self
    }

    /// The line under the video: broken where the clips meet, moved by `step` with the arrows.
    pub fn seek_line(mut self, cuts: Vec<f32>, step: f32) -> Self {
        self.cuts = Some(cuts);
        self.step = step;
        self
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, cx| SliderState {
            bounds: gpui::Bounds::default(),
            focus: cx.focus_handle().tab_stop(true),
            is_held: false,
        });
        let focus = state.read(cx).focus.clone();
        let value = self.value;
        let is_centered = self.is_centered;
        let cuts = self.cuts;
        let step_size = self.step;
        let height = if cuts.is_some() {
            SEEK_HEIGHT
        } else {
            SLIDER_HEIGHT
        };

        let on_down = self.on_slide.clone();
        let on_move = self.on_slide.clone();
        let on_key = self.on_slide;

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
            .h(height)
            .rounded(px(6.0))
            .cursor_pointer()
            .focus_visible(|style| style.border_1().border_color(theme::accent()))
            .on_mouse_down(MouseButton::Left, {
                let state = state.clone();
                move |event, window, cx| {
                    window.focus(&focus, cx);
                    // The redraw is what starts following the pointer.
                    state.update(cx, |slider, cx| {
                        slider.is_held = true;
                        cx.notify();
                    });
                    let value = slider_value(event.position.x, state.read(cx).bounds);
                    on_down(value, SlidePhase::Start, window, cx);
                    cx.stop_propagation();
                }
            })
            .on_key_down(move |event, window, cx| {
                let step = match event.keystroke.key.as_str() {
                    "left" | "down" => -step_size,
                    "right" | "up" => step_size,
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
                    {
                        let state = state.clone();
                        move |bounds, _, cx| state.update(cx, |slider, _| slider.bounds = bounds)
                    },
                    move |bounds, (), window, cx| {
                        match &cuts {
                            Some(cuts) => paint_seek_line(bounds, value, cuts, window),
                            None => paint_slider(bounds, value, is_centered, window),
                        }
                        if state.read(cx).is_held {
                            follow_slider(state, on_move, window);
                        }
                    },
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

fn paint_seek_line(bounds: gpui::Bounds<Pixels>, value: f32, cuts: &[f32], window: &mut Window) {
    let middle = bounds.center().y;
    let room = bounds.size.width - px(KNOB_SIZE);
    let x = |share: f32| bounds.left() + px(KNOB_SIZE / 2.0) + room * share;
    let ends = cuts.iter().map(|&cut| x(cut)).chain([bounds.right()]);
    let mut from = bounds.left();
    for to in ends {
        let line = gpui::Bounds::from_corners(
            point(from, middle - px(SEEK_TRACK / 2.0)),
            point(
                (to - px(CUT_GAP / 2.0)).max(from),
                middle + px(SEEK_TRACK / 2.0),
            ),
        );
        window.paint_quad(gpui::fill(line, theme::track()).corner_radii(px(SEEK_TRACK / 2.0)));
        from = to + px(CUT_GAP / 2.0);
    }

    let knob = gpui::Bounds::new(
        point(x(value) - px(KNOB_SIZE / 2.0), middle - px(KNOB_SIZE / 2.0)),
        size(px(KNOB_SIZE), px(KNOB_SIZE)),
    );
    window.paint_quad(gpui::fill(knob, theme::accent()).corner_radii(px(KNOB_SIZE / 2.0)));
}

pub fn popover_surface() -> Div {
    div()
        .occlude()
        .rounded(px(16.0))
        .border_1()
        .border_color(theme::line())
        .bg(theme::surface())
}

/// The title bar behind a dialog: dimmed, and nothing in it works but the window itself.
#[derive(IntoElement)]
struct TitleShade;

impl RenderOnce for TitleShade {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        // The window's own buttons stay free at the right end; macOS keeps its on the left, and
        // they are the system's.
        let supported = window.window_controls();
        let buttons = 1 + usize::from(supported.minimize) + usize::from(supported.maximize);
        let controls = match window.window_decorations() {
            _ if cfg!(target_os = "macos") => px(0.0),
            Decorations::Server if cfg!(target_os = "linux") => CLOSE_WIDTH,
            _ => TITLE_BAR_HEIGHT * buttons as f32,
        };

        let shade = div()
            .absolute()
            .top(-TITLE_HEIGHT)
            .h(TITLE_HEIGHT)
            .left_0()
            .right_0()
            .bg(theme::shade())
            .child(
                div()
                    .id("title-shade")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right(controls)
                    .occlude()
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .on_click(|event, window, cx| {
                        cx.stop_propagation();
                        if event.click_count() == 2 {
                            window.zoom_window();
                        }
                    }),
            );

        fade_in("title-shade-in", shade)
    }
}

/// Covers the window behind a dialog. A click on it closes the dialog. The names differ, or
/// a dialog that takes the place of another one would appear with no motion.
pub fn dialog_shade(
    name: &'static str,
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
        .on_click(on_close)
        // A child, so that the shade fades and the dialog over it does not fade twice.
        .child(fade_in(
            "shade-in",
            div().absolute().inset_0().bg(theme::shade()),
        ))
        .child(TitleShade)
        .child(slide_in(
            name,
            px(0.0),
            TRAVEL,
            div()
                .id("dialog")
                .role(Role::Dialog)
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(dialog),
        ))
}

/// A full width button of a panel.
pub fn wide_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain_button(id, label)
        .w_full()
        .h(BUTTON_SIZE)
        .justify_center()
        .gap(px(8.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .text_size(px(12.0))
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
            .text_size(px(11.0))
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
        .text_size(px(11.0))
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

/// `0:05 – 0:09`, from one frame of the video to another; `0:05.20 – 0:05.70` inside one second.
pub fn span_text(frame_rate: FrameRate, from: i64, to: i64) -> String {
    let [from, to] = [from, to].map(|frame| frame_rate.frames_to_micros(frame));
    let is_inside_second = from / MICROS_PER_SECOND == to / MICROS_PER_SECOND;
    let time = |micros: i64| {
        let clock = clock_text(micros / MICROS_PER_SECOND);
        if is_inside_second {
            let hundredths = micros % MICROS_PER_SECOND / MICROS_PER_HUNDREDTH;
            format!("{clock}.{hundredths:02}")
        } else {
            clock
        }
    };

    format!("{} – {}", time(from), time(to))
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
        .relative()
        .child(icon("search", px(16.0), theme::muted()))
        .child(Input::new(input).appearance(false).px_0())
        .child(field_ring(input, 12.0))
}

type HasFocus = Box<dyn Fn(&Window, &App) -> bool>;

/// The frame of a field that has the keyboard, over a `relative` box: a plain input draws none.
pub fn field_ring(input: &Entity<impl Focusable>, radius: f32) -> FieldRing {
    let input = input.clone();

    FieldRing {
        is_focused: Box::new(move |window, cx| input.focus_handle(cx).is_focused(window)),
        radius: px(radius),
    }
}

#[derive(IntoElement)]
pub struct FieldRing {
    is_focused: HasFocus,
    radius: Pixels,
}

impl RenderOnce for FieldRing {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_focused = (self.is_focused)(window, cx);

        div().absolute().inset_0().when(is_focused, |ring| {
            ring.rounded(self.radius)
                .border_1()
                .border_color(theme::accent())
        })
    }
}

/// Scrolls `scroll` to show `child` when the keyboard moves into it.
pub fn revealed(
    id: impl Into<ElementId>,
    scroll: &ScrollHandle,
    child: impl IntoElement,
) -> Revealed {
    Revealed {
        id: id.into(),
        scroll: scroll.clone(),
        child: child.into_any_element(),
    }
}

/// A column, or a grid, whose children are each revealed. Never one inside another: both would
/// scroll.
pub fn rows(name: &'static str, scroll: &ScrollHandle) -> Rows {
    Rows {
        name,
        scroll: scroll.clone(),
        column: div(),
        children: Vec::new(),
    }
}

#[derive(IntoElement)]
pub struct Rows {
    name: &'static str,
    scroll: ScrollHandle,
    column: Div,
    children: Vec<AnyElement>,
}

impl Styled for Rows {
    fn style(&mut self) -> &mut StyleRefinement {
        self.column.style()
    }
}

impl ParentElement for Rows {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Rows {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let children = self.children.into_iter().enumerate();
        let revealed =
            children.map(|(index, child)| revealed((self.name, index), &self.scroll, child));

        self.column.children(revealed)
    }
}

#[derive(IntoElement)]
pub struct Revealed {
    id: ElementId,
    scroll: ScrollHandle,
    child: AnyElement,
}

impl RenderOnce for Revealed {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, cx| (cx.focus_handle(), false));
        let (focus, had_focus) = state.read(cx).clone();
        let has_focus = focus.contains_focused(window, cx);
        let scroll = self.scroll;
        // Only on arrival, so that the wheel still scrolls away from the focused control.
        let follow = canvas(
            move |bounds, window, cx| {
                if has_focus && !had_focus && window.last_input_was_keyboard() {
                    let view = scroll.bounds();
                    let zero = px(0.0);
                    let shift = point(
                        (view.left() - bounds.left()).max(zero)
                            - (bounds.right() - view.right()).max(zero),
                        (view.top() - bounds.top()).max(zero)
                            - (bounds.bottom() - view.bottom()).max(zero),
                    );
                    scroll.set_offset(scroll.offset() + shift);
                    window.refresh();
                }
                state.update(cx, |state, _| state.1 = has_focus);
            },
            |_, _, _, _| {},
        );

        div()
            .track_focus(&focus)
            .relative()
            .child(self.child)
            .child(follow.absolute().inset_0())
    }
}
