use std::sync::{Arc, LazyLock};

use editor_core::{Sticker, StickerKind};
use editor_engine::sticker_sample;
use gpui::{
    AnyElement, AppContext, Context, Image, ImageFormat, IntoElement, ParentElement, Styled,
    StyledImage, div, img, prelude::*, px,
};

use super::{PADDING, TextPanel};
use crate::editor::{DragGhost, Dragged};
use crate::language::Label;
use crate::parts::{plain_button, revealed};
use crate::theme;

const TILE_SIDE: f32 = 59.0;
const SAMPLE_SIDE: f32 = 36.0;
const PER_GROUP: usize = 4;
const GROUPS: [Label; 4] = [
    Label("Arrows", "Стрелки"),
    Label("Highlight", "Выделить"),
    Label("Frames", "Рамки"),
    Label("Signs", "Знаки"),
];
/// Four to a group, in the order of the groups.
const KINDS: [(StickerKind, Label); 16] = [
    (
        StickerKind::ArrowCurved,
        Label("Curved arrow", "Изогнутая стрелка"),
    ),
    (StickerKind::ArrowStraight, Label("Arrow", "Стрелка")),
    (
        StickerKind::ArrowWavy,
        Label("Wavy arrow", "Волнистая стрелка"),
    ),
    (StickerKind::ArrowDown, Label("Arrow down", "Стрелка вниз")),
    (StickerKind::Ellipse, Label("Loop", "Обводка")),
    (StickerKind::Underline, Label("Underline", "Подчёркивание")),
    (StickerKind::Marker, Label("Marker", "Маркер")),
    (StickerKind::Burst, Label("Burst", "Лучи")),
    (StickerKind::Square, Label("Frame", "Рамка")),
    (StickerKind::Corners, Label("Corners", "Уголки")),
    (
        StickerKind::Dashed,
        Label("Dashed frame", "Пунктирная рамка"),
    ),
    (StickerKind::Circle, Label("Circle", "Круг")),
    (StickerKind::Check, Label("Check mark", "Галочка")),
    (StickerKind::Cross, Label("Cross", "Крестик")),
    (
        StickerKind::Exclaim,
        Label("Exclamation mark", "Восклицательный знак"),
    ),
    (StickerKind::Heart, Label("Heart", "Сердце")),
];

static SAMPLES: LazyLock<[Arc<Image>; 16]> = LazyLock::new(|| {
    KINDS.map(|(kind, _)| {
        let drawing = sticker_sample(Sticker::new(kind, 0));
        Arc::new(Image::from_bytes(ImageFormat::Svg, drawing.into_bytes()))
    })
});

pub(in crate::editor) fn sticker_name(kind: StickerKind) -> &'static str {
    KINDS
        .iter()
        .find(|(each, _)| *each == kind)
        .map_or("", |(_, name)| name.text())
}

impl TextPanel {
    pub(super) fn stickers(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_clips = !self.session.read(cx).video().clips.is_empty();
        let groups =
            GROUPS
                .iter()
                .zip(KINDS.chunks(PER_GROUP))
                .enumerate()
                .map(|(group, (name, kinds))| {
                    let tiles = kinds.iter().enumerate().map(|(place, &(kind, name))| {
                        let index = group * PER_GROUP + place;
                        let tile = plain_button(("sticker", index), name.text())
                            .size(px(TILE_SIDE))
                            .flex_none()
                            .justify_center()
                            .bg(theme::raised())
                            .hover(|tile| tile.bg(theme::track()))
                            .when(!has_clips, |tile| tile.opacity(0.4))
                            .on_drag(Dragged::Sticker(kind), move |_, grabbed, _, cx| {
                                cx.new(|_| DragGhost(name.text().into(), grabbed))
                            })
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                panel.session.update(cx, |session, cx| {
                                    session.add_sticker(kind, window, cx);
                                });
                            }))
                            .child(
                                img(SAMPLES[index].clone())
                                    .size(px(SAMPLE_SIDE))
                                    .object_fit(gpui::ObjectFit::Contain),
                            );
                        revealed(("reveal-sticker", index), &self.stickers_scroll, tile)
                    });

                    div()
                        .child(
                            div()
                                .mb(px(6.0))
                                .text_size(px(11.0))
                                .text_color(theme::muted())
                                .child(name.text()),
                        )
                        .child(div().flex().justify_between().children(tiles))
                });

        div()
            .id("stickers")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.stickers_scroll)
            .px(px(PADDING))
            .pb(px(PADDING))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .children(groups)
            .into_any_element()
    }
}
