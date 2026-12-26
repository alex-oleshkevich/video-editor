use editor_core::{CaptionStyle, TitleStyle};
use gpui::{FontWeight, ParentElement, Styled, div, px};

use crate::theme;

/// What tells a style apart in its tile.
#[derive(Clone, Copy)]
pub(super) enum Sample {
    Plain,
    Plate,
    Spaced,
    Outline,
    Step,
    Underline,
    CurrentWord,
}

pub(super) fn title_sample(style: TitleStyle) -> Sample {
    match style {
        TitleStyle::Large => Sample::Plain,
        TitleStyle::Plate => Sample::Plate,
        TitleStyle::Spaced => Sample::Spaced,
        TitleStyle::Outline => Sample::Outline,
        TitleStyle::Step => Sample::Step,
        TitleStyle::Underline => Sample::Underline,
    }
}

pub(super) fn caption_sample(style: CaptionStyle) -> Sample {
    match style {
        CaptionStyle::Plain => Sample::Plain,
        CaptionStyle::Outline => Sample::Outline,
        CaptionStyle::Plate => Sample::Plate,
        CaptionStyle::CurrentWord => Sample::CurrentWord,
    }
}

pub(super) fn sample(kind: Sample) -> gpui::Div {
    let word = div()
        .whitespace_nowrap()
        .text_size(px(18.0))
        .line_height(px(22.0))
        .font_weight(FontWeight::SEMIBOLD);

    match kind {
        Sample::Plain => word.child("Aa"),
        Sample::Plate => word
            .px(px(6.0))
            .rounded(px(4.0))
            .bg(theme::white())
            .text_color(theme::black())
            .child("Aa"),
        Sample::Spaced => word
            .font_weight(FontWeight::NORMAL)
            .text_size(px(14.0))
            .flex()
            .gap(px(6.0))
            .child("A")
            .child("a"),
        // GPUI has no text outline: white copies around the word, then the tile color over them.
        Sample::Outline => word
            .relative()
            .children(
                [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)].map(|(left, top)| {
                    div()
                        .absolute()
                        .whitespace_nowrap()
                        .left(px(left))
                        .top(px(top))
                        .text_color(theme::white())
                        .child("Aa")
                }),
            )
            .child(div().relative().text_color(theme::raised()).child("Aa")),
        Sample::Step => word
            .flex()
            .items_end()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child("a"),
            )
            .child("A"),
        Sample::Underline => word
            .flex()
            .flex_col()
            .items_center()
            .child("Aa")
            .child(div().w(px(20.0)).h(px(2.0)).bg(theme::white())),
        Sample::CurrentWord => word
            .flex()
            .child("A")
            .child(div().text_color(theme::muted()).child("a")),
    }
}
