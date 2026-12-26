use gpui::{
    AnyElement, Context, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{DIALOG_KEY_CONTEXT, EditorView};
use crate::language::tr;
use crate::parts::{popover_surface, quiet_button};
use crate::theme;

const WIDTH: f32 = 720.0;
const MAX_HEIGHT: f32 = 600.0;
const KEYS_WIDTH: f32 = 132.0;

pub fn list(focus: &FocusHandle, cx: &mut Context<EditorView>) -> AnyElement {
    let secondary = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    let option = if cfg!(target_os = "macos") {
        "⌥"
    } else {
        "Alt+"
    };
    let keys = |keys: &str| keys.replace('^', secondary).replace('~', option);
    let shortcuts = [
        ("Space", tr("Play or pause", "Играть или пауза")),
        (
            "J  K  L",
            tr(
                "Back a second, pause, play",
                "Назад на секунду, пауза, играть",
            ),
        ),
        ("←  →", tr("One frame", "На кадр")),
        ("Shift+←  →", tr("Ten frames", "На десять кадров")),
        ("↑  ↓", tr("Previous or next cut", "К соседнему стыку")),
        (
            "~←  →",
            tr("Select the item beside it", "Выделить соседний элемент"),
        ),
        ("~↑  ↓", tr("Select on another track", "На другую дорожку")),
        (
            "Home  End",
            tr("Start or end of the video", "В начало или конец"),
        ),
        ("S  ^B", tr("Split at the playhead", "Разрезать на бегунке")),
        ("Q  W", tr("Trim start or end", "Обрезать начало или конец")),
        ("Delete", tr("Delete", "Удалить")),
        (
            "^C  ^X  ^V",
            tr("Copy, cut, paste", "Копировать, вырезать, вставить"),
        ),
        ("^D", tr("Duplicate", "Дублировать")),
        ("^A", tr("Select all", "Выделить всё")),
        (
            "Shift  ^click",
            tr("Add to the selection", "Добавить к выделению"),
        ),
        ("^Z", tr("Undo", "Отменить")),
        ("^Y  ^Shift+Z", tr("Redo", "Повторить")),
        ("M", tr("Marker on or off", "Поставить или снять метку")),
        ("N", tr("Snapping on or off", "Прилипание вкл/выкл")),
        (
            "Shift+Z",
            tr("Fit the video in the timeline", "Вписать ролик в таймлайн"),
        ),
        ("^+  ^−", tr("Zoom the timeline", "Масштаб таймлайна")),
        ("F", tr("Full screen", "Во весь экран")),
        ("^I", tr("Add files", "Добавить файлы")),
        ("^E", tr("Export", "Экспорт")),
        (
            "Esc",
            tr("Close or deselect", "Закрыть или снять выделение"),
        ),
        ("?  F1", tr("This list", "Этот список")),
    ];

    let rows = shortcuts.into_iter().map(|(shortcut, name)| {
        div()
            .w_1_2()
            .h(px(30.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .w(px(KEYS_WIDTH))
                    .flex_none()
                    .text_color(theme::muted())
                    .child(keys(shortcut)),
            )
            .child(div().truncate().child(name))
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
