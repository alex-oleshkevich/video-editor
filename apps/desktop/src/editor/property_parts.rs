use std::sync::Arc;

use editor_core::{Keyframe, Operation, Project, Property};
use gpui::accesskit::Toggled;
use gpui::{
    App, ClickEvent, Context, Div, ElementId, Entity, IntoElement, ParentElement, Rgba, Stateful,
    StatefulInteractiveElement, Styled, Window, div, img, prelude::*, px,
};
use gpui_component::color_picker::{ColorPicker, ColorPickerState};
use gpui_component::{Icon, Sizable};

use crate::language::tr;
use crate::parts::{button, icon, plain_button, switch};
use crate::session::Session;
use crate::theme;

/// Volume points take the place of the one volume: this is shown instead of its slider.
pub fn points_set_volume(keyframes: &[Keyframe]) -> Option<Div> {
    keyframes
        .iter()
        .any(|keyframe| keyframe.property == Property::VolumePercent)
        .then(|| {
            div()
                .text_color(theme::muted())
                .child(tr("The points set the volume", "Громкость задают точки"))
        })
}

/// Changes that come in a row under one key make one step of the history.
pub struct History<Key> {
    last: Option<(Key, Arc<Project>)>,
}

impl<Key> Default for History<Key> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<Key: Copy + PartialEq> History<Key> {
    pub fn apply<View>(
        &mut self,
        session: &Entity<Session>,
        key: Option<Key>,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        let is_same = key.is_some_and(|key| self.is_open(key, session, cx));
        let project = session.update(cx, |session, cx| {
            if is_same {
                session.apply_drag(operation, window, cx);
            } else {
                session.apply(operation, window, cx);
            }
            session.project().clone()
        });
        self.last = key.map(|key| (key, project));
    }

    /// Whether the last change was made under `key` and nothing else changed since.
    pub fn is_open(&self, key: Key, session: &Entity<Session>, cx: &App) -> bool {
        self.last.as_ref().is_some_and(|(last, project)| {
            *last == key && Arc::ptr_eq(project, session.read(cx).project())
        })
    }

    pub fn close(&mut self) {
        self.last = None;
    }
}

/// Every field of the panel: selects, steppers and the groups of toggles.
pub const FIELD_HEIGHT: f32 = 28.0;
const ROW_HEIGHT: f32 = 28.0;
const CHIP_SIZE: f32 = 20.0;

pub fn label(text: &'static str) -> Div {
    div()
        .text_size(px(11.0))
        .text_color(theme::muted())
        .child(text)
}

pub fn field() -> Div {
    div()
        .h(px(FIELD_HEIGHT))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(8.0))
        .bg(theme::raised())
}

/// A name on the left and its controls on the right.
pub fn row(name: &'static str) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().flex_1().child(name))
}

pub fn switch_row(
    id: impl Into<ElementId>,
    name: &'static str,
    is_on: bool,
    controls: impl IntoIterator<Item = impl IntoElement>,
    on_switch: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    row(name)
        .children(controls)
        .child(switch(id, name, is_on).on_click(on_switch))
}

/// `on_step` gets -1 or 1.
pub fn stepper(
    id: &'static str,
    name: &'static str,
    value: String,
    on_step: impl Fn(i64, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let [less, more] = [
        ("minus", tr("Less", "Меньше"), -1),
        ("plus", tr("More", "Больше"), 1),
    ]
    .map(|(mark, direction, sign)| {
        let on_step = on_step.clone();
        button((id, usize::from(sign > 0)), format!("{name}: {direction}"))
            .size(px(FIELD_HEIGHT))
            .justify_center()
            .on_click(move |_, window, cx| on_step(sign, window, cx))
            .child(icon(mark, px(14.0), theme::muted()))
    });

    field()
        .justify_between()
        .child(less)
        .child(div().min_w(px(28.0)).text_center().child(value))
        .child(more)
}

pub fn toggle_group(count: usize) -> Div {
    field().w(px(FIELD_HEIGHT * count as f32))
}

pub fn toggle(id: impl Into<ElementId>, name: &'static str, is_on: bool) -> Stateful<Div> {
    plain_button(id, name)
        .aria_toggled(if is_on { Toggled::True } else { Toggled::False })
        .size(px(FIELD_HEIGHT))
        .justify_center()
        .when(is_on, |toggle| toggle.bg(theme::track()))
}

/// Around a color circle: the chosen one has a ring.
pub fn swatch_ring(is_current: bool) -> Div {
    div()
        .size(px(26.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(13.0))
        .border_2()
        .border_color(if is_current {
            theme::white()
        } else {
            gpui::transparent_black()
        })
}

pub fn color_circle(color: Rgba) -> Div {
    div()
        .size(px(CHIP_SIZE))
        .rounded(px(CHIP_SIZE / 2.0))
        .border_1()
        .border_color(theme::track())
        .bg(color)
}

/// A picker that looks like `face`: its own trigger lies over it, unseen.
pub fn picker_chip(
    state: &Entity<ColorPickerState>,
    name: &'static str,
    face: impl IntoElement,
) -> Div {
    div()
        .relative()
        .flex_none()
        .size(px(CHIP_SIZE))
        .child(face)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    ColorPicker::new(state)
                        .accessibility_label(name)
                        .icon(Icon::empty())
                        .small(),
                ),
        )
}

pub fn rainbow() -> impl IntoElement {
    img("icons/rainbow.svg").size(px(CHIP_SIZE))
}
