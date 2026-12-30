use std::rc::Rc;

use gpui::{
    Anchor, App, Div, ElementId, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, accesskit::Role,
    anchored, deferred, div, prelude::*, px,
};

use super::{CloseTop, DIALOG_KEY_CONTEXT};
use crate::parts::{drop_in, icon, plain_button, popover_surface};
use crate::theme;

pub const CONTROL_WIDTH: f32 = 152.0;
const ROW_HEIGHT: f32 = 44.0;
pub const LIST_WIDTH: f32 = 232.0;
pub const ITEM_HEIGHT: f32 = 28.0;
const DISABLED_OPACITY: f32 = 0.4;
const RATIO_SIDE: f32 = 14.0;

/// A row of the custom page: the name on the left, the control on the right.
pub fn row(name: &'static str, is_enabled: bool, control: impl IntoElement) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .when(!is_enabled, |row| row.opacity(DISABLED_OPACITY))
        .child(name)
        .child(control)
}

#[derive(Default)]
pub struct Choice {
    pub label: SharedString,
    pub is_selected: bool,
    pub hint: Option<SharedString>,
    /// Draws a small frame of these proportions before the label.
    pub ratio: Option<(u32, u32)>,
    pub starts_group: bool,
    /// Why it cannot be chosen.
    pub unavailable: Option<SharedString>,
}

type Handler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The list of an open choice. It holds the focus and moves a highlight with the arrows.
#[derive(Clone)]
pub struct OpenList {
    pub highlighted: usize,
    pub focus: FocusHandle,
}

/// A closed field with its value, and the list under it while it is open.
pub struct ChoiceField {
    pub id: ElementId,
    pub width: f32,
    pub list_width: f32,
    pub item_height: f32,
    pub name: &'static str,
    pub value: SharedString,
    pub choices: Vec<Choice>,
    pub is_enabled: bool,
    pub focus: FocusHandle,
    pub open: Option<OpenList>,
}

impl ChoiceField {
    pub fn render(
        self,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
        on_highlight: impl Fn(usize, &mut Window, &mut App) + 'static,
        on_choose: impl Fn(usize, &mut Window, &mut App) + 'static,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Div {
        let is_enabled = self.is_enabled;
        let size = (self.list_width, self.item_height);
        let list_id = ElementId::from((self.id.clone(), "in"));
        let trigger = plain_button(self.id.clone(), format!("{}: {}", self.name, self.value))
            .w(px(self.width))
            .h(px(28.0))
            .pl(px(12.0))
            .pr(px(8.0))
            .justify_between()
            .gap(px(4.0))
            .bg(theme::raised())
            .child(div().min_w_0().truncate().child(self.value))
            .child(icon("chevron-down", px(14.0), theme::muted()));
        let trigger = if is_enabled {
            trigger
                .track_focus(&self.focus)
                .hover(|style| style.bg(theme::track()))
                .on_click(move |_, window, cx| on_toggle(window, cx))
        } else {
            trigger.tab_stop(false).cursor_default()
        };

        let list = self.open.filter(|_| is_enabled).map(|open| {
            list(
                (list_id, self.choices),
                size,
                open,
                on_highlight,
                on_choose,
                on_close,
            )
        });

        div().child(trigger).children(list)
    }
}

fn ratio_icon((width, height): (u32, u32)) -> Div {
    let unit = RATIO_SIDE / width.max(height) as f32;
    let shape = div()
        .w(px(width as f32 * unit))
        .h(px(height as f32 * unit))
        .border_1()
        .border_color(theme::muted())
        .rounded(px(2.0));

    div()
        .w(px(RATIO_SIDE))
        .flex_none()
        .flex()
        .justify_center()
        .child(shape)
}

fn list(
    (id, choices): (ElementId, Vec<Choice>),
    (list_width, item_height): (f32, f32),
    open: OpenList,
    on_highlight: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_choose: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_choose: Handler = Rc::new(on_choose);
    let reachable: Vec<usize> = choices
        .iter()
        .enumerate()
        .filter(|(_, choice)| choice.unavailable.is_none())
        .map(|(index, _)| index)
        .collect();
    let highlighted = open.highlighted;
    let chosen_by_key = on_choose.clone();
    let on_close = Rc::new(on_close);
    let escaped = on_close.clone();

    let items = choices.into_iter().enumerate().map(|(index, choice)| {
        let is_available = choice.unavailable.is_none();
        let on_choose = on_choose.clone();
        let starts_group = choice.starts_group;

        let item = div()
            .id(("choice", index))
            .role(Role::MenuItem)
            .aria_label(choice.label.clone())
            .aria_selected(choice.is_selected)
            .min_h(px(item_height))
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .rounded(px(6.0))
            .when(index == highlighted, |item| item.bg(theme::track()))
            .when(is_available, |item| {
                item.cursor_pointer()
                    .hover(|style| style.bg(theme::track()))
                    .on_click(move |_, window, cx| on_choose(index, window, cx))
            })
            .children(choice.ratio.map(ratio_icon))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!is_available, |text| text.text_color(theme::muted()))
                    .child(choice.label)
                    .children(choice.unavailable.map(|reason| {
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::NORMAL)
                            .child(reason)
                    })),
            )
            .children(choice.hint.map(|hint| {
                div()
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child(hint)
            }))
            .when(choice.is_selected, |item| {
                item.child(icon("check", px(14.0), theme::text()))
            });

        div()
            .when(starts_group, |group| {
                group
                    .mt(px(4.0))
                    .pt(px(4.0))
                    .border_t_1()
                    .border_color(theme::line())
            })
            .child(item)
    });

    let surface = popover_surface()
        .id("choices")
        .key_context(DIALOG_KEY_CONTEXT)
        .on_action(move |_: &CloseTop, window, cx| escaped(window, cx))
        .role(Role::Menu)
        .track_focus(&open.focus)
        .w(px(list_width))
        .p(px(4.0))
        .mt(px(4.0))
        .rounded(px(10.0))
        .on_mouse_down_out(move |_, window, cx| {
            // The click that closes the list does nothing else.
            cx.stop_propagation();
            on_close(window, cx);
        })
        .on_key_down(move |event, window, cx| {
            let place = reachable.iter().position(|&index| index == highlighted);
            let step = |to: usize| reachable.get(to).copied().unwrap_or(highlighted);
            match event.keystroke.key.as_str() {
                "up" => on_highlight(step(place.unwrap_or(0).saturating_sub(1)), window, cx),
                "down" => on_highlight(
                    step(place.map_or(0, |place| (place + 1).min(reachable.len() - 1))),
                    window,
                    cx,
                ),
                "enter" | "space" if place.is_some() => chosen_by_key(highlighted, window, cx),
                _ => return,
            }
            cx.stop_propagation();
        })
        .children(items);

    deferred(
        anchored()
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.0))
            .child(drop_in(id, px(0.0), surface)),
    )
}
