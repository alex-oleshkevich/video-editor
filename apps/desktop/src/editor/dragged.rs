use std::path::PathBuf;

use editor_core::{CaptionStyle, Media, MediaKind, Refused, TitleStyle};
use gpui::{
    App, Context, CursorStyle, Div, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, px,
};

use crate::parts::icon;
use crate::theme;

pub const TAG_HEIGHT: f32 = 20.0;
/// The width kept for a refusal, so that it stays inside the view.
pub const REASON_ROOM: f32 = 440.0;

/// The small tag beside something held, placed and coloured by the caller.
pub fn tag() -> Div {
    div()
        .absolute()
        .h(px(TAG_HEIGHT))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
}

pub fn refusal_tag(refused: Refused, reason: String) -> Div {
    let icon_name = match refused {
        Refused::Locked(..) => "lock",
        _ => "warning",
    };

    tag()
        .bg(theme::raised())
        .border_1()
        .border_color(theme::muted())
        .text_color(theme::text())
        .child(icon(icon_name, px(12.0), theme::text()))
        // Text takes its whole line as its smallest width, so only this lets a reason wrap.
        .child(div().min_w_0().child(reason))
}

/// A source of the project dragged from its tile.
#[derive(Clone)]
pub struct DraggedMedia(pub Media, pub Option<std::ops::Range<i64>>);

/// A file of the library dragged from its tile.
#[derive(Clone)]
pub struct DraggedFile {
    pub path: PathBuf,
    pub name: String,
    pub is_generated: bool,
    pub kind: MediaKind,
    pub micros: i64,
}

/// Shows on the pointer whether what is held can be let go here. `was_refused` is what the caller
/// showed last, so that the window is drawn again only on a change.
pub fn show_refused(is_refused: bool, was_refused: bool, window: &mut Window, cx: &mut App) {
    if is_refused != was_refused {
        let cursor = if is_refused {
            CursorStyle::OperationNotAllowed
        } else {
            CursorStyle::PointingHand
        };
        cx.set_active_drag_cursor_style(cursor, window);
    }
}

#[derive(Clone, Copy)]
pub struct DraggedTitle(pub TitleStyle);

#[derive(Clone, Copy)]
pub struct DraggedCaptionStyle(pub CaptionStyle);

/// What follows the pointer while something is dragged.
pub struct DragGhost(pub SharedString);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::accent())
            .text_size(px(11.0))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}
