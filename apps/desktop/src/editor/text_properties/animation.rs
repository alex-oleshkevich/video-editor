use editor_core::{Motion, Operation, TextEffect, Title};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, IntoElement, ParentElement, PathBuilder,
    SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, px,
};

use super::{Run, TextProperties};
use crate::language::{Label, tr};
use crate::parts::{Revealed, Segmented, Slider, plain_button, quiet_button, revealed};
use crate::theme;

const TILE_COLUMNS: u16 = 3;
const TAB_HEIGHT: f32 = 28.0;
const TILE_HEIGHT: f32 = 48.0;
const SAMPLE_SIZE: f32 = 16.0;
const NONE_LINE: f32 = 18.0;
const NONE_STROKE: f32 = 1.5;
const BLUR_SHIFTS: [(f32, f32); 4] = [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5)];
const MICROS_PER_TENTH: i64 = 100_000;
const DEFAULT_TENTHS: i64 = 5;
const SLIDER_TENTHS: i64 = 30;
const EFFECTS: [(Option<TextEffect>, Label); 9] = [
    (None, Label("None", "Нет")),
    (Some(TextEffect::Fade), Label("Fade", "Плавно")),
    (Some(TextEffect::Typing), Label("Typing", "Печать")),
    (Some(TextEffect::Rise), Label("Rise", "Снизу")),
    (Some(TextEffect::Zoom), Label("Zoom", "Наезд")),
    (Some(TextEffect::Bounce), Label("Bounce", "Прыжок")),
    (Some(TextEffect::Blur), Label("Blur", "Размытие")),
    (Some(TextEffect::ByWord), Label("By word", "По словам")),
    (Some(TextEffect::FromSide), Label("From the side", "Сбоку")),
];

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Moment {
    #[default]
    In,
    Out,
    Loop,
}

fn effect_of(title: &Title, moment: Moment) -> Option<TextEffect> {
    match moment {
        Moment::In => title.animation.enter.map(|motion| motion.kind),
        Moment::Out => title.animation.leave.map(|motion| motion.kind),
        Moment::Loop => title.animation.repeat,
    }
}

impl TextProperties {
    pub(super) fn title_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let choose = move |index: usize, _: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| {
                view.is_animating = index == 1;
                cx.notify();
            });
        };
        let tabs = [tr("Look", "Вид"), tr("Animation", "Анимация")];
        let selected = usize::from(self.is_animating);

        div()
            .mb(px(12.0))
            .child(Segmented::new("title-tabs", tabs, selected, choose))
            .into_any_element()
    }

    pub(super) fn animation_tab(&self, title: &Title, cx: &mut Context<Self>) -> Div {
        let frame_rate = self.session.read(cx).video().frame_rate;
        let moment = self.moment;
        let moments = [
            (Moment::In, tr("Appears", "Появление")),
            (Moment::Out, tr("Leaves", "Уход")),
            (Moment::Loop, tr("All the time", "Всё время")),
        ];
        let tabs: Vec<_> = moments
            .into_iter()
            .map(|(tab, name)| {
                let is_current = tab == moment;

                plain_button(("text-moment", tab as usize), name)
                    .aria_selected(is_current)
                    .h(px(TAB_HEIGHT))
                    .rounded(px(0.0))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_current {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .border_b_2()
                    .border_color(if is_current {
                        theme::white()
                    } else {
                        gpui::transparent_black()
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.moment = tab;
                        cx.notify();
                    }))
                    .child(name)
            })
            .collect();
        let current = effect_of(title, moment);
        let tiles: Vec<Revealed> = EFFECTS
            .into_iter()
            .enumerate()
            .map(|(index, (effect, name))| {
                let chosen = title.clone();
                let is_current = current == effect;
                let color = if is_current {
                    theme::text()
                } else {
                    theme::muted()
                };

                plain_button(("text-effect", index), name.text())
                    .aria_selected(is_current)
                    .flex_col()
                    .items_start()
                    .gap(px(4.0))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.set_effect(chosen.clone(), effect, window, cx);
                    }))
                    .child(
                        div()
                            .w_full()
                            .h(px(TILE_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.0))
                            .bg(theme::raised())
                            .border_1()
                            .border_color(if is_current {
                                theme::white()
                            } else {
                                gpui::transparent_black()
                            })
                            .child(sample(effect)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(color)
                            .child(name.text()),
                    )
                    .into_any_element()
            })
            .enumerate()
            .map(|(index, tile)| revealed(("motion-tile", index), &self.scroll, tile))
            .collect();
        let motion = match moment {
            Moment::In => title.animation.enter,
            Moment::Out => title.animation.leave,
            Moment::Loop => None,
        };
        let length = motion.map(|motion| {
            let tenths = (frame_rate.frames_to_micros(motion.duration) + MICROS_PER_TENTH / 2)
                / MICROS_PER_TENTH;
            self.length(title, tenths, cx)
        });
        let for_all = title.animation;

        let moments = div().flex().gap(px(20.0)).mb(px(12.0)).children(tabs);
        let length = length.map(|length| revealed("motion-length-row", &self.scroll, length));

        div()
            .child(revealed("motion-moments", &self.scroll, moments))
            .child(
                div()
                    .grid()
                    .grid_cols(TILE_COLUMNS)
                    .gap(px(8.0))
                    .children(tiles),
            )
            .children(length)
            .child(revealed(
                "motion-for-all",
                &self.scroll,
                quiet_button("animation-for-all", tr("On all texts", "На все тексты"))
                    .mt(px(16.0))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        let session = view.session.read(cx);
                        let video_id = session.video_id();
                        let operations = session
                            .video()
                            .titles
                            .iter()
                            .filter(|other| other.animation != for_all)
                            .map(|other| {
                                let mut title = other.clone();
                                title.animation = for_all;
                                Operation::UpdateTitle { video_id, title }
                            })
                            .collect::<Vec<_>>();
                        if !operations.is_empty() {
                            let all = Operation::Batch { operations };
                            view.commit(None, all, window, cx);
                        }
                    })),
            ))
    }

    fn length(&self, title: &Title, tenths: i64, cx: &mut Context<Self>) -> Div {
        let view = cx.weak_entity();
        let title = title.clone();
        let value = (tenths - 1) as f32 / (SLIDER_TENTHS - 1) as f32;
        let slider = Slider::new(
            "motion-length",
            tr("Length", "Длина"),
            value,
            move |value, _, window, cx| {
                let tenths = 1 + (value * (SLIDER_TENTHS - 1) as f32).round() as i64;
                let _ = view.update(cx, |view, cx| {
                    view.set_length(title.clone(), tenths, window, cx);
                });
            },
        );
        let shown = format!("{}{}{}", tenths / 10, tr(".", ","), tenths % 10);

        div()
            .mt(px(12.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(SharedString::from(tr("Length", "Длина")))
            .child(
                div()
                    .text_color(theme::muted())
                    .child(format!("{shown} {}", tr("s", "с"))),
            )
            .child(div().flex_1().child(slider))
    }

    fn set_effect(
        &mut self,
        mut title: Title,
        effect: Option<TextEffect>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let frame_rate = self.session.read(cx).video().frame_rate;
        let motion = |old: Option<Motion>| {
            effect.map(|kind| Motion {
                kind,
                duration: old.map_or_else(
                    || frame_rate.micros_to_frames(DEFAULT_TENTHS * MICROS_PER_TENTH),
                    |old| old.duration,
                ),
            })
        };
        match self.moment {
            Moment::In => title.animation.enter = motion(title.animation.enter),
            Moment::Out => title.animation.leave = motion(title.animation.leave),
            Moment::Loop => title.animation.repeat = effect,
        }
        self.update_title(title, window, cx);
    }

    fn set_length(
        &mut self,
        mut title: Title,
        tenths: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rate = self.session.read(cx).video().frame_rate;
        let duration = rate.micros_to_frames(tenths * MICROS_PER_TENTH).max(1);
        let motion = match self.moment {
            Moment::In => title.animation.enter.as_mut(),
            Moment::Out => title.animation.leave.as_mut(),
            Moment::Loop => None,
        };
        let Some(motion) = motion else {
            return;
        };
        if motion.duration == duration {
            return;
        }
        motion.duration = duration;

        let video_id = self.session.read(cx).video_id();
        let operation = Operation::UpdateTitle { video_id, title };
        self.commit(Some(Run::Length), operation, window, cx);
    }
}

fn sample(effect: Option<TextEffect>) -> Div {
    let word = tr("Word", "Кофе");
    let letters = |shift: fn(usize) -> (f32, f32)| {
        div()
            .flex()
            .children(word.chars().enumerate().map(|(index, letter)| {
                let (down, opacity) = shift(index);
                div()
                    .relative()
                    .top(px(down))
                    .opacity(opacity)
                    .child(SharedString::from(letter.to_string()))
            }))
    };
    let ghost = |left: f32, top: f32, size: f32| {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .whitespace_nowrap()
            .text_size(px(size))
            .opacity(0.3)
            .child(word)
    };
    let base = div()
        .relative()
        .text_size(px(SAMPLE_SIZE))
        .font_weight(FontWeight::SEMIBOLD);

    match effect {
        None => base.child(diagonal()),
        Some(TextEffect::Fade) => base.child(letters(|index| (0.0, 1.0 - index as f32 * 0.22))),
        Some(TextEffect::Typing) => base.child(
            div()
                .flex()
                .child(word.chars().take(3).collect::<String>())
                .child("|"),
        ),
        Some(TextEffect::Rise) => base.child(letters(|index| {
            (index as f32 * 2.5, 1.0 - index as f32 * 0.15)
        })),
        Some(TextEffect::Zoom) => base
            .child(ghost(-12.0, -5.0, SAMPLE_SIZE * 1.6))
            .child(word),
        Some(TextEffect::Bounce) => {
            base.child(letters(|index| ([2.0, -5.0, -1.0, 2.0][index % 4], 1.0)))
        }
        Some(TextEffect::Blur) => {
            let sharp = word.chars().take(2).collect::<String>();
            let tail = word.chars().skip(2).collect::<String>();
            let smear = BLUR_SHIFTS.into_iter().map(|(left, top)| {
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .whitespace_nowrap()
                    .opacity(0.25)
                    .child(SharedString::from(tail.clone()))
            });

            base.flex().child(SharedString::from(sharp)).child(
                div()
                    .relative()
                    .child(div().opacity(0.0).child(SharedString::from(tail.clone())))
                    .children(smear),
            )
        }
        Some(TextEffect::ByWord) => base.child(
            div()
                .flex()
                .gap(px(4.0))
                .text_size(px(13.0))
                .child(word)
                .child(div().text_color(theme::muted()).child(tr("more", "дома"))),
        ),
        Some(TextEffect::FromSide) => base
            .child(ghost(-12.0, 0.0, SAMPLE_SIZE))
            .child(ghost(-6.0, 0.0, SAMPLE_SIZE))
            .child(word),
    }
}

fn diagonal() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let mut line = PathBuilder::stroke(px(NONE_STROKE));
            line.move_to(bounds.bottom_left());
            line.line_to(bounds.top_right());
            if let Ok(line) = line.build() {
                window.paint_path(line, theme::muted());
            }
        },
    )
    .size(px(NONE_LINE))
}
