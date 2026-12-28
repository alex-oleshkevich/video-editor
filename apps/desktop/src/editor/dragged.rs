use std::path::PathBuf;

use editor_core::Media;
use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};

use crate::theme;

/// A source of the project dragged from its tile.
#[derive(Clone)]
pub struct DraggedMedia(pub Media, pub Option<std::ops::Range<i64>>);

/// A file of the library dragged from its tile.
#[derive(Clone)]
pub struct DraggedFile {
    pub path: PathBuf,
    pub name: String,
    pub is_generated: bool,
}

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
            .text_size(px(12.0))
            .text_color(theme::text())
            .child(self.0.clone())
    }
}
