use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use super::commands::{self, shown_keys};
use super::{DIALOG_KEY_CONTEXT, EditorView};
use crate::language::tr;
use crate::parts::{popover_surface, quiet_button};
use crate::theme;

const WIDTH: f32 = 720.0;
const MAX_HEIGHT: f32 = 600.0;
const KEYS_WIDTH: f32 = 132.0;
const ROW_HEIGHT: f32 = 40.0;

pub fn list(focus: &FocusHandle, cx: &mut Context<EditorView>) -> AnyElement {
    let secondary = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    // What the mouse does with a key held, and the key that is not a command.
    let extras = [
        (
            format!("Shift  {secondary}click"),
            tr("Add to the selection", "Добавить к выделению").to_owned(),
        ),
        (
            "Esc".to_owned(),
            tr("Close or deselect", "Закрыть или снять выделение").to_owned(),
        ),
    ];
    let shortcuts = commands::table()
        .into_iter()
        .filter(|command| !command.keys.is_empty())
        .map(|command| (shown_keys(command.keys, cx), command.name()))
        .chain(extras);

    let rows = shortcuts.map(|(shortcut, name)| {
        div()
            .w_1_2()
            .min_h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .w(px(KEYS_WIDTH))
                    .flex_none()
                    .text_color(theme::muted())
                    .child(shortcut),
            )
            .child(div().flex_1().min_w_0().whitespace_normal().child(name))
    });

    popover_surface()
        .key_context(DIALOG_KEY_CONTEXT)
        .track_focus(focus)
        .w(px(WIDTH))
        .p(px(24.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .text_size(px(13.0))
        .child(
            div()
                .text_size(px(18.0))
                .child(tr("Keyboard shortcuts", "Горячие клавиши")),
        )
        .child(
            div()
                .id("shortcuts")
                .max_h(px(MAX_HEIGHT))
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .children(rows),
        )
        .child(
            div().flex().justify_end().child(
                quiet_button("close-shortcuts", tr("Close", "Закрыть"))
                    .mx_0()
                    .px(px(16.0))
                    .on_click(
                        cx.listener(|editor, _, window, cx| editor.close_overlay(window, cx)),
                    ),
            ),
        )
        .into_any_element()
}
