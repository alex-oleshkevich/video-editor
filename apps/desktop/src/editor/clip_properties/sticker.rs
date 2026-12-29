use editor_core::{
    MAX_STICKER_THICKNESS, Media, Operation, Overlay, Rgb, Sticker, StickerAppearance, Target,
};
use gpui::{App, Context, ParentElement, Styled, Window, div, prelude::*, px, rgb};

use super::{ClipProperties, Subject, section};
use crate::editor::property_parts::{color_circle, swatch_ring};
use crate::editor::text_panel::sticker_name;
use crate::language::{Label, Language, tr};
use crate::parts::{Rows, Segmented, button};

const COLORS: [(Rgb, Label); 8] = [
    (0xFF_FFFF, Label("White", "Белый")),
    (0x00_0000, Label("Black", "Чёрный")),
    (0xFF_D60A, Label("Yellow", "Жёлтый")),
    (0xFF_9F0A, Label("Orange", "Оранжевый")),
    (0xFF_453A, Label("Red", "Красный")),
    (0xFF_6EB4, Label("Pink", "Розовый")),
    (0x4A_90FF, Label("Blue", "Синий")),
    (0x30_D158, Label("Green", "Зелёный")),
];
const APPEARANCES: [StickerAppearance; 3] = [
    StickerAppearance::AtOnce,
    StickerAppearance::Smooth,
    StickerAppearance::Drawn,
];
const MIN_APPEAR_MICROS: i64 = 100_000;
const MAX_APPEAR_MICROS: i64 = 2_000_000;

impl ClipProperties {
    /// What a sticker has in place of the sections of footage.
    pub(super) fn sticker(
        &self,
        overlay: &Overlay,
        sticker: Sticker,
        target: Target,
        media: &Media,
        cx: &mut Context<Self>,
    ) -> Vec<Rows> {
        let video = self.session.read(cx).video();
        let video_id = video.video_id;
        let frame_rate = video.frame_rate;
        let changed = {
            let overlay = overlay.clone();
            move |sticker: Sticker| Operation::UpdateOverlay {
                video_id,
                overlay: Overlay {
                    sticker: Some(sticker),
                    ..overlay.clone()
                },
            }
        };

        let colors = COLORS.iter().enumerate().map(|(index, &(color, name))| {
            let is_current = color == sticker.color;
            let operation = changed(Sticker { color, ..sticker });
            swatch_ring(is_current).child(
                button(("sticker-color", index), name.text())
                    .aria_selected(is_current)
                    .rounded(px(10.0))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.apply(operation.clone(), window, cx);
                    }))
                    .child(color_circle(rgb(color))),
            )
        });
        let colors = div()
            .mb(px(8.0))
            .flex()
            .justify_between()
            .children(colors.collect::<Vec<_>>());

        let thickness = self.slider(
            "sticker-thickness",
            tr("Thickness", "Толщина"),
            sticker.thickness.to_string(),
            (sticker.thickness - 1) as f32 / (MAX_STICKER_THICKNESS - 1) as f32,
            false,
            {
                let changed = changed.clone();
                move |position, _| {
                    let steps = (position * (MAX_STICKER_THICKNESS - 1) as f32).round() as u32;
                    changed(Sticker {
                        thickness: 1 + steps,
                        ..sticker
                    })
                }
            },
        );
        let drawing = section(sticker_name(sticker.kind), &self.scroll)
            .child(colors)
            .child(thickness);

        let shadow = self.switch(
            "sticker-shadow",
            tr("Shadow", "Тень"),
            sticker.has_shadow,
            None,
            changed(Sticker {
                has_shadow: !sticker.has_shadow,
                ..sticker
            }),
            cx,
        );

        let view = cx.weak_entity();
        let choose = {
            let changed = changed.clone();
            move |index: usize, window: &mut Window, cx: &mut App| {
                let operation = changed(Sticker {
                    appearance: APPEARANCES[index],
                    ..sticker
                });
                let _ = view.update(cx, |view, cx| view.apply(operation, window, cx));
            }
        };
        let kinds = Segmented::new(
            "sticker-appearance",
            [
                tr("At once", "Сразу"),
                tr("Smoothly", "Плавно"),
                tr("Drawn", "Рисуется"),
            ],
            APPEARANCES
                .iter()
                .position(|appearance| *appearance == sticker.appearance)
                .unwrap_or_default(),
            choose,
        );
        let length = (sticker.appearance != StickerAppearance::AtOnce).then(|| {
            let micros = frame_rate.frames_to_micros(sticker.appear_frames);
            let tenths = (micros + 50_000) / 100_000;
            let shown = format!("{}.{} s", tenths / 10, tenths % 10);
            let shown = match Language::current() {
                Language::English => shown,
                Language::Russian => shown.replace('.', ",").replace('s', "с"),
            };
            let span = (MAX_APPEAR_MICROS - MIN_APPEAR_MICROS) as f32;
            self.slider(
                "sticker-length",
                tr("Length", "Длина"),
                shown,
                (micros - MIN_APPEAR_MICROS) as f32 / span,
                false,
                move |position, _| {
                    let micros = MIN_APPEAR_MICROS + (position * span) as i64;
                    changed(Sticker {
                        appear_frames: frame_rate.micros_to_frames(micros),
                        ..sticker
                    })
                },
            )
        });
        let appearance = section(tr("Appearance", "Появление"), &self.scroll)
            .child(kinds)
            .children(length);

        let frame = self.frame(&Subject::Overlay(overlay.clone()), target, media, cx);
        vec![drawing, frame.child(shadow), appearance]
    }
}
