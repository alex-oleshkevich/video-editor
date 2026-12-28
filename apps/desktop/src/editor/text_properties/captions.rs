use editor_core::{Background, Caption, CaptionStyle, Operation, Rgb, TextLook, find_key_words};
use gpui::accesskit::Toggled;
use gpui::{
    App, Context, Div, Entity, FontWeight, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px, rgb,
};

use super::{SWATCHES, Target, TextProperties};
use crate::editor::look_edits::WHITE;
use crate::editor::panel::{labelled_slider, slide};
use crate::editor::property_parts::{color_circle, label};
use crate::language::tr;
use crate::parts::{Segmented, Slider, button, plain_button, wide_button};
use crate::session::Session;
use crate::theme;

const CENTER_LIMIT: f32 = 1000.0;
/// Where the knob of the height rests while the frame decides the place.
const UNSET_HEIGHT: f32 = 0.1;
const SLIDER_WORDS: u32 = 10;
const BACKGROUND_MODE: usize = 0;
const COLOR_MODE: usize = 1;
const BIGGER_MODE: usize = 2;
const BIGGER_PERCENT: u32 = 130;
const MAX_PERCENT: u32 = 100;

impl TextProperties {
    /// Gives the phrase the look of the track again.
    pub(super) fn reset_phrase(&self, cx: &mut Context<Self>) -> Div {
        let name = tr("Look like all phrases", "Как у всех фраз");

        div().mt(px(8.0)).child(
            wide_button("reset-phrase", name)
                .on_click(cx.listener(move |view, _, window, cx| {
                    let Some(Target::Phrase(caption)) = view.target(cx) else {
                        return;
                    };
                    let video_id = view.session.read(cx).video_id();
                    let caption = Caption {
                        style: None,
                        look: None,
                        ..caption
                    };
                    let operation = Operation::UpdateCaption { video_id, caption };
                    view.commit(None, operation, window, cx);
                }))
                .child(name),
        )
    }

    /// The words of the phrase to mark, the way all marked words look, and the rule that marks.
    pub(super) fn key_words(&self, phrase: Option<&Caption>, cx: &mut Context<Self>) -> Div {
        let video = self.session.read(cx).video();
        let key = video.shown_key_look();
        let mode = if key.background.is_some() {
            BACKGROUND_MODE
        } else if key.size.is_some() {
            BIGGER_MODE
        } else {
            COLOR_MODE
        };
        let color = shown_color(&key);
        let own_color = phrase.map(|phrase| shown_color(&video.caption_key_look_of(phrase)));
        let size = video.caption_style.base_look().size.unwrap_or_default();
        let bigger = size * BIGGER_PERCENT / 100;

        // Without key words these two styles draw the word being said as a key word.
        let marks_said = phrase.is_some_and(|phrase| {
            let style = phrase.style.unwrap_or(video.caption_style);
            phrase.key_words().is_empty()
                && matches!(style, CaptionStyle::Marker | CaptionStyle::Accent)
        });

        let chips = phrase.zip(own_color).map(|(phrase, color)| {
            let keys = phrase.key_words();
            let words = phrase.text.split_whitespace().enumerate();
            let chips: Vec<_> = words
                .map(|(index, word)| self.word_chip(&keys, index, word, color, cx))
                .collect();
            div().flex().flex_wrap().gap(px(4.0)).children(chips)
        });

        let view = cx.weak_entity();
        let choose = move |index: usize, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| {
                view.set_key_look(key_look(index, color, bigger), window, cx);
            });
        };
        let modes = [
            tr("Background", "Фон"),
            tr("Color", "Цвет"),
            tr("Bigger", "Крупнее"),
        ];
        let swatches = SWATCHES
            .into_iter()
            .enumerate()
            .map(|(index, (swatch, english, russian))| {
                let is_current = swatch == color;
                let ring = div()
                    .rounded(px(13.0))
                    .border_2()
                    .border_color(if is_current {
                        theme::white()
                    } else {
                        gpui::transparent_black()
                    });
                ring.child(
                    button(("key-color", index), tr(english, russian))
                        .aria_selected(is_current)
                        .rounded(px(10.0))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.set_key_look(key_look(mode, swatch, bigger), window, cx);
                        }))
                        .child(color_circle(rgb(swatch))),
                )
            })
            .collect::<Vec<_>>();

        div()
            .mt(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(label(tr("Key words", "Ключевые слова")))
            .children(phrase.map(|_| {
                label(tr(
                    "Click a word to mark it",
                    "Нажмите на слово, чтобы выделить его",
                ))
            }))
            .children(chips)
            .children(marks_said.then(|| {
                div().text_color(theme::muted()).child(tr(
                    "Without key words, the word being said is highlighted",
                    "Без ключевых слов выделяется слово, которое звучит",
                ))
            }))
            .child(Segmented::new("key-look", modes, mode, choose))
            .child(div().flex().justify_between().children(swatches))
            .child(
                wide_button("find-keys", tr("Find key words", "Найти ключевые слова"))
                    .on_click(cx.listener(|view, _, window, cx| view.find_keys(window, cx)))
                    .child(tr("Find key words", "Найти ключевые слова")),
            )
    }

    fn word_chip(
        &self,
        keys: &[usize],
        index: usize,
        word: &str,
        color: Rgb,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let is_key = keys.contains(&index);
        let text = SharedString::from(word.to_owned());

        plain_button(("key-word", index), text.clone())
            .aria_toggled(if is_key {
                Toggled::True
            } else {
                Toggled::False
            })
            .h(px(30.0))
            .px(px(9.0))
            .justify_center()
            .rounded(px(7.0))
            .bg(theme::raised())
            .when(is_key, |chip| {
                chip.bg(rgb(color))
                    .text_color(theme::black())
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                let Some(Target::Phrase(phrase)) = view.target(cx) else {
                    return;
                };
                let mut toggled = phrase.key_words().to_vec();
                match toggled.iter().position(|&key| key == index) {
                    Some(at) => {
                        toggled.remove(at);
                    }
                    None => toggled.push(index),
                }
                let video_id = view.session.read(cx).video_id();
                let caption = phrase.with_key_words(&toggled);
                let operation = Operation::UpdateCaption { video_id, caption };
                view.commit(None, operation, window, cx);
            }))
            .child(text)
    }

    fn set_key_look(&mut self, key_look: TextLook, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let operation = Operation::SetCaptionSettings {
            video_id: session.video_id(),
            words_per_line: video.words_per_line,
            center_y: video.caption_center_y,
            key_look,
        };
        self.commit(None, operation, window, cx);
    }

    fn find_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let operations: Vec<Operation> = find_key_words(&session.video().captions)
            .into_iter()
            .map(|caption| Operation::UpdateCaption { video_id, caption })
            .collect();
        if operations.is_empty() {
            self.session.update(cx, |session, cx| {
                let message = tr("No new key words found", "Новых ключевых слов нет");
                session.message = Some(message.to_owned());
                cx.notify();
            });
            return;
        }
        self.commit(None, Operation::Batch { operations }, window, cx);
    }

    /// What all phrases of the track share besides their look.
    pub(super) fn caption_settings(&self, cx: &mut Context<Self>) -> Div {
        let video = self.session.read(cx).video();
        let (center_y, words_per_line) = (video.caption_center_y, video.words_per_line);

        let height = center_y.map(|center| 1.0 - center as f32 / CENTER_LIMIT);
        let height_value = height.map_or_else(
            || tr("Auto", "Авто").to_owned(),
            |height| format!("{}%", (height * 100.0).round()),
        );
        let height_row = caption_slider(
            &self.session,
            "caption-height",
            tr("Height", "Высота"),
            height_value,
            height.unwrap_or(UNSET_HEIGHT),
            |position, session| {
                let video = session.video();
                let center = ((1.0 - position) * CENTER_LIMIT).round() as i32;

                Operation::SetCaptionSettings {
                    video_id: session.video_id(),
                    words_per_line: video.words_per_line,
                    center_y: Some(center),
                    key_look: video.caption_key_look.clone(),
                }
            },
        );

        let words = words_per_line.unwrap_or(0);
        let words_value =
            words_per_line.map_or_else(|| tr("Auto", "Авто").to_owned(), |count| count.to_string());
        let words_row = caption_slider(
            &self.session,
            "caption-words",
            tr("Words per line", "Слов в строке"),
            words_value,
            words as f32 / SLIDER_WORDS as f32,
            move |position, session| {
                let video = session.video();
                let exact = position * SLIDER_WORDS as f32;
                // An arrow key moves less than one word: it still has to change the count.
                let count = if exact > words as f32 {
                    exact.ceil()
                } else {
                    exact.floor()
                } as u32;

                Operation::SetCaptionSettings {
                    video_id: session.video_id(),
                    words_per_line: (count > 0).then_some(count),
                    center_y: video.caption_center_y,
                    key_look: video.caption_key_look.clone(),
                }
            },
        );

        div()
            .mt(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(height_row)
            .child(words_row)
    }
}

fn shown_color(look: &TextLook) -> Rgb {
    let background = look.background.map(|background| background.color);
    background.or(look.color).unwrap_or(WHITE)
}

fn key_look(mode: usize, color: Rgb, bigger: u32) -> TextLook {
    match mode {
        BACKGROUND_MODE => TextLook {
            background: Some(Background {
                color,
                opacity: MAX_PERCENT,
                corner: 4,
            }),
            ..TextLook::default()
        },
        BIGGER_MODE => TextLook {
            size: Some(bigger),
            color: Some(color),
            ..TextLook::default()
        },
        _ => TextLook {
            color: Some(color),
            ..TextLook::default()
        },
    }
}

fn caption_slider(
    session: &Entity<Session>,
    id: &'static str,
    name: &'static str,
    value: String,
    position: f32,
    change: impl Fn(f32, &Session) -> Operation + 'static,
) -> Div {
    let session = session.clone();
    let slider = Slider::new(id, name, position, move |position, phase, window, cx| {
        session.update(cx, |session, cx| {
            let operation = change(position, session);
            slide(session, operation, phase, window, cx);
        });
    });

    labelled_slider(name, value, slider)
}
