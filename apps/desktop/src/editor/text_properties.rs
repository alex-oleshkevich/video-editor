use editor_core::{
    Alignment, Caption, CaptionId, CaptionStyle, FONT_FAMILIES, FontFamily, Operation, Rgb,
    TextLook, Title, TitleId, TitleStyle,
};
mod animation;
mod captions;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, Focusable, FontWeight, Hsla,
    IntoElement, ParentElement, Point, Render, ScrollHandle, Stateful, StatefulInteractiveElement,
    Styled, Subscription, Window, div, prelude::*, px, rgb,
};
use gpui_component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_component::select::{Select, SelectEvent, SelectState};

use super::captions_panel::offered_styles;
use super::font_items::{FontItem, WeightItem};
use super::look_edits::{
    BLACK, PAINTS, PERCENT_STEP, Paint, WHITE, YELLOW, amount_of, color_of, set_color, step_amount,
    stepped, switch_effect, to_rgb,
};
use super::property_parts::{
    History, color_circle, field, label, picker_chip, rainbow, row, stepper, swatch_ring,
    switch_row, toggle, toggle_group,
};
use super::style_sample::{caption_sample, sample, title_sample};
use super::text_panel::STYLES as TITLE_STYLES;
use crate::language::{decimal, tr};
use crate::parts::{
    Rows, Segmented, button, field_ring, icon, is_news, plain_button, quiet_button, revealed, rows,
    span_text,
};
use crate::session::{CaptionSelection, Session};
use crate::theme;

const TILE_WIDTH: f32 = 40.0;
const TILE_HEIGHT: f32 = 36.0;
const TILE_GAP: f32 = 5.0;
const FOLD_HEIGHT: f32 = 36.0;
const FONT_MENU_HEIGHT: f32 = 340.0;
const BOLD: u16 = 700;
const REGULAR: u16 = 400;
const SIZE_STEP: i64 = 2;
const LETTER_STEP: i64 = 5;
const SWATCHES: [(Rgb, &str, &str); 8] = [
    (WHITE, "White", "Белый"),
    (BLACK, "Black", "Чёрный"),
    (YELLOW, "Yellow", "Жёлтый"),
    (0xFF_9F0A, "Orange", "Оранжевый"),
    (0xFF_453A, "Red", "Красный"),
    (0xFF_375F, "Pink", "Розовый"),
    (0x0A_84FF, "Blue", "Синий"),
    (0x30_D158, "Green", "Зелёный"),
];

/// The changes that come in a row and make one step of the history.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Words,
    Picking(usize),
    Length,
}

#[derive(Clone, PartialEq)]
enum Target {
    Title(Title),
    Phrase(Caption),
    Track,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Title(TitleId),
    Phrase(CaptionId),
    Track,
}

/// The rarer groups, closed until asked for.
#[derive(Clone, Copy)]
enum Fold {
    Effects,
    Spacing,
    Time,
}

pub struct TextProperties {
    session: Entity<Session>,
    words: Entity<TextareaState>,
    font: Entity<SelectState<Vec<FontItem>>>,
    weight: Entity<SelectState<Vec<WeightItem>>>,
    colors: [Entity<ColorPickerState>; PAINTS.len()],
    shown_family: Option<&'static str>,
    /// What was last shown, to tell a new selection from a change of the same one.
    shown: Option<Identity>,
    history: History<Run>,
    scroll: ScrollHandle,
    /// A change of the selected phrase goes to all phrases.
    is_for_all: bool,
    /// A title shows its movement, not its look.
    is_animating: bool,
    moment: animation::Moment,
    unfolded: [bool; 3],
    _changed: Vec<Subscription>,
}

impl TextProperties {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let words = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 20));
        let fonts: Vec<FontItem> = FONT_FAMILIES
            .iter()
            .map(|family| FontItem(family.name.into()))
            .collect();
        let font = cx.new(|cx| SelectState::new(fonts, None, window, cx));
        let weight = cx.new(|cx| SelectState::new(Vec::<WeightItem>::new(), None, window, cx));
        let colors = PAINTS.map(|_| cx.new(|cx| ColorPickerState::new(window, cx)));

        let mut shown = None;
        let mut changed = vec![
            cx.observe_in(
                &session.read(cx).echo.clone(),
                window,
                move |view, echo, window, cx| {
                    if echo.read(cx).is_late && view.words.focus_handle(cx).is_focused(window) {
                        return;
                    }
                    let mut target = view.target(cx);
                    // A phrase's time is not shown, so a drag of its block redraws nothing here.
                    if let Some(Target::Phrase(caption)) = &mut target {
                        (caption.start, caption.duration) = (0, 0);
                    }
                    let session = view.session.read(cx);
                    let video = session.video();
                    let now = (
                        target,
                        video.caption_style,
                        video.caption_look.clone(),
                        (
                            video.caption_center_y,
                            video.words_per_line,
                            video.caption_key_look.clone(),
                        ),
                        video.frame_rate,
                        session.is_typing_requested,
                    );
                    if is_news(&mut shown, now) {
                        view.refresh(window, cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(&words, window, |view, _, event, window, cx| match event {
                InputEvent::Change => view.type_words(window, cx),
                InputEvent::Focus => view.history.close(),
                InputEvent::Blur => {
                    view.history.close();
                    view.session.update(cx, Session::draw_typed);
                }
                InputEvent::PressEnter { .. } => view.session.update(cx, Session::draw_typed),
            }),
            cx.subscribe_in(&font, window, |view, _, event, window, cx| {
                let SelectEvent::Confirm(Some(name)) = event else {
                    return;
                };
                let name = name.to_string();
                view.change(None, |look, _| look.font = Some(name), window, cx);
            }),
            cx.subscribe_in(&weight, window, |view, _, event, window, cx| {
                let SelectEvent::Confirm(Some(weight)) = event else {
                    return;
                };
                let weight = *weight;
                view.change(None, |look, _| look.weight = Some(weight), window, cx);
            }),
        ];
        for (index, state) in colors.iter().enumerate() {
            changed.push(
                cx.subscribe_in(state, window, move |view, _, event, window, cx| {
                    let ColorPickerEvent::Change(Some(color)) = event else {
                        return;
                    };
                    let paint = PAINTS[index];
                    let color = to_rgb(*color);
                    let run = Some(Run::Picking(index));
                    view.change(
                        run,
                        |look, shown| set_color(look, shown, paint, color),
                        window,
                        cx,
                    );
                }),
            );
        }

        let mut view = Self {
            session,
            words,
            font,
            weight,
            colors,
            shown_family: None,
            shown: None,
            history: History::default(),
            scroll: ScrollHandle::new(),
            is_for_all: false,
            is_animating: false,
            moment: Default::default(),
            unfolded: [false; 3],
            _changed: changed,
        };
        view.refresh(window, cx);
        view
    }

    fn target(&self, cx: &App) -> Option<Target> {
        let session = self.session.read(cx);
        if let Some(title) = session.selected_title() {
            return Some(Target::Title(title.clone()));
        }

        match session.selected_captions()? {
            CaptionSelection::Track => Some(Target::Track),
            CaptionSelection::Phrase(caption_id) => session
                .video()
                .captions
                .iter()
                .find(|caption| caption.caption_id == caption_id)
                .map(|caption| Target::Phrase(caption.clone())),
        }
    }

    /// Every value of the look that is seen.
    fn shown_look(&self, target: &Target, cx: &App) -> TextLook {
        let video = self.session.read(cx).video();
        match target {
            Target::Title(title) => {
                let mut look = title.style.base_look().merged(&title.look);
                look.size = Some(title.shown_size());
                look
            }
            Target::Phrase(caption) if !self.is_for_all => video
                .caption_style_of(caption)
                .base_look()
                .merged(&video.caption_look_of(caption)),
            Target::Phrase(_) | Target::Track => {
                video.caption_style.base_look().merged(&video.caption_look)
            }
        }
    }

    fn words_of(target: &Target) -> Option<&str> {
        match target {
            Target::Title(title) => Some(&title.text),
            Target::Phrase(caption) => Some(&caption.text),
            Target::Track => None,
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target(cx) else {
            self.shown = None;
            return;
        };

        let identity = match &target {
            Target::Title(title) => Identity::Title(title.title_id),
            Target::Phrase(caption) => Identity::Phrase(caption.caption_id),
            Target::Track => Identity::Track,
        };
        let is_new = self.shown != Some(identity);
        if is_new {
            self.shown = Some(identity);
            self.history.close();
            self.is_for_all = false;
            self.scroll.set_offset(Point::default());
        }

        let is_typing = self.history.is_open(Run::Words, &self.session, cx);
        let text = Self::words_of(&target).unwrap_or_default().to_owned();
        if (is_new || !is_typing) && self.words.read(cx).value() != text {
            self.words
                .update(cx, |words, cx| words.set_value(text, window, cx));
        }

        let look = self.shown_look(&target, cx);
        let family = FontFamily::named(look.font.as_deref().unwrap_or_default());
        let font_name = family.name.into();
        if is_new || self.font.read(cx).selected_value() != Some(&font_name) {
            self.font.update(cx, |font, cx| {
                font.set_selected_value(&font_name, window, cx);
            });
        }

        let is_new_family = self.shown_family != Some(family.name);
        if is_new_family {
            self.shown_family = Some(family.name);
            let weights = (family.min_weight..=family.max_weight)
                .step_by(100)
                .map(WeightItem)
                .collect();
            self.weight
                .update(cx, |weight, cx| weight.set_items(weights, window, cx));
        }
        let weight = family.weight(look.weight.unwrap_or(REGULAR));
        if is_new || is_new_family || self.weight.read(cx).selected_value() != Some(&weight) {
            self.weight.update(cx, |state, cx| {
                state.set_selected_value(&weight, window, cx);
            });
        }

        for (paint, state) in PAINTS.into_iter().zip(&self.colors) {
            let color = color_of(&look, paint);
            if state.read(cx).value().map(to_rgb) != Some(color) {
                state.update(cx, |state, cx| {
                    state.set_value(Hsla::from(rgb(color)), window, cx)
                });
            }
        }

        let is_typing_requested = self.session.update(cx, |session, _| {
            std::mem::take(&mut session.is_typing_requested)
        });
        if is_typing_requested {
            self.words.update(cx, |words, cx| {
                words.focus(window, cx);
                words.select_all(window, cx);
            });
        }
    }

    fn commit(
        &mut self,
        run: Option<Run>,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.history
            .apply(&self.session, run, operation, window, cx);
    }

    fn update_title(&mut self, title: Title, window: &mut Window, cx: &mut Context<Self>) {
        let video_id = self.session.read(cx).video_id();
        self.commit(None, Operation::UpdateTitle { video_id, title }, window, cx);
    }

    /// `edit` gets the own values to change and every value that is seen now.
    fn change(
        &mut self,
        run: Option<Run>,
        edit: impl FnOnce(&mut TextLook, &TextLook),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target(cx) else {
            return;
        };
        let shown = self.shown_look(&target, cx);
        let session = self.session.read(cx);
        let video = session.video();
        let video_id = session.video_id();

        let operation = match target {
            Target::Title(mut title) => {
                let mut look = title.look.clone();
                edit(&mut look, &shown);
                if look == title.look {
                    return;
                }
                // A new size is the seen one, so the scale of the corner drag goes back.
                if look.size != title.look.size {
                    title.scale_percent = 100;
                }
                title.look = look;
                Operation::UpdateTitle { video_id, title }
            }
            Target::Phrase(mut caption) if !self.is_for_all => {
                let mut look = caption.look.clone().unwrap_or_default();
                edit(&mut look, &shown);
                let look = (!look.is_empty()).then_some(look);
                if look == caption.look {
                    return;
                }
                caption.look = look;
                Operation::UpdateCaption { video_id, caption }
            }
            Target::Phrase(_) | Target::Track => {
                let style = video.caption_style;
                let mut look = video.caption_look.clone();
                edit(&mut look, &shown);
                if look == video.caption_look {
                    return;
                }
                Operation::SetCaptionStyle {
                    video_id,
                    style,
                    look,
                }
            }
        };
        self.commit(run, operation, window, cx);
    }

    fn type_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.words.read(cx).value().to_string();
        let video_id = self.session.read(cx).video_id();
        let operation = match self.target(cx) {
            Some(Target::Title(title)) if title.text != text => Operation::UpdateTitle {
                video_id,
                title: Title { text, ..title },
            },
            Some(Target::Phrase(caption)) if caption.text != text => Operation::UpdateCaption {
                video_id,
                caption: Caption { text, ..caption },
            },
            _ => return,
        };
        self.commit(Some(Run::Words), operation, window, cx);
        self.session
            .update(cx, |session, _| session.is_typed = true);
    }

    fn style_tiles(&self, target: &Target, cx: &mut Context<Self>) -> Rows {
        let tiles: Vec<AnyElement> = match target {
            Target::Title(title) => TITLE_STYLES
                .iter()
                .enumerate()
                .map(|(index, (style, name))| {
                    let (style, is_current) = (*style, title.style == *style);
                    tile(index, name.text(), is_current)
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.choose_title_style(style, window, cx);
                        }))
                        .child(sample(title_sample(style)))
                        .into_any_element()
                })
                .collect(),
            Target::Phrase(_) | Target::Track => {
                let video = self.session.read(cx).video();
                let current = match target {
                    Target::Phrase(caption) if !self.is_for_all => video.caption_style_of(caption),
                    _ => video.caption_style,
                };
                offered_styles(current)
                    .enumerate()
                    .map(|(index, (style, name))| {
                        tile(index, name.text(), current == style)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.choose_caption_style(style, window, cx);
                            }))
                            .child(sample(caption_sample(style)))
                            .into_any_element()
                    })
                    .collect()
            }
        };

        rows("text-styles", &self.scroll)
            .mt(px(12.0))
            .flex()
            .flex_wrap()
            .gap(px(TILE_GAP))
            .children(tiles)
    }

    // A style keeps nothing of the old look, only the words and the place.
    fn choose_title_style(
        &mut self,
        style: TitleStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Target::Title(title)) = self.target(cx) {
            let title = Title {
                style,
                scale_percent: 100,
                look: TextLook::default(),
                ..title
            };
            self.update_title(title, window, cx);
        }
    }

    fn choose_caption_style(
        &mut self,
        style: CaptionStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let operation = match self.target(cx) {
            Some(Target::Phrase(caption)) if !self.is_for_all => {
                let is_own = style != session.video().caption_style;
                Operation::UpdateCaption {
                    video_id,
                    caption: Caption {
                        style: is_own.then_some(style),
                        look: None,
                        ..caption
                    },
                }
            }
            _ => Operation::SetCaptionStyle {
                video_id,
                style,
                look: TextLook::default(),
            },
        };
        self.commit(None, operation, window, cx);
    }

    /// A click that changes the look.
    fn on_click(
        &self,
        edit: impl Fn(&mut TextLook, &TextLook) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |view, _, window, cx| view.change(None, edit.clone(), window, cx))
    }

    fn stepper(
        &self,
        id: &'static str,
        name: &'static str,
        value: String,
        edit: impl Fn(&mut TextLook, &TextLook, i64) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.weak_entity();
        stepper(id, name, value, move |sign, window, cx| {
            let edit = edit.clone();
            let _ = view.update(cx, |view, cx| {
                view.change(None, |look, shown| edit(look, shown, sign), window, cx);
            });
        })
    }

    fn toggles(&self, look: &TextLook, cx: &mut Context<Self>) -> Div {
        let is_bold = look.weight.is_some_and(|weight| weight >= BOLD);
        let marks = [
            (tr("B", "Ж"), tr("Bold", "Жирный"), is_bold),
            (
                tr("I", "К"),
                tr("Italic", "Курсив"),
                look.is_italic == Some(true),
            ),
            (
                tr("U", "Ч"),
                tr("Underline", "Подчёркнутый"),
                look.is_underlined == Some(true),
            ),
            (
                tr("AA", "АА"),
                tr("Capitals", "Все прописные"),
                look.is_uppercase == Some(true),
            ),
        ];
        let marks = marks
            .into_iter()
            .enumerate()
            .map(|(index, (mark, name, is_on))| {
                let edit = move |look: &mut TextLook, _: &TextLook| match index {
                    0 => look.weight = Some(if is_on { REGULAR } else { BOLD }),
                    1 => look.is_italic = Some(!is_on),
                    2 => look.is_underlined = Some(!is_on),
                    _ => look.is_uppercase = Some(!is_on),
                };
                // Each mark shows what it does.
                toggle(("text-mark", index), name, is_on)
                    .font_weight(FontWeight::MEDIUM)
                    .when(index == 0, |mark| mark.font_weight(FontWeight::BOLD))
                    .when(index == 1, |mark| mark.italic().font_family("Inter"))
                    .when(index == 2, |mark| mark.underline())
                    .on_click(self.on_click(edit, cx))
                    .child(mark)
            })
            .collect::<Vec<_>>();
        let alignments = [
            (
                Alignment::Left,
                "align-left",
                tr("Align left", "По левому краю"),
            ),
            (
                Alignment::Center,
                "align-center",
                tr("Align center", "По центру"),
            ),
            (
                Alignment::Right,
                "align-right",
                tr("Align right", "По правому краю"),
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (alignment, mark, name))| {
            let is_on = look.alignment == Some(alignment);
            let color = if is_on { theme::text() } else { theme::muted() };
            let edit = move |look: &mut TextLook, _: &TextLook| look.alignment = Some(alignment);
            toggle(("text-alignment", index), name, is_on)
                .on_click(self.on_click(edit, cx))
                .child(icon(mark, px(16.0), color))
        })
        .collect::<Vec<_>>();

        div()
            .mt(px(12.0))
            .flex()
            .justify_between()
            .child(toggle_group(4).children(marks))
            .child(toggle_group(3).children(alignments))
    }

    fn swatches(&self, look: &TextLook, cx: &mut Context<Self>) -> Div {
        let current = color_of(look, Paint::Letters);
        let swatches = SWATCHES
            .into_iter()
            .enumerate()
            .map(|(index, (color, english, russian))| {
                let is_current = color == current;
                let edit = move |look: &mut TextLook, shown: &TextLook| {
                    set_color(look, shown, Paint::Letters, color)
                };
                swatch_ring(is_current).child(
                    button(("text-color", index), tr(english, russian))
                        .aria_selected(is_current)
                        .rounded(px(10.0))
                        .on_click(self.on_click(edit, cx))
                        .child(color_circle(rgb(color))),
                )
            })
            .collect::<Vec<_>>();
        let is_own = SWATCHES.iter().all(|(color, ..)| *color != current);
        let own = picker_chip(
            &self.colors[Paint::Letters as usize],
            tr("Own color", "Свой цвет"),
            rainbow(),
        );

        div()
            .mt(px(8.0))
            .flex()
            .justify_between()
            .children(swatches)
            .child(swatch_ring(is_own).child(own))
    }

    /// The closed row of a group, with its name and what it holds.
    fn fold(
        &self,
        fold: Fold,
        name: &'static str,
        value: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let is_open = self.unfolded[fold as usize];
        let chevron = if is_open {
            "chevron-down"
        } else {
            "chevron-right"
        };

        plain_button(("text-fold", fold as usize), name)
            .aria_expanded(is_open)
            .w_full()
            .h(px(FOLD_HEIGHT))
            .mt(px(8.0))
            .justify_between()
            .rounded(px(0.0))
            .border_t_1()
            .border_color(theme::line())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.unfolded[fold as usize] = !is_open;
                cx.notify();
            }))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(theme::muted())
                    .child(div().min_w_0().truncate().child(value))
                    .child(icon(chevron, px(14.0), theme::muted())),
            )
    }

    fn effects(&self, look: &TextLook, cx: &mut Context<Self>) -> Vec<Div> {
        effect_rows()
            .into_iter()
            .map(|(paint, name, id)| {
                let amount = amount_of(look, paint);
                let is_on = is_effect_on(look, paint);
                let chip = is_on.then(|| {
                    let face = color_circle(rgb(color_of(look, paint)));
                    picker_chip(&self.colors[paint as usize], name, face).into_any_element()
                });
                let value = amount.map(|amount| {
                    let value = match paint {
                        Paint::Outline => decimal(f64::from(amount) / 10.0),
                        Paint::Plate => format!("{amount}%"),
                        _ => amount.to_string(),
                    };
                    let edit = move |look: &mut TextLook, shown: &TextLook, sign: i64| {
                        step_amount(look, shown, paint, sign)
                    };
                    self.stepper(id, name, value, edit, cx).into_any_element()
                });
                let edit = move |look: &mut TextLook, shown: &TextLook| {
                    switch_effect(look, shown, paint, !is_on)
                };

                switch_row(
                    ("text-effect", paint as usize),
                    name,
                    is_on,
                    chip.into_iter().chain(value),
                    self.on_click(edit, cx),
                )
            })
            .collect()
    }

    fn scope(&self, target: &Target, cx: &mut Context<Self>) -> Option<AnyElement> {
        match target {
            Target::Title(_) => return None,
            Target::Track => {
                let name = label(tr("All phrases", "Все фразы"));
                return Some(div().mb(px(8.0)).child(name).into_any_element());
            }
            Target::Phrase(_) => {}
        }

        let view = cx.weak_entity();
        let choose = move |index: usize, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |view, cx| {
                view.is_for_all = index == 1;
                view.history.close();
                view.refresh(window, cx);
                cx.notify();
            });
        };
        let options = [
            tr("This phrase", "Эта фраза"),
            tr("All phrases", "Все фразы"),
        ];
        let selected = usize::from(self.is_for_all);

        let reset = match target {
            Target::Phrase(caption)
                if !self.is_for_all && (caption.look.is_some() || caption.style.is_some()) =>
            {
                Some(self.reset_phrase(cx))
            }
            _ => None,
        };

        Some(
            div()
                .mb(px(12.0))
                .child(Segmented::new("caption-scope", options, selected, choose))
                .children(reset)
                .into_any_element(),
        )
    }

    /// The buttons that move the ends of a title to the playhead.
    fn timing(&self, cx: &mut Context<Self>) -> AnyElement {
        let start_here = quiet_button("title-start", tr("Start here", "Начать здесь")).on_click(
            cx.listener(move |view, _, window, cx| {
                let Some(Target::Title(title)) = view.target(cx) else {
                    return;
                };
                let frame = view.session.read(cx).playback.read(cx).frame();
                let end = title.start + title.duration;
                if frame < end {
                    let title = Title {
                        start: frame,
                        duration: end - frame,
                        ..title
                    };
                    view.update_title(title, window, cx);
                }
            }),
        );
        let end_here = quiet_button("title-end", tr("End here", "Закончить здесь")).on_click(
            cx.listener(move |view, _, window, cx| {
                let Some(Target::Title(title)) = view.target(cx) else {
                    return;
                };
                let frame = view.session.read(cx).playback.read(cx).frame();
                if frame >= title.start {
                    let title = Title {
                        duration: frame - title.start + 1,
                        ..title
                    };
                    view.update_title(title, window, cx);
                }
            }),
        );

        div()
            .mt(px(8.0))
            .flex()
            .justify_between()
            .child(start_here)
            .child(end_here)
            .into_any_element()
    }
}

impl Render for TextProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div()
            .id("properties")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(16.0))
            .pt(px(4.0))
            .pb(px(24.0));
        let Some(target) = self.target(cx) else {
            return content;
        };

        let look = self.shown_look(&target, cx);
        let size = look.size.unwrap_or_default();
        let letter_spacing = look.letter_spacing.unwrap_or_default();
        let line_spacing = look.line_spacing.unwrap_or(100);
        let size_stepper = self.stepper(
            "text-size",
            tr("Size", "Размер"),
            size.to_string(),
            |look, shown, sign| {
                look.size = Some(stepped(shown.size.unwrap_or_default(), sign * SIZE_STEP));
                *look = look.clamped();
            },
            cx,
        );
        let letters = self.stepper(
            "letter-spacing",
            tr("Letter spacing", "Между буквами"),
            decimal(f64::from(letter_spacing) / 10.0),
            |look, shown, sign| {
                let spacing = i64::from(shown.letter_spacing.unwrap_or_default());
                look.letter_spacing = i32::try_from(spacing + sign * LETTER_STEP).ok();
                *look = look.clamped();
            },
            cx,
        );
        let lines = self.stepper(
            "line-spacing",
            tr("Line spacing", "Между строками"),
            format!("{line_spacing}%"),
            |look, shown, sign| {
                let spacing = shown.line_spacing.unwrap_or(100);
                look.line_spacing = Some(stepped(spacing, sign * PERCENT_STEP));
                *look = look.clamped();
            },
            cx,
        );
        let effect_names: Vec<&str> = effect_rows()
            .into_iter()
            .filter(|&(paint, ..)| is_effect_on(&look, paint))
            .map(|(_, name, _)| name)
            .collect();
        let effect_names = if effect_names.is_empty() {
            tr("None", "Нет").to_owned()
        } else {
            effect_names.join(", ")
        };
        let spacing = format!(
            "{} {} {line_spacing}%",
            decimal(f64::from(letter_spacing) / 10.0),
            tr("and", "и"),
        );
        let time = match &target {
            Target::Title(title) => {
                let frame_rate = self.session.read(cx).video().frame_rate;
                let end = title.start + title.duration;
                Some(span_text(frame_rate, title.start, end))
            }
            _ => None,
        };
        let column = |name: &'static str, control: Div| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(label(name))
                .child(control)
        };
        let words = Self::words_of(&target).map(|_| {
            let field = Textarea::new(&self.words)
                .aria_label(tr("Text", "Текст"))
                .appearance(false)
                .rounded(px(8.0))
                .bg(theme::raised())
                .px(px(2.0))
                .py(px(4.0))
                .text_size(px(12.0));

            div()
                // Leaving keeps the words; the editor takes the lost focus back.
                .on_action(cx.listener(|_, _: &Escape, window, cx| window.blur(cx)))
                .relative()
                .child(field)
                .child(field_ring(&self.words, 8.0))
        });
        let timing = match &target {
            Target::Title(_) => Some(self.timing(cx)),
            _ => None,
        };

        let settings = (!matches!(target, Target::Title(_))).then(|| self.caption_settings(cx));
        let keys = match &target {
            Target::Title(_) => None,
            Target::Phrase(caption) => Some(self.key_words(Some(caption), cx)),
            Target::Track => Some(self.key_words(None, cx)),
        };
        let content = content.text_size(px(12.0));
        let content = match &target {
            Target::Title(title) => {
                let tabs = self.title_tabs(cx);
                let content = content.child(revealed("title-tabs", &self.scroll, tabs));
                if self.is_animating {
                    return content.child(self.animation_tab(title, cx));
                }
                content
            }
            _ => content,
        };
        let head = rows("text-head", &self.scroll)
            .children(self.scope(&target, cx))
            .children(words)
            .children(keys);
        let styles = self.style_tiles(&target, cx);
        let body = rows("text-body", &self.scroll)
            .children(settings)
            .child(
                div()
                    .mt(px(16.0))
                    .mb(px(4.0))
                    .child(label(tr("Font", "Шрифт"))),
            )
            .child(
                field()
                    .relative()
                    .child(
                        Select::new(&self.font)
                            .px(px(12.0))
                            .appearance(false)
                            .accessibility_label(tr("Font", "Шрифт"))
                            .menu_max_h(px(FONT_MENU_HEIGHT)),
                    )
                    .child(field_ring(&self.font, 8.0)),
            )
            .child(
                div()
                    .mt(px(12.0))
                    .flex()
                    .gap(px(10.0))
                    .child(column(tr("Size", "Размер"), size_stepper))
                    .child(column(
                        tr("Weight", "Толщина"),
                        field()
                            .relative()
                            .child(
                                Select::new(&self.weight)
                                    .px(px(12.0))
                                    .appearance(false)
                                    .accessibility_label(tr("Weight", "Толщина")),
                            )
                            .child(field_ring(&self.weight, 8.0)),
                    )),
            )
            .child(self.toggles(&look, cx))
            .child(div().mt(px(16.0)).child(label(tr("Color", "Цвет"))))
            .child(self.swatches(&look, cx))
            .child(self.fold(Fold::Effects, tr("Effects", "Эффекты"), effect_names, cx))
            .children(
                self.unfolded[Fold::Effects as usize]
                    .then(|| self.effects(&look, cx))
                    .into_iter()
                    .flatten(),
            )
            .child(self.fold(Fold::Spacing, tr("Spacing", "Интервалы"), spacing, cx))
            .children(
                self.unfolded[Fold::Spacing as usize]
                    .then(|| row(tr("Letter spacing", "Между буквами")).child(letters)),
            )
            .children(
                self.unfolded[Fold::Spacing as usize]
                    .then(|| row(tr("Line spacing", "Между строками")).child(lines)),
            )
            .children(time.map(|time| self.fold(Fold::Time, tr("Time", "Время"), time, cx)))
            .children(timing.filter(|_| self.unfolded[Fold::Time as usize]));

        content.child(head).child(styles).child(body)
    }
}

fn effect_rows() -> [(Paint, &'static str, &'static str); 5] {
    [
        (Paint::Outline, tr("Outline", "Обводка"), "outline-amount"),
        (Paint::Shadow, tr("Shadow", "Тень"), "shadow-amount"),
        (Paint::Glow, tr("Glow", "Свечение"), "glow-amount"),
        (Paint::Plate, tr("Background", "Фон"), "plate-amount"),
        (Paint::Gradient, tr("Gradient", "Градиент"), ""),
    ]
}

fn is_effect_on(look: &TextLook, paint: Paint) -> bool {
    match paint {
        Paint::Gradient => look.gradient.is_some(),
        _ => amount_of(look, paint).is_some(),
    }
}

fn tile(index: usize, name: &'static str, is_current: bool) -> gpui::Stateful<gpui::Div> {
    plain_button(("text-style", index), name)
        .aria_selected(is_current)
        .w(px(TILE_WIDTH))
        .h(px(TILE_HEIGHT))
        .justify_center()
        .bg(theme::raised())
        .hover(|tile| tile.bg(theme::track()))
        .border_2()
        .border_color(if is_current {
            theme::white()
        } else {
            gpui::transparent_black()
        })
}
