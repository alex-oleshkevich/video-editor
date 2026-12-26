use std::ops::Range;

use editor_core::{CaptionId, Operation, TitleId};
use editor_engine::{Letter, caption_layer};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, MouseDownEvent, ParentElement, Pixels, Point, Styled,
    Subscription, Window, div, point, px, size,
};
use gpui_component::Theme;
use gpui_component::input::{CursorBlink, Escape, InputEvent, Textarea, TextareaState};

use super::{FRAME_PADDING, Item, PreviewView};
use crate::session::CaptionSelection;
use crate::theme;

const CARET_WIDTH: Pixels = px(2.0);
const OUTLINE_WIDTH: Pixels = px(2.0);
const OUTLINE_RADIUS: Pixels = px(4.0);
const SELECTION_OPACITY: f32 = 0.45;
const INPUT_WIDTH: Pixels = px(300.0);

#[derive(Clone, Copy, PartialEq)]
pub(in crate::editor) enum Target {
    Title(TitleId),
    Caption(CaptionId),
}

pub(super) struct InPlace {
    target: Target,
    input: Entity<TextareaState>,
    /// The length of the history before the first letter, so that Esc takes back only its own step.
    steps_before: usize,
    anchor: usize,
    pub(super) is_selecting: bool,
    focus_before: Option<FocusHandle>,
    _changed: [Subscription; 2],
}

pub(super) struct Marks {
    pub outline: Bounds<Pixels>,
    pub selection: Vec<Bounds<Pixels>>,
    pub caret: Bounds<Pixels>,
}

impl Marks {
    pub(super) fn paint(self, window: &mut Window) {
        for area in self.selection {
            let color = theme::accent().opacity(SELECTION_OPACITY);
            window.paint_quad(gpui::fill(area, color));
        }
        let border = gpui::BorderStyle::Solid;
        window.paint_quad(gpui::quad(
            self.outline,
            OUTLINE_RADIUS,
            gpui::transparent_black(),
            OUTLINE_WIDTH,
            theme::accent(),
            border,
        ));
        window.paint_quad(gpui::fill(self.caret, theme::white()));
    }
}

impl PreviewView {
    pub(in crate::editor) fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let target = if let Some(title) = session.selected_title() {
            Target::Title(title.title_id)
        } else if let Some(CaptionSelection::Phrase(caption_id)) = session.selected_captions() {
            Target::Caption(caption_id)
        } else {
            return;
        };
        self.start_editing(target, None, window, cx);
    }

    pub(super) fn start_editing(
        &mut self,
        target: Target,
        click: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_editing(false, window, cx);
        let Some((text, frames)) = self.stored(target, cx) else {
            return;
        };
        let titles = &self.session.read(cx).video().titles;
        let title = titles
            .iter()
            .find(|title| Target::Title(title.title_id) == target);
        let frame = self.playback.read(cx).frame();
        let is_at_rest = title.is_none_or(|title| title.is_at_rest(frame - title.start));
        let settled = title.map_or(frames.start, |title| title.settled_frame());

        self.playback.update(cx, |playback, cx| {
            if playback.is_playing() {
                playback.toggle(window, cx);
            }
            if !frames.contains(&frame) || !is_at_rest {
                playback.seek(settled, window, cx);
            }
        });

        // The hidden cursor would redraw the window each time it blinks.
        set_cursor_blink(CursorBlink::steady(), cx);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .submit_on_enter(true)
                .auto_grow(1, 4)
        });
        input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
        let changed = [
            cx.observe(&input, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &input,
                window,
                |preview, _, event, window, cx| match event {
                    InputEvent::Change => preview.typed(window, cx),
                    InputEvent::PressEnter { shift: false, .. } => {
                        preview.finish_editing(true, window, cx);
                    }
                    InputEvent::Blur => preview.finish_editing(false, window, cx),
                    _ => {}
                },
            ),
        ];
        let focus_before = window.focused(cx);
        window.focus(&input.focus_handle(cx), cx);

        self.editing = Some(InPlace {
            target,
            input: input.clone(),
            steps_before: self.session.read(cx).applied_steps(),
            anchor: 0,
            is_selecting: false,
            focus_before,
            _changed: changed,
        });
        let selected = match click {
            Some(click) => word_at(&text, self.offset_at(click, cx)),
            None => 0..text.len(),
        };
        input.update(cx, |input, cx| input.set_selected_range(selected, cx));
        cx.notify();
    }

    pub(super) fn finish_editing(
        &mut self,
        restores_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editing) = self.editing.take() else {
            return;
        };
        set_cursor_blink(CursorBlink::default(), cx);
        if restores_focus && let Some(focus) = editing.focus_before {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn cancel_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let steps_before = editing.steps_before;
        self.session.update(cx, |session, cx| {
            if session.applied_steps() > steps_before {
                session.cancel_open_step(window, cx);
            }
        });
        self.finish_editing(true, window, cx);
    }

    fn stored(&self, target: Target, cx: &Context<Self>) -> Option<(String, Range<i64>)> {
        let video = self.session.read(cx).video();
        match target {
            Target::Title(title_id) => video
                .titles
                .iter()
                .find(|title| title.title_id == title_id)
                .map(|title| {
                    let end = title.start + title.duration;
                    (title.text.clone(), title.start..end)
                }),
            Target::Caption(caption_id) => video
                .captions
                .iter()
                .find(|caption| caption.caption_id == caption_id)
                .map(|caption| {
                    let end = caption.start + caption.duration;
                    (caption.text.clone(), caption.start..end)
                }),
        }
    }

    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = &self.editing else {
            return;
        };
        let (target, steps_before) = (editing.target, editing.steps_before);
        let text = editing.input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }

        self.session.update(cx, |session, cx| {
            let video_id = session.video_id();
            let video = session.video();
            let operation = match target {
                Target::Title(title_id) => video
                    .titles
                    .iter()
                    .find(|title| title.title_id == title_id)
                    .filter(|title| title.text != text.trim())
                    .map(|title| {
                        let mut title = title.clone();
                        title.text = text;
                        Operation::UpdateTitle { video_id, title }
                    }),
                Target::Caption(caption_id) => video
                    .captions
                    .iter()
                    .find(|caption| caption.caption_id == caption_id)
                    .filter(|caption| caption.text != text.trim())
                    .map(|caption| {
                        let mut caption = caption.clone();
                        caption.text = text;
                        Operation::UpdateCaption { video_id, caption }
                    }),
            };
            let Some(operation) = operation else {
                return;
            };
            if session.applied_steps() > steps_before {
                session.apply_drag(operation, window, cx);
            } else {
                session.apply(operation, window, cx);
            }
        });
    }

    fn letters(&mut self, cx: &Context<Self>) -> Option<(Vec<Letter>, Bounds<Pixels>)> {
        let target = self.editing.as_ref()?.target;
        let (width, height) = self.place_in_pixels();
        let (mut letters, outline) = match target {
            Target::Title(title_id) => {
                let title = self
                    .session
                    .read(cx)
                    .video()
                    .titles
                    .iter()
                    .find(|title| title.title_id == title_id)?
                    .clone();
                let letters = self.ruler.title_letters(&title, width, height);
                (letters, self.item_box(&Item::Title(title)))
            }
            Target::Caption(caption_id) => {
                let (shown_id, outline) = self.caption_box(cx)?;
                if shown_id != caption_id {
                    return None;
                }
                let frame = self.playback.read(cx).frame();
                let video = self.session.read(cx).video();
                let layer = caption_layer(video, frame)?;
                let letters = self.ruler.caption_letters(&layer, width, height);
                (letters, outline.dilate(FRAME_PADDING))
            }
        };
        for letter in &mut letters {
            letter.x += f32::from(self.place.origin.x);
            letter.y += f32::from(self.place.origin.y);
        }

        Some((letters, outline))
    }

    pub(super) fn marks(&mut self, cx: &Context<Self>) -> Option<Marks> {
        let (letters, outline) = self.letters(cx)?;
        let input = self.editing.as_ref()?.input.read(cx);
        let selected = input.selected_range();
        let area = |letter: &Letter| {
            Bounds::new(
                point(px(letter.x), px(letter.y)),
                size(px(letter.width), px(letter.height)),
            )
        };
        let selection = letters
            .iter()
            .filter(|letter| letter.bytes.start < selected.end && letter.bytes.end > selected.start)
            .map(area)
            .collect();

        Some(Marks {
            outline,
            selection,
            caret: caret(&letters, input.cursor(), outline),
        })
    }

    fn offset_at(&mut self, position: Point<Pixels>, cx: &Context<Self>) -> usize {
        let Some((letters, _)) = self.letters(cx) else {
            return 0;
        };
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        let distance = |letter: &&Letter| {
            let above = (letter.y - y).max(y - letter.y - letter.height).max(0.0);
            let aside = (letter.x - x).max(x - letter.x - letter.width).max(0.0);
            (above, aside)
        };

        letters
            .iter()
            .min_by(|one, other| {
                let (one, other) = (distance(one), distance(other));
                one.0.total_cmp(&other.0).then(one.1.total_cmp(&other.1))
            })
            .map_or(0, |letter| {
                if x < letter.x + letter.width / 2.0 {
                    letter.bytes.start
                } else {
                    letter.bytes.end
                }
            })
    }

    pub(super) fn press_in_text(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let inside = self
            .letters(cx)
            .is_some_and(|(_, outline)| outline.contains(&event.position));
        if !inside {
            self.finish_editing(false, window, cx);
            return false;
        }

        // The input keeps the focus, or it would end the editing.
        window.prevent_default();
        let at = self.offset_at(event.position, cx);
        let Some(editing) = &mut self.editing else {
            return false;
        };
        let input = editing.input.clone();
        let cursor = input.read(cx).cursor();
        if !event.modifiers.shift {
            editing.anchor = at;
        } else {
            editing.anchor = cursor;
        }
        editing.is_selecting = event.click_count == 1;
        let anchor = editing.anchor;

        let range = if event.click_count > 1 {
            word_at(input.read(cx).value().as_ref(), at)
        } else {
            anchor.min(at)..anchor.max(at)
        };
        let is_reversed = at < anchor;
        input.update(cx, |input, cx| {
            input.set_selected_range_with_direction(range, is_reversed, cx);
        });
        true
    }

    pub(super) fn drag_in_text(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.offset_at(position, cx);
        let Some(editing) = &self.editing else {
            return;
        };
        let anchor = editing.anchor;
        editing.input.update(cx, |input, cx| {
            let range = anchor.min(at)..anchor.max(at);
            input.set_selected_range_with_direction(range, at < anchor, cx);
        });
    }

    /// The input that takes the keys. It is clipped away: the picture shows the text.
    pub(super) fn hidden_input(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let input = &self.editing.as_ref()?.input;

        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .w(INPUT_WIDTH)
                .h(px(0.0))
                .overflow_hidden()
                .on_action(cx.listener(|preview, _: &Escape, window, cx| {
                    preview.cancel_editing(window, cx);
                }))
                .child(Textarea::new(input))
                .into_any_element(),
        )
    }
}

fn caret(letters: &[Letter], at: usize, outline: Bounds<Pixels>) -> Bounds<Pixels> {
    let starts = letters.iter().find(|letter| letter.bytes.start == at);
    let ends = letters.iter().rev().find(|letter| letter.bytes.end <= at);
    let (x, y, height) = match (starts, ends) {
        (Some(letter), _) => (letter.x, letter.y, letter.height),
        (None, Some(letter)) => (letter.x + letter.width, letter.y, letter.height),
        (None, None) => letters.first().map_or_else(
            || {
                let middle = outline.center();
                let height = f32::from(outline.size.height);
                (
                    f32::from(middle.x),
                    f32::from(middle.y) - height / 2.0,
                    height,
                )
            },
            |letter| (letter.x, letter.y, letter.height),
        ),
    };

    Bounds::new(
        point(px(x) - CARET_WIDTH / 2.0, px(y)),
        size(CARET_WIDTH, px(height)),
    )
}

fn word_at(text: &str, at: usize) -> Range<usize> {
    let at = at.min(text.len());
    let start = text[..at].rfind(char::is_whitespace).map_or(0, |space| {
        space + text[space..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[at..]
        .find(char::is_whitespace)
        .map_or(text.len(), |space| at + space);

    start..end
}

fn set_cursor_blink(blink: CursorBlink, cx: &mut App) {
    Theme::global_mut(cx).cursor_blink = blink;
    Theme::sync_base(cx);
}
