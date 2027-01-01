use editor_core::{Brief, MAX_BRIEF_CHARS, Operation, VideoId};
use gpui::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, div, prelude::*, px,
};
use gpui_component::input::{IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};

use super::property_parts::{History, label};
use crate::language::tr;
use crate::session::Session;
use crate::theme;

// A longer text scrolls in its field, so that the three of them stay in the panel.
const FIELD_ROWS: usize = 4;

/// The three fields of the project brief. A field is saved on Enter, when it is left, and before
/// the project or the window closes.
pub struct BriefFields {
    session: Entity<Session>,
    inputs: [Entity<TextareaState>; 3],
    /// What the fields last took from the project. Only a field the person changed is saved, so
    /// one they did not touch never writes over a newer brief of the agent.
    shown: [String; 3],
    /// Fields saved in a row make one step, so filling the brief is undone at once.
    history: History<VideoId>,
    _changed: Vec<Subscription>,
}

fn texts(brief: Option<&Brief>) -> [String; 3] {
    brief.map_or_else(Default::default, |brief| {
        [
            brief.audience.clone(),
            brief.goal.clone(),
            brief.tone.clone(),
        ]
    })
}

impl BriefFields {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let shown = texts(session.read(cx).project().brief.as_ref());
        let placeholders = [
            tr("Who watches", "Кто смотрит"),
            tr("What they should do", "Что зритель должен сделать"),
            tr("How you talk to them", "Как с ним говорить"),
        ];
        let inputs: [Entity<TextareaState>; 3] = std::array::from_fn(|index| {
            cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, FIELD_ROWS)
                    .submit_on_enter(true)
                    .placeholder(placeholders[index])
                    .default_value(shown[index].clone())
            })
        });

        let mut changed = vec![cx.observe_in(&session, window, Self::follow)];
        for input in &inputs {
            changed.push(cx.subscribe_in(
                input,
                window,
                |fields, _, event, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } | InputEvent::Blur => {
                        fields.save(window, cx);
                    }
                    // For the warning about the length.
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            ));
        }

        Self {
            session,
            inputs,
            shown,
            history: History::default(),
            _changed: changed,
        }
    }

    fn follow(&mut self, _: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_stored(false, window, cx);
    }

    /// Puts the stored brief into the fields. Unless it was just saved, what the person is typing
    /// stays, and wins when they leave the field.
    fn show_stored(&mut self, is_saved: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stored = texts(self.session.read(cx).project().brief.as_ref());
        for ((input, shown), text) in self.inputs.iter().zip(&mut self.shown).zip(stored) {
            let typed = input.read(cx).value();
            if (is_saved || typed == *shown) && typed != text {
                input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
            }
            *shown = text;
        }
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let saved = session.project().brief.clone().unwrap_or_default();
        let mut brief = saved.clone();
        let fields = [&mut brief.audience, &mut brief.goal, &mut brief.tone];
        for ((input, shown), field) in self.inputs.iter().zip(&self.shown).zip(fields) {
            let typed = input.read(cx).value();
            if typed != *shown {
                // A pasted tab is not something the person can see and remove.
                let line = typed.replace(char::is_control, " ");
                *field = line.trim().chars().take(MAX_BRIEF_CHARS).collect();
            }
        }

        if brief != saved {
            let edit = Operation::SetBrief { video_id, brief };
            self.history
                .apply(&self.session, Some(video_id), edit, window, cx);
        }
        // The fields show what was stored: trimmed, cut, without keys and paths.
        self.show_stored(true, window, cx);
    }
}

impl Render for BriefFields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let names = [
            tr("Audience", "Аудитория"),
            tr("Goal", "Цель"),
            tr("Tone", "Тон"),
        ];

        let too_long = self
            .inputs
            .each_ref()
            .map(|input| input.read(cx).value().trim().chars().count() > MAX_BRIEF_CHARS);

        div()
            .px(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            // A text area takes Tab for indents: here it goes to the next field.
            .capture_action(|_: &IndentInline, window, cx| {
                window.focus_next(cx);
                cx.stop_propagation();
            })
            .capture_action(|_: &OutdentInline, window, cx| {
                window.focus_prev(cx);
                cx.stop_propagation();
            })
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("Project brief", "Бриф проекта")),
            )
            .child(div().text_color(theme::muted()).child(tr(
                "The agent reads it for every video of the project.",
                "Агент читает его для каждого ролика проекта.",
            )))
            .children(names.into_iter().zip(&self.inputs).zip(too_long).map(
                |((name, input), is_too_long)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(label(name))
                        .child(Textarea::new(input).aria_label(name))
                        .when(is_too_long, |field| {
                            field.child(div().text_color(theme::muted()).child(tr(
                                "Only the first 300 characters are kept",
                                "Сохранятся только первые 300 знаков",
                            )))
                        })
                },
            ))
    }
}
