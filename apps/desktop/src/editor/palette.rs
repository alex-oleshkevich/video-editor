//! The command palette: every command of the editor, found by its words in either language.

use std::ops::Range;

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render,
    ScrollStrategy, Subscription, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};

use super::commands::{Command, shown_keys};
use crate::language::tr;
use crate::parts::{icon, plain_button, popover_surface};
use crate::theme;

const WIDTH: f32 = 560.0;
const ROW_HEIGHT: f32 = 40.0;
const FIELD_HEIGHT: f32 = 40.0;
const SHOWN_ROWS: usize = 10;

/// The row that was chosen.
pub struct Chosen(pub usize);

pub struct Palette {
    /// Each command with why it cannot be done now, as it was when the palette opened.
    commands: Vec<(Command, Option<&'static str>)>,
    found: Vec<usize>,
    highlighted: usize,
    input: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<Chosen> for Palette {}

impl Focusable for Palette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Palette {
    pub fn new(
        commands: Vec<(Command, Option<&'static str>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("Find a command", "Найти команду"))
        });
        let typed = cx.subscribe(&input, |palette, _, event, cx| match event {
            InputEvent::Change => palette.find(cx),
            InputEvent::PressEnter { .. } => palette.choose(palette.highlighted, cx),
            _ => {}
        });
        let mut palette = Self {
            commands,
            found: Vec::new(),
            highlighted: 0,
            input,
            scroll: UniformListScrollHandle::new(),
            _typed: typed,
        };
        palette.find(cx);

        palette
    }

    /// The command of the row, once: the palette closes with it.
    pub fn take(&mut self, row: usize) -> Command {
        self.commands.swap_remove(row).0
    }

    fn find(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value();
        self.found = (0..self.commands.len())
            .filter(|at| self.commands[*at].0.matches(&query))
            .collect();
        // Of what was searched for, what can be done comes first. Untyped, the order is kept.
        if !query.trim().is_empty() {
            self.found.sort_by_key(|at| self.commands[*at].1.is_some());
        }
        let can_be_done = |at: &usize| self.commands[*at].1.is_none();
        self.highlighted = self.found.iter().position(can_be_done).unwrap_or(0);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn highlight(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.found.len();
        if count == 0 {
            return;
        }
        self.highlighted = (self.highlighted as isize + step).rem_euclid(count as isize) as usize;
        self.scroll
            .scroll_to_item(self.highlighted, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose(&mut self, place: usize, cx: &mut Context<Self>) {
        if let Some(&at) = self.found.get(place)
            && self.commands[at].1.is_none()
        {
            cx.emit(Chosen(at));
        }
    }

    fn row(&self, place: usize, cx: &mut Context<Self>) -> AnyElement {
        let (command, blocked) = &self.commands[self.found[place]];
        let name = command.name();
        let is_highlighted = place == self.highlighted;
        let color = if blocked.is_some() {
            theme::muted()
        } else {
            theme::text()
        };
        let beside = blocked.map_or_else(|| shown_keys(command.keys, cx), str::to_owned);

        plain_button(("command", place), name.clone())
            .tab_stop(false)
            .aria_selected(is_highlighted)
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(12.0))
            .gap(px(12.0))
            .when(is_highlighted, |row| row.bg(theme::raised()))
            .on_click(cx.listener(move |palette, _, _, cx| palette.choose(place, cx)))
            .child(icon(command.icon, px(16.0), color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(name),
            )
            .child(div().flex_none().text_color(theme::muted()).child(beside))
            .into_any_element()
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = if self.found.is_empty() {
            div()
                .h(px(ROW_HEIGHT))
                .px(px(12.0))
                .flex()
                .items_center()
                .text_color(theme::muted())
                .child(tr("Nothing found", "Ничего не найдено"))
                .into_any_element()
        } else {
            uniform_list(
                "commands",
                self.found.len(),
                cx.processor(|palette, range: Range<usize>, _, cx| {
                    range.map(|place| palette.row(place, cx)).collect()
                }),
            )
            .track_scroll(&self.scroll)
            .h(px(ROW_HEIGHT * self.found.len().min(SHOWN_ROWS) as f32))
            .into_any_element()
        };

        popover_surface()
            .w(px(WIDTH))
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_size(px(13.0))
            // The field takes the arrows for its cursor before they get here.
            .capture_action(cx.listener(|palette, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                palette.highlight(-1, cx);
            }))
            .capture_action(cx.listener(|palette, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                palette.highlight(1, cx);
            }))
            // One frame is enough: the palette is what has the focus.
            .child(
                div()
                    .h(px(FIELD_HEIGHT))
                    .px_1()
                    .flex()
                    .items_center()
                    .rounded(px(12.0))
                    .bg(theme::raised())
                    .child(Input::new(&self.input).appearance(false)),
            )
            .child(list)
    }
}
