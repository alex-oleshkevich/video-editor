mod permission_card;
mod review_panel;
mod shot_card;

use std::collections::HashSet;
use std::sync::Arc;

use editor_agent::{AgentFailure, MAX_REQUEST_FILES, Refused, Scope, dollars};
use editor_core::MediaId;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FontWeight, ImageSource, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, Render, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, WeakEntity, Window, div, img,
    prelude::FluentBuilder as _, px,
};
use gpui_component::Size;
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_component::label::Label;
use gpui_component::text::{MarkdownExtensions, TextView};

use super::created::{
    act_button, aside_note, cost_increased, earlier_charge, question, show_clip, show_version,
    use_variant, variant_picture,
};
use super::history_text::EditKind;
use crate::app::Workspace;
use crate::assistant::{
    Assistant, Exchange, PlanState, Problem, RAISE_MICRO_DOLLARS, StepKind, THOROUGHNESS,
    TurnState, Watching,
};
use crate::creation::{self, Change as ClipChange, Jobs, State};
use crate::language::{Language, tr};
use crate::parts::{
    Segmented, field_ring, icon, plain_button, primary_button, quiet_button, spinner, switch,
};
use crate::session::{Panel, Session};
use crate::settings::{AgentKind, Page, Settings, model_picker};
use crate::theme;

const INPUT_LINES: usize = 6;
const STEP_HEIGHT: f32 = 32.0;
const STEP_PICTURE_WIDTH: f32 = 28.0;
const STEP_PICTURE_HEIGHT: f32 = 50.0;
const MICRO_DOLLARS_PER_CENT: i64 = 10_000;
const VARIANT_SIZE: (f32, f32) = (92.0, 164.0);

#[derive(Clone, Copy)]
enum Answer {
    Raise,
    Cheaper,
    Finish,
    Allow,
    Refuse,
    Settings,
    Models,
    Continue,
}

pub struct ChatView {
    session: Entity<Session>,
    workspace: WeakEntity<Workspace>,
    assistant: Entity<Assistant>,
    message: Entity<TextareaState>,
    scroll: ScrollHandle,
    jobs: Entity<Jobs>,
    /// The variant the person marked in the row under a reply.
    chosen: Option<MediaId>,
    /// The long blocks of the permission questions that the person opened.
    unfolded: HashSet<(usize, usize)>,
    /// The newest change this chat has put side by side with what was there.
    compared: Option<MediaId>,
    _subscriptions: [Subscription; 4],
}

impl ChatView {
    pub fn assistant(&self) -> &Entity<Assistant> {
        &self.assistant
    }

    pub fn new(
        session: Entity<Session>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved = session.update(cx, |session, _| std::mem::take(&mut session.restored_chat));
        let assistant = cx.new(|cx| Assistant::new(session.clone(), saved, cx));
        let idea = session.update(cx, |session, _| std::mem::take(&mut session.starting_idea));
        let message = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(1, INPUT_LINES)
                .submit_on_enter(true)
                .placeholder(tr("What should change?", "Что изменить?"));
            if !idea.is_empty() {
                input.set_value(idea, window, cx);
            }
            input
        });
        let jobs = creation::jobs(cx);
        let subscriptions = [
            cx.observe_in(&jobs, window, |chat, _, window, cx| {
                chat.compare_newest(window, cx);
                cx.notify();
            }),
            cx.observe(&assistant, |_, _, cx| cx.notify()),
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe_in(&message, window, |chat, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                    chat.send(window, cx);
                }
            }),
        ];

        Self {
            session,
            workspace,
            assistant,
            message,
            scroll: ScrollHandle::new(),
            jobs,
            chosen: None,
            unfolded: HashSet::new(),
            compared: None,
            _subscriptions: subscriptions,
        }
    }

    /// The changes of a clip that this chat's requests made, the newest first, with the
    /// message that asked for the newest.
    fn changes(&self, cx: &Context<Self>) -> (Option<usize>, Vec<(MediaId, ClipChange)>) {
        let folder = self.session.read(cx).folder();
        let video_id = self.session.read(cx).video_id();
        let tasks: Vec<String> = self
            .assistant
            .read(cx)
            .exchanges
            .iter()
            .map(Exchange::task_id)
            .collect();
        let mut asked_by = None;
        let mut changes: Vec<(MediaId, ClipChange)> = Vec::new();
        for job in self.jobs.read(cx).list.iter().rev() {
            let (State::Done { media_id, .. }, Some(change)) = (&job.state, &job.order.change)
            else {
                continue;
            };
            if job.folder != folder
                || change.video_id != video_id
                || change.is_extension
                || !change.is_placed
            {
                continue;
            }
            let exchange = tasks.iter().position(|task| *task == job.task_id);
            match changes.first() {
                Some((_, newest)) if newest.clip.clip_id != change.clip.clip_id => continue,
                Some(_) => {}
                None if exchange.is_none() => continue,
                None => asked_by = exchange,
            }
            changes.push((*media_id, change.clone()));
        }

        (asked_by, changes)
    }

    /// A change that was asked for here shows before and after as soon as it arrives.
    fn compare_newest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (_, changes) = self.changes(cx);
        let Some((media_id, change)) = changes.first() else {
            return;
        };
        if self.compared == Some(*media_id) {
            return;
        }
        self.compared = Some(*media_id);
        self.chosen = None;

        show_clip(&self.session, change.clip.clip_id, window, cx);
        self.session.update(cx, |session, cx| {
            session.compare = change.before.clone();
            cx.notify();
        });
    }

    fn stop_comparing(&self, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            session.compare = None;
            cx.notify();
        });
    }

    fn aside_notes(&self, exchange: &Exchange, cx: &Context<Self>) -> Vec<Div> {
        let session = self.session.read(cx);
        let folder = session.folder();
        let task_id = exchange.task_id();

        self.jobs
            .read(cx)
            .list
            .iter()
            .filter(|job| job.folder == folder && job.task_id == task_id)
            .filter_map(|job| match job.state {
                State::Done { aside, .. } => aside.map(|aside| (job, aside)),
                _ => None,
            })
            .map(|(job, aside)| aside_note(job, aside, session.project()).mt(px(20.0)))
            .collect()
    }

    /// The new videos made in variants. None is on the timeline: a click opens Media, where the
    /// person takes one from.
    fn new_variants(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let session = self.session.read(cx);
        let tiles: Vec<_> = self
            .jobs
            .read(cx)
            .new_variants(session.folder(), &exchange.task_id())
            .into_iter()
            .enumerate()
            .filter_map(|(at, media_id)| {
                let tile =
                    variant_picture(session, media_id, ("new-variant", at), VARIANT_SIZE, false)?;

                Some(tile.on_click(cx.listener(|chat, _, _, cx| {
                    chat.session.update(cx, |session, cx| {
                        session.panel = Some(Panel::Media);
                        cx.notify();
                    });
                })))
            })
            .collect();

        (!tiles.is_empty()).then(|| {
            div()
                .id(("new-variants", index))
                .mt(px(16.0))
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .children(tiles)
        })
    }

    /// The questions about a price that the jobs of this message wait on.
    fn questions(&self, exchange: &Exchange, cx: &Context<Self>) -> Vec<Div> {
        let folder = self.session.read(cx).folder();
        let task_id = exchange.task_id();

        self.jobs
            .read(cx)
            .list
            .iter()
            .filter(|job| job.folder == folder && job.task_id == task_id)
            .filter_map(|job| question(job, &self.jobs))
            .map(|card| card.mt(px(20.0)))
            .collect()
    }

    fn variants(&self, index: usize, cx: &Context<Self>) -> Option<Div> {
        let (asked_by, changes) = self.changes(cx);
        if asked_by != Some(index) {
            return None;
        }
        let (newest, _) = changes.first()?;
        let (_, original) = changes.last()?;
        let session = self.session.read(cx);
        let on_clip = session
            .video()
            .clips
            .iter()
            .find(|clip| clip.clip_id == original.clip.clip_id)
            .map(|clip| clip.media_id);
        let is_listed = |media_id: &MediaId| changes.iter().any(|(id, _)| id == media_id);
        let chosen = self.chosen.or(on_clip.filter(is_listed)).unwrap_or(*newest);
        let tiles: Vec<_> = changes
            .iter()
            .enumerate()
            .filter_map(|(index, (media_id, _))| {
                let media_id = *media_id;
                let tile = variant_picture(
                    session,
                    media_id,
                    ("chat-variant", index),
                    VARIANT_SIZE,
                    media_id == chosen,
                )?;

                Some(tile.on_click(cx.listener(move |chat, _, _, cx| {
                    chat.chosen = Some(media_id);
                    cx.notify();
                })))
            })
            .collect();
        let change = changes.iter().find(|(id, _)| *id == chosen)?.1.clone();
        let original = original.clone();

        let keep = tr("Keep", "Оставить");
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.0))
            .child(primary_button("keep-variant", keep).on_click(cx.listener(
                move |chat, _, window, cx| {
                    chat.stop_comparing(cx);
                    use_variant(&chat.session, chosen, &change, window, cx);
                },
            )))
            .child(
                act_button(
                    "restore-variant",
                    tr("Back to the original", "Вернуть как было"),
                )
                .on_click(cx.listener(move |chat, _, window, cx| {
                    chat.stop_comparing(cx);
                    chat.chosen = None;
                    let clip = original.clip.clone();
                    show_version(&chat.session, &original, clip, window, cx);
                })),
            );

        Some(
            div()
                .mt(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(div().flex().flex_wrap().gap(px(8.0)).children(tiles))
                .child(buttons),
        )
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.message.read(cx).value().trim().to_owned();
        if text.is_empty() || self.assistant.read(cx).is_busy() {
            return;
        }

        self.message
            .update(cx, |message, cx| message.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
        self.assistant
            .update(cx, |assistant, cx| assistant.send(text, window, cx));
    }

    fn exchange(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Div {
        let question = div().flex().justify_end().child(
            div()
                .id(("question", index))
                .min_w_0()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(theme::raised())
                .child(selectable(exchange.question.clone())),
        );
        let questions = self.questions(exchange, cx);
        // While it waits for the person there is nothing to wait for on their side.
        let steps = (exchange.is_busy() && questions.is_empty()).then(|| steps(exchange));
        let reply = (!exchange.reply.is_empty()).then(|| {
            div()
                .id(("reply", index))
                .mt(px(20.0))
                .line_height(px(22.0))
                .child(formatted(index, exchange.reply.clone().into()))
        });
        let assistant = self.assistant.read(cx);
        let advises_only = cx.global::<Settings>().advises_only;
        let suggestions = (index + 1 == assistant.exchanges.len()
            && exchange.state == TurnState::Done
            && reply.is_some()
            && !exchange.suggestions.is_empty())
        .then(|| {
            div().mt(px(12.0)).flex().flex_col().gap(px(4.0)).children(
                exchange
                    .suggestions
                    .iter()
                    .enumerate()
                    .map(|(index, suggestion)| {
                        let text: SharedString = suggestion.text.clone().into();
                        let reason: SharedString = suggestion.reason.clone().into();
                        let apply = advises_only.then(|| tr("Apply", "Применить"));
                        let label = match apply {
                            Some(apply) => format!("{apply}: {text}. {reason}"),
                            None => format!("{text}. {reason}"),
                        };
                        plain_button(("suggestion", index), label)
                            .flex_col()
                            .items_start()
                            .bg(theme::raised())
                            .hover(|style| style.bg(theme::track()))
                            .px(px(12.0))
                            .py(px(8.0))
                            .child(
                                div()
                                    .w_full()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text.clone()),
                            )
                            .child(div().w_full().text_color(theme::muted()).child(reason))
                            .children(apply.map(|apply| {
                                div()
                                    .mt(px(4.0))
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(apply)
                            }))
                            .on_click(cx.listener(move |chat, _, window, cx| {
                                chat.scroll.scroll_to_bottom();
                                chat.assistant.update(cx, |assistant, cx| {
                                    if !assistant.is_busy() {
                                        let text = text.to_string();
                                        assistant.apply_suggestion(text.clone(), text, window, cx);
                                    }
                                });
                            }))
                    }),
            )
        });

        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(question)
            .children(reply)
            .children(
                exchange
                    .price_increased
                    .map(|cost| div().child(cost_increased(cost))),
            )
            .children(self.variants(index, cx))
            .children(self.new_variants(index, exchange, cx))
            .children(steps)
            .children(questions)
            .children(self.aside_notes(exchange, cx))
            .children(self.change_row(index, exchange, cx))
            .children(exchange.export_notices.iter().map(|text| {
                div()
                    .mt(px(12.0))
                    .text_color(theme::muted())
                    .child(text.clone())
            }))
            .children(self.review_panel(exchange, cx))
            .children(self.shots(exchange, cx))
            .children(suggestions)
            .children(exchange.refused.map(|why| {
                div()
                    .mt(px(20.0))
                    .flex()
                    .gap(px(12.0))
                    .child(icon("warning", px(16.0), theme::text()).mt(px(3.0)))
                    .child(div().flex_1().min_w_0().child(refusal_text(why)))
            }))
            .children(self.permissions(exchange, cx))
            .children(self.stopped(index, exchange, cx))
            .children(problem(exchange))
            .children(self.settings_link(index, exchange, cx))
            .children(self.watching(index, exchange, cx))
            .children(self.plan(index, exchange, cx))
            .children(self.send_again(index, exchange, cx))
    }

    fn plan(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        let plan = exchange.plan.as_ref()?;
        let session = self.session.read(cx);
        let steps = plan.steps.iter().map(|step| {
            let picture = step.media_id.and_then(|media_id| {
                let time_base = session.project().media(media_id)?.time_base;
                let ticks = time_base.micros_to_ticks(step.at_ms.unwrap_or(0).saturating_mul(1000));

                session.filmstrip(media_id)?.at(ticks).cloned()
            });

            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .min_h(px(STEP_PICTURE_HEIGHT))
                .children(picture.map(|picture| {
                    img(picture)
                        .flex_none()
                        .w(px(STEP_PICTURE_WIDTH))
                        .h(px(STEP_PICTURE_HEIGHT))
                        .rounded(px(4.0))
                        .object_fit(ObjectFit::Cover)
                }))
                .child(div().min_w_0().child(step.text.clone()))
        });
        let card = div()
            .mt(px(16.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(steps);
        if self.assistant.read(cx).shown_plan(cx) != Some(index) {
            let was_not_run = plan.state == PlanState::Declined
                || (exchange.is_restored && plan.state == PlanState::Shown);
            let note = tr("This plan was not run", "Этот план не запускали");
            let note = div().text_color(theme::muted()).child(note);
            return Some(card.children(was_not_run.then_some(note)));
        }

        let chosen = THOROUGHNESS
            .iter()
            .position(|&each| each == plan.thoroughness)
            .unwrap_or(1);
        let names = [
            tr("Fast", "Быстро"),
            tr("Normal", "Обычно"),
            tr("Thorough", "Тщательно"),
        ];
        let assistant = self.assistant.downgrade();
        let choose = Segmented::new("thoroughness", names, chosen, move |choice, _, cx| {
            let _ = assistant.update(cx, |assistant, cx| {
                assistant.set_thoroughness(index, choice, cx);
            });
        });
        let price = match plan.price() {
            Some(price) => {
                let price = price_up(price);
                match Language::current() {
                    Language::English => format!("It will cost about {price}"),
                    Language::Russian => format!("Обойдётся примерно в {price}"),
                }
            }
            None if exchange.agent != AgentKind::BuiltIn => tr(
                "It runs on your agent's account: the price is not known in advance",
                "Работа идёт по учётной записи вашего агента: цена заранее неизвестна",
            )
            .to_owned(),
            None => tr(
                "The price is not known in advance",
                "Цена заранее неизвестна",
            )
            .to_owned(),
        };
        let thoroughness = div()
            .mt(px(8.0))
            .child(choose)
            .child(div().mt(px(12.0)).text_size(px(15.0)).child(price));
        let build = tr("Build", "Собрать");
        let change = tr("Change", "Изменить");

        Some(
            card.child(thoroughness).child(
                div()
                    .mt(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        primary_button(("build", index), build).on_click(cx.listener(
                            move |chat, _, window, cx| {
                                chat.scroll.scroll_to_bottom();
                                chat.assistant.update(cx, |assistant, cx| {
                                    assistant.agree_to_plan(index, build.to_owned(), window, cx);
                                });
                            },
                        )),
                    )
                    .child(
                        quiet_button(("change-plan", index), change).on_click(cx.listener(
                            move |chat, _, window, cx| {
                                chat.assistant.update(cx, |assistant, cx| {
                                    assistant.decline_plan(index, cx);
                                });
                                chat.message.update(cx, |input, cx| input.focus(window, cx));
                            },
                        )),
                    ),
            ),
        )
    }

    /// The offer to have the watching model describe source files, and what came of it.
    fn watching(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        let card = div().mt(px(20.0)).flex().flex_col().gap(px(4.0));
        match exchange.watching.as_ref()? {
            Watching::Offered(offer) => {
                let names = offer.names.join(", ");
                let price = price_up(offer.estimate_micro_dollars);
                let text = match Language::current() {
                    Language::English => format!(
                        "Describe what is in {names}? Small pictures from the scenes go to \
                         OpenRouter. About {price}"
                    ),
                    Language::Russian => format!(
                        "Описать, что в {names}? Маленькие кадры из сцен уйдут в OpenRouter. \
                         Около {price}"
                    ),
                };
                let allow = tr("Describe", "Описать");
                let decline = tr("Not now", "Не сейчас");

                Some(
                    card.child(div().mb(px(8.0)).child(text))
                        .child(
                            choice(("watch", index), allow)
                                .on_click(cx.listener(move |chat, _, _, cx| {
                                    chat.assistant.update(cx, |assistant, cx| {
                                        assistant.allow_watching(index, cx);
                                    });
                                }))
                                .child(allow),
                        )
                        .child(
                            choice(("not-watch", index), decline)
                                .on_click(cx.listener(move |chat, _, _, cx| {
                                    chat.assistant.update(cx, |assistant, cx| {
                                        assistant.decline_watching(index, cx);
                                    });
                                }))
                                .child(decline),
                        ),
                )
            }
            Watching::Looking(_) => Some(card.child(step_row(
                index,
                tr("Describing your videos", "Описываю ваши видео").into(),
                true,
            ))),
            Watching::Seen {
                spent_micro_dollars,
            } => {
                let spent = dollars(*spent_micro_dollars);
                let text = match Language::current() {
                    Language::English => format!("Your videos are described, {spent}. Ask again"),
                    Language::Russian => format!("Видео описаны, {spent}. Спросите ещё раз"),
                };

                Some(card.text_color(theme::muted()).child(text))
            }
            Watching::Declined => None,
            Watching::Short { offer, problem } => {
                let add = if matches!(problem, Problem::CostIncreased { .. }) {
                    tr("Continue", "Продолжить").to_owned()
                } else {
                    format!(
                        "{} {}",
                        tr("Add", "Добавить"),
                        dollars(RAISE_MICRO_DOLLARS).trim_end_matches(".00")
                    )
                };
                let finish = tr("Finish without this", "Закончить без этого");
                let cheaper = offer.cheaper_micro_dollars().map(|price| {
                    let label = tr("Cheaper model", "Модель дешевле");
                    let label = format!("{label}, {}", price_up(price));
                    choice(("watch-cheaper", index), label.clone())
                        .on_click(cx.listener(move |chat, _, _, cx| {
                            chat.assistant.update(cx, |assistant, cx| {
                                assistant.watch_cheaper(index, cx);
                            });
                        }))
                        .child(label)
                });

                Some(
                    card.child(div().mb(px(8.0)).child(problem_text(problem)))
                        .child(
                            choice(("watch-raise", index), add.clone())
                                .on_click(cx.listener(move |chat, _, _, cx| {
                                    chat.assistant.update(cx, |assistant, cx| {
                                        assistant.raise_for_watching(index, cx);
                                    });
                                }))
                                .child(add),
                        )
                        .children(cheaper)
                        .child(
                            choice(("watch-finish", index), finish)
                                .on_click(cx.listener(move |chat, _, _, cx| {
                                    chat.assistant.update(cx, |assistant, cx| {
                                        assistant.decline_watching(index, cx);
                                    });
                                }))
                                .child(finish),
                        ),
                )
            }
            Watching::Failed(problem) => Some(card.child(problem_text(problem))),
        }
    }

    fn change_row(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        if exchange.is_busy() {
            return None;
        }
        let change = self
            .assistant
            .read(cx)
            .change(exchange, self.session.read(cx))?;
        let more = change.by_person + change.by_agent;
        let is_only_mine = change.by_agent == 0;
        let (mark, text): (_, SharedString) = match (change.is_applied, change.is_undone) {
            (false, false) => (
                "history",
                tr(
                    "These edits are no longer in the history",
                    "Этих правок уже нет в истории",
                )
                .into(),
            ),
            (true, true) => (
                "check",
                tr(
                    "Part of the changes is still there",
                    "Часть изменений ещё в видео",
                )
                .into(),
            ),
            (true, false) if more == 0 => {
                ("check", tr("Changes applied", "Изменения применены").into())
            }
            (true, false) if is_only_mine => (
                "check",
                tr(
                    "Changes applied, you edited since",
                    "Изменения применены, после них вы правили",
                )
                .into(),
            ),
            (true, false) => (
                "check",
                tr(
                    "Changes applied, more came since",
                    "Изменения применены, после них есть новые",
                )
                .into(),
            ),
            (false, _) if more == 0 => ("undo", tr("Changes undone", "Изменения отменены").into()),
            (false, _) if is_only_mine => (
                "undo",
                format!(
                    "{} ({more})",
                    tr(
                        "Changes undone, with your edits",
                        "Отменено вместе с вашими правками"
                    )
                )
                .into(),
            ),
            (false, _) => (
                "undo",
                match Language::current() {
                    Language::English => format!("Changes undone, and all since ({more} more)"),
                    Language::Russian => format!("Отменено всё с этого места (ещё {more})"),
                }
                .into(),
            ),
        };
        let undo = change.is_applied.then(|| {
            let label: SharedString = if more == 0 {
                tr("Undo", "Отменить").into()
            } else if is_only_mine {
                format!(
                    "{} ({more})",
                    tr("Undo, my edits too", "Отменить вместе с моими правками")
                )
                .into()
            } else {
                let (all, unit) = (
                    tr("Undo all since then", "Отменить всё с этого места"),
                    tr("more", "ещё"),
                );
                match Language::current() {
                    Language::English => format!("{all} ({more} {unit})"),
                    Language::Russian => format!("{all} ({unit} {more})"),
                }
                .into()
            };
            plain_button(("undo-change", index), label.clone())
                .ml_auto()
                .h(px(32.0))
                .text_color(theme::text())
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |chat, _, window, cx| {
                    chat.assistant.update(cx, |assistant, cx| {
                        assistant.undo(index, change, window, cx);
                    });
                }))
                .child(label)
        });

        Some(
            div()
                .mt(px(8.0))
                .min_h(px(32.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(8.0))
                .text_size(px(13.0))
                .text_color(theme::muted())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .max_w_full()
                        .child(icon(mark, px(16.0), theme::muted()))
                        .child(div().min_w_0().child(text)),
                )
                .children(undo),
        )
    }

    fn send_again(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let is_last = index + 1 == self.assistant.read(cx).exchanges.len();
        let has_failed = matches!(exchange.state, TurnState::Failed | TurnState::Stopped(_));
        let is_question = matches!(
            exchange.problem,
            Some(
                Problem::OverLimit { .. }
                    | Problem::CostIncreased { .. }
                    | Problem::Ask { .. }
                    | Problem::TooManySteps
            )
        );
        // While spending is paused only the pause card has a way forward.
        let is_paused = crate::creation::jobs(cx).read(cx).unanswered.is_some();
        if !is_last || !has_failed || is_question || exchange.is_restored || is_paused {
            return None;
        }

        let label = tr("Send again", "Отправить ещё раз");
        Some(
            plain_button("send-again", label)
                .self_start()
                .when(exchange.problem.is_none(), |button| button.ml(px(28.0)))
                .h(px(32.0))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |chat, _, window, cx| {
                    chat.assistant
                        .update(cx, |assistant, cx| assistant.send_again(index, window, cx));
                }))
                .child(label)
                .into_any_element(),
        )
    }

    /// What the built-in agent stopped on, and the next step the person can take.
    fn stopped(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        let problem = exchange.problem.as_ref()?;
        let answers = match problem {
            Problem::OverLimit {
                cheaper_micro_dollars,
                ..
            } => {
                let add = format!(
                    "{} {}",
                    tr("Add", "Добавить"),
                    dollars(RAISE_MICRO_DOLLARS).trim_end_matches(".00")
                );
                let cheaper = cheaper_micro_dollars.map(|price| {
                    let label = tr("Cheaper model", "Модель дешевле");
                    (Answer::Cheaper, format!("{label}, {}", price_up(price)))
                });
                let finish = tr("Finish without this", "Закончить без этого").to_owned();
                [
                    Some((Answer::Raise, add)),
                    cheaper,
                    Some((Answer::Finish, finish)),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            Problem::CostIncreased { .. } => vec![
                (Answer::Raise, tr("Continue", "Продолжить").to_owned()),
                (
                    Answer::Finish,
                    tr("Finish without this", "Закончить без этого").to_owned(),
                ),
            ],
            Problem::Ask { .. } => vec![
                (Answer::Allow, tr("Allow", "Разрешить").to_owned()),
                (Answer::Refuse, tr("Do not", "Не разрешать").to_owned()),
            ],
            Problem::NoKey | Problem::NoKeychain | Problem::KeyRefused => {
                let label = tr("Open settings", "Открыть настройки").to_owned();
                vec![(Answer::Settings, label)]
            }
            Problem::ModelGone => {
                let label = tr("Choose a model", "Выбрать модель").to_owned();
                vec![(Answer::Models, label)]
            }
            Problem::TooManySteps => {
                vec![(Answer::Continue, tr("Continue", "Продолжить").to_owned())]
            }
            _ => Vec::new(),
        };
        let is_last = index + 1 == self.assistant.read(cx).exchanges.len();

        Some(
            div()
                .mt(px(20.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().mb(px(8.0)).child(shown_problem_text(problem, cx)))
                .children(
                    answers
                        .into_iter()
                        .filter(|_| is_last)
                        .map(|(answer, label)| {
                            choice(("answer", answer as usize), label.clone())
                                .border_1()
                                .border_color(theme::track())
                                .on_click(cx.listener(move |chat, _, window, cx| {
                                    chat.answer(answer, window, cx);
                                }))
                                .child(label)
                        }),
                ),
        )
    }

    /// Under an error whose text sends the person to the settings.
    fn settings_link(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let is_last = index + 1 == self.assistant.read(cx).exchanges.len();
        let is_for_settings = matches!(
            exchange.state,
            TurnState::Stopped(AgentFailure::NotAsking | AgentFailure::ProgramNotFound)
        );
        if !is_last || !is_for_settings || exchange.problem.is_some() {
            return None;
        }

        let label = tr("Open settings", "Открыть настройки");
        Some(
            choice(("open-settings", index), label)
                .self_start()
                .mt(px(12.0))
                .border_1()
                .border_color(theme::track())
                .on_click(cx.listener(|chat, _, window, cx| {
                    chat.answer(Answer::Settings, window, cx);
                }))
                .child(label),
        )
    }

    fn answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll.scroll_to_bottom();
        let workspace = self.workspace.clone();
        self.assistant.update(cx, |assistant, cx| match answer {
            Answer::Raise => assistant.raise_limit(window, cx),
            Answer::Cheaper => assistant.use_cheaper_model(window, cx),
            Answer::Allow => assistant.allow_price(window, cx),
            Answer::Continue => assistant.continue_task(window, cx),
            Answer::Finish | Answer::Refuse => assistant.finish_without(cx),
            Answer::Settings | Answer::Models => {
                let page = match answer {
                    Answer::Models => Page::Models,
                    _ => Page::Agent,
                };
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.show_settings_page(page, window, cx);
                    });
                });
            }
        });
    }

    fn input(&self, is_busy: bool, cx: &Context<Self>) -> Div {
        let (label, mark) = if is_busy {
            let square = div().size(px(10.0)).rounded(px(2.0)).bg(theme::black());
            (tr("Stop", "Остановить"), square.into_any_element())
        } else {
            (
                tr("Send", "Отправить"),
                icon("send", px(20.0), theme::black()).into_any_element(),
            )
        };
        let action = plain_button("send-or-stop", label)
            .mb(px(8.0))
            .size(px(32.0))
            .justify_center()
            .rounded(px(16.0))
            .bg(theme::white())
            .hover(|style| style.bg(theme::white().opacity(0.9)))
            .on_click(cx.listener(move |chat, _, window, cx| {
                if is_busy {
                    chat.assistant
                        .update(cx, |assistant, cx| assistant.cancel(cx));
                } else {
                    chat.send(window, cx);
                }
            }))
            .child(mark);

        div()
            .mt(px(16.0))
            .min_h(px(48.0))
            .flex_none()
            .pl(px(4.0))
            .pr(px(8.0))
            .flex()
            .items_end()
            .gap(px(4.0))
            .rounded(px(12.0))
            .bg(theme::raised())
            .child(
                div().flex_1().min_w_0().py(px(5.0)).child(
                    Textarea::new(&self.message)
                        .appearance(false)
                        .text_size(px(15.0))
                        .line_height(px(22.0))
                        .aria_label(tr("Message to the assistant", "Сообщение помощнику")),
                ),
            )
            .child(action)
            .relative()
            .child(field_ring(&self.message, 12.0))
    }
}

fn advice_switch(cx: &Context<ChatView>) -> Div {
    let is_on = cx.global::<Settings>().advises_only;
    let label = tr("Advice only", "Только советует");
    let unread = cx.global::<Settings>().was_unreadable.then(|| {
        tr(
            "The settings could not be read, so this is on. Check your settings",
            "Настройки не удалось прочитать, поэтому этот режим включён. Проверьте настройки",
        )
    });

    let row = div()
        .mt(px(12.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(13.0))
        .child(label)
        .child(
            switch("advises-only", label, is_on).on_click(cx.listener(move |_, _, _, cx| {
                Settings::change(|settings| settings.advises_only = !is_on, cx);
                cx.notify();
            })),
        );

    div().flex_none().child(row).children(unread.map(|unread| {
        div()
            .mt(px(4.0))
            .text_size(px(12.0))
            .text_color(theme::muted())
            .child(unread)
    }))
}

fn choice(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain_button(id, label)
        .h(px(40.0))
        .px(px(12.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
}

/// Rounded up, so the person never sees less than what is held.
pub(super) fn price_up(micro_dollars: i64) -> String {
    dollars(micro_dollars.saturating_add(MICRO_DOLLARS_PER_CENT - 1))
}

// While spending is paused "Send again" is hidden, so the sentence that asks for it goes too.
fn shown_problem_text(problem: &Problem, cx: &App) -> String {
    let mut text = problem_text(problem);
    let asks_to_send = matches!(
        problem,
        Problem::Model
            | Problem::Network
            | Problem::Timeout
            | Problem::RateLimit
            | Problem::NoModels
    );
    if asks_to_send
        && crate::creation::jobs(cx).read(cx).unanswered.is_some()
        && let Some(end) = text.find(". ")
    {
        text.truncate(end);
    }

    text
}

fn problem_text(problem: &Problem) -> String {
    let is_russian = Language::current() == Language::Russian;
    let text = match problem {
        Problem::CostIncreased { cost, estimate, .. } => {
            let buttons = tr(
                "Continue accepts that charge and goes on. Finish without this buys nothing, \
                 and the next paid request asks again",
                "«Продолжить» принимает то списание и идёт дальше. «Закончить без этого» ничего \
                 не покупает, а следующий платный запрос спросит снова",
            );
            return format!("{} {buttons}.", earlier_charge(*cost, *estimate));
        }
        Problem::OverLimit {
            scope,
            left_micro_dollars,
            estimate_micro_dollars,
            ..
        } => {
            let price = price_up(*estimate_micro_dollars);
            let left = dollars(*left_micro_dollars);
            let budget = match scope {
                Scope::Task => tr("the task budget", "в бюджете задачи"),
                Scope::Project => tr("the project budget", "в бюджете проекта"),
                Scope::Month => tr("the month budget", "в бюджете месяца"),
            };
            return if is_russian {
                format!("Следующий шаг стоит до {price}, а {budget} осталось {left}.\nЧто делаем?")
            } else {
                format!(
                    "The next step costs up to {price}, and {budget} has {left} left.\nWhat do we do?"
                )
            };
        }
        Problem::Ask {
            estimate_micro_dollars,
            threshold_micro_dollars,
            ..
        } => {
            let price = price_up(*estimate_micro_dollars);
            let threshold = dollars(*threshold_micro_dollars);
            return if is_russian {
                format!(
                    "Следующий шаг стоит до {price}. Вы просили спрашивать, если дороже {threshold}."
                )
            } else {
                format!(
                    "The next step costs up to {price}. You asked to be asked above {threshold}."
                )
            };
        }
        Problem::NoKey => tr(
            "The built-in agent needs your OpenRouter key. Add it in Settings",
            "Встроенному агенту нужен ваш ключ OpenRouter. Добавьте его в настройках",
        ),
        Problem::NoKeychain => tr(
            "No keychain is available on this computer. Choose another agent in Settings",
            "На этом компьютере нет связки ключей. Выберите другого агента в настройках",
        ),
        Problem::KeyRefused => tr(
            "OpenRouter refused the key. Check it in Settings",
            "OpenRouter не принял ключ. Проверьте его в настройках",
        ),
        Problem::NoModels => tr(
            "Could not get the list of models. Check the network and send again",
            "Не удалось получить список моделей. Проверьте сеть и отправьте ещё раз",
        ),
        Problem::NoMoney => tr(
            "There is no money left on the OpenRouter key. Add money on openrouter.ai",
            "На ключе OpenRouter закончились деньги. Пополните его на openrouter.ai",
        ),
        Problem::Network => tr(
            "No connection to OpenRouter. Check the network and send again",
            "Нет связи с OpenRouter. Проверьте сеть и отправьте ещё раз",
        ),
        Problem::Timeout => tr(
            "The model took too long to answer. Send again",
            "Модель слишком долго не отвечала. Отправьте ещё раз",
        ),
        Problem::RateLimit => tr(
            "OpenRouter asks to wait. Send again in a minute",
            "OpenRouter просит подождать. Отправьте ещё раз через минуту",
        ),
        Problem::ModelGone => tr(
            "This model is not available now. Choose another chat model in Settings",
            "Эта модель сейчас недоступна. Выберите другую модель чата в настройках",
        ),
        Problem::Model => tr(
            "The model did not answer. Send again",
            "Модель не ответила. Отправьте ещё раз",
        ),
        Problem::TooManySteps => tr(
            "The agent made 40 steps and stopped. Go on?",
            "Агент сделал 40 шагов и остановился. Продолжать?",
        ),
        Problem::NoBudget => tr(
            "The budget could not be checked or saved. If a request was already sent, see OpenRouter Activity",
            "Не удалось проверить или сохранить бюджет. Если запрос уже ушёл, посмотрите OpenRouter Activity",
        ),
        Problem::StopNotSaved => tr(
            "The app could not save the stop for this creation. Check OpenRouter Activity before you create it again",
            "Не удалось сохранить остановку этого создания. Посмотрите OpenRouter Activity, прежде чем создавать ещё раз",
        ),
        Problem::UnconfirmedPayment => tr(
            "An earlier payment is unconfirmed. Spending is paused. Check OpenRouter Activity",
            "Предыдущий платёж не подтверждён. Расходы приостановлены. Проверьте историю OpenRouter",
        ),
    };

    text.to_owned()
}

fn selectable(text: SharedString) -> Label {
    Label::new(text).selectable(true).line_height(px(22.0))
}

// The text of an agent is not trusted: it is formatted, but opens and loads nothing.
fn formatted(index: usize, text: SharedString) -> TextView {
    TextView::markdown(("reply-text", index), text)
        .selectable(true)
        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
        .link(|_, _| None)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
}

fn steps(exchange: &Exchange) -> Div {
    let mut rows: Vec<AnyElement> = exchange
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let is_running = step.running > 0;
            let label = step_text(step.kind, is_running);
            let text = match step.percent.filter(|_| is_running) {
                Some(percent) => format!("{label} · {percent}%").into(),
                None => SharedString::from(label),
            };
            step_row(index, text, is_running)
        })
        .collect();

    let has_running = exchange.steps.iter().any(|step| step.running > 0);
    let is_quiet = !exchange.is_writing || exchange.is_slow;
    if !has_running && is_quiet && exchange.permissions.is_empty() {
        let text = if exchange.state == TurnState::Cancelling {
            tr("Stopping", "Останавливаю")
        } else if exchange.is_slow {
            tr("Still waiting for an answer", "Всё ещё жду ответа")
        } else {
            tr("Thinking", "Думаю")
        };
        rows.push(step_row(rows.len(), text.into(), true));
    }

    div().mt(px(16.0)).flex().flex_col().children(rows)
}

fn step_row(index: usize, text: SharedString, is_running: bool) -> AnyElement {
    let mark = if is_running {
        spinner(("spinner", index)).into_any_element()
    } else {
        icon("check", px(16.0), theme::muted()).into_any_element()
    };

    div()
        .h(px(STEP_HEIGHT))
        .flex()
        .items_center()
        .gap(px(12.0))
        .text_color(if is_running {
            theme::text()
        } else {
            theme::muted()
        })
        .child(mark)
        .child(text)
        .into_any_element()
}

fn step_text(kind: StepKind, is_running: bool) -> &'static str {
    let (present, past) = match kind {
        StepKind::Project => (
            tr("Looking at the project", "Смотрю проект"),
            tr("Looked at the project", "Посмотрел проект"),
        ),
        StepKind::Frames => (
            tr("Looking at the frames", "Смотрю кадры"),
            tr("Looked at the frames", "Посмотрел кадры"),
        ),
        StepKind::Speech => (
            tr("Checking speech", "Проверяю речь"),
            tr("Speech check ended", "Проверка речи завершена"),
        ),
        StepKind::Create => (
            tr("Starting to create", "Начинаю создавать"),
            tr("Started creating", "Начал создавать"),
        ),
        StepKind::Media => (
            tr("Looking at your videos", "Смотрю ваши видео"),
            tr("Looked at your videos", "Посмотрел ваши видео"),
        ),
        StepKind::Search => (
            tr("Searching your videos", "Ищу в ваших видео"),
            tr("Searched your videos", "Поискал в ваших видео"),
        ),
        StepKind::Memes => (
            tr("Looking through your memes", "Смотрю мемы"),
            tr("Looked through your memes", "Посмотрел мемы"),
        ),
        StepKind::AddVideo => (
            tr("Adding a video", "Добавляю видео"),
            tr("Added a video", "Добавил видео"),
        ),
        StepKind::Show => (
            tr("Showing the place", "Показываю место"),
            tr("Showed the place", "Показал место"),
        ),
        StepKind::Stop => (tr("Stopping", "Останавливаю"), tr("Stopped", "Остановил")),
        StepKind::SaveToLibrary => (
            tr("Saving to the library", "Сохраняю в библиотеку"),
            tr("Saved to the library", "Сохранил в библиотеку"),
        ),
        StepKind::Undo => (
            tr("Undoing", "Отменяю"),
            tr("Undid a change", "Отменил изменение"),
        ),
        StepKind::Edit(EditKind::Clips) => (
            tr("Changing the clips", "Меняю клипы"),
            tr("Changed the clips", "Изменил клипы"),
        ),
        StepKind::Edit(EditKind::Color) => (
            tr("Setting the color", "Настраиваю цвет"),
            tr("Set the color", "Настроил цвет"),
        ),
        StepKind::Edit(EditKind::Effects) => (
            tr("Changing the effects", "Меняю эффекты"),
            tr("Changed the effects", "Изменил эффекты"),
        ),
        StepKind::Edit(EditKind::Transitions) => (
            tr("Changing the transitions", "Меняю переходы"),
            tr("Changed the transitions", "Изменил переходы"),
        ),
        StepKind::Edit(EditKind::Text) => (
            tr("Changing the text", "Меняю текст"),
            tr("Changed the text", "Изменил текст"),
        ),
        StepKind::Edit(EditKind::Captions) => (
            tr("Changing the captions", "Меняю субтитры"),
            tr("Changed the captions", "Изменил субтитры"),
        ),
        StepKind::Edit(EditKind::Sound) => (
            tr("Changing the sound", "Меняю звук"),
            tr("Changed the sound", "Изменил звук"),
        ),
        StepKind::Edit(EditKind::Other) => (
            tr("Changing the video", "Меняю видео"),
            tr("Changed the video", "Изменил видео"),
        ),
    };

    if is_running { present } else { past }
}

fn problem(exchange: &Exchange) -> Option<Div> {
    if exchange.problem.is_some() {
        return None;
    }

    let is_claude = exchange.agent == AgentKind::ClaudeCode;
    let text = match exchange.state {
        TurnState::Running | TurnState::Cancelling | TurnState::Done => return None,
        TurnState::Cancelled => tr("Stopped", "Остановлено"),
        TurnState::Failed => tr(
            "The assistant could not finish. Send the request again",
            "Помощник не смог закончить. Отправьте запрос ещё раз",
        ),
        TurnState::Stopped(AgentFailure::Crashed) => tr(
            "The assistant stopped. Send the request again",
            "Помощник остановился. Отправьте запрос ещё раз",
        ),
        TurnState::Stopped(AgentFailure::UnsafeConfiguration) => tr(
            "The editor could not limit Codex access to files, commands, and personal services. Update Codex ACP and try again.",
            "Редактор не смог ограничить доступ Codex к файлам, командам и личным сервисам. Обновите Codex ACP и попробуйте ещё раз.",
        ),
        TurnState::Stopped(AgentFailure::SlowConfiguration) => tr(
            "Checking the limits of Codex took too long, so it was not started. Try again.",
            "Проверка ограничений Codex заняла слишком много времени, поэтому он не запущен. Попробуйте ещё раз.",
        ),
        TurnState::Stopped(AgentFailure::NotAsking) => tr(
            "The agent is not in the mode in which it asks before it acts, so it was stopped. Check its own settings and the rules of your organization, or choose another agent in Settings",
            "Агент не в том режиме, в котором он спрашивает перед действиями, поэтому он остановлен. Проверьте его настройки и правила вашей организации или выберите другого агента в настройках",
        ),
        TurnState::Stopped(AgentFailure::ProgramNotFound) if is_claude => tr(
            "Claude Code needs Node.js. Install it, or choose another agent in Settings",
            "Claude Code нужен Node.js. Установите его или выберите другого агента в настройках",
        ),
        TurnState::Stopped(AgentFailure::ProgramNotFound) => tr(
            "The agent program was not found. Check the command in Settings",
            "Программа агента не найдена. Проверьте команду в настройках",
        ),
        TurnState::Stopped(AgentFailure::SignInNeeded) if is_claude => tr(
            "Sign in to Claude Code in a terminal: run claude",
            "Войдите в Claude Code в терминале: запустите claude",
        ),
        TurnState::Stopped(AgentFailure::SignInNeeded) => tr(
            "Sign in to the agent in a terminal",
            "Войдите в агента в терминале",
        ),
    };
    let mark = (exchange.state != TurnState::Cancelled)
        .then(|| icon("warning", px(16.0), theme::text()).mt(px(3.0)));

    Some(
        div()
            .mt(px(20.0))
            .flex()
            .gap(px(12.0))
            .text_color(theme::muted())
            .children(mark)
            .child(div().flex_1().min_w_0().child(text)),
    )
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Follows new text, unless the person scrolled up to read.
        if self.scroll.offset().y + self.scroll.max_offset().y <= px(STEP_HEIGHT) {
            self.scroll.scroll_to_bottom();
        }

        let assistant = self.assistant.read(cx);
        let is_busy = assistant.is_busy();
        let cents =
            (assistant.spent_micro_dollars() + MICRO_DOLLARS_PER_CENT / 2) / MICRO_DOLLARS_PER_CENT;
        let agent_kind = cx.global::<Settings>().agent.kind();
        let task = assistant
            .exchanges
            .last()
            .filter(|task| !task.is_restored)
            .filter(|task| agent_kind == AgentKind::BuiltIn && task.agent == AgentKind::BuiltIn);
        let below = if let Some(exchange) = task {
            let spent = format!(
                "{} {}",
                tr("Spent", "Потрачено"),
                dollars(exchange.spent_micro_dollars)
            );
            match assistant.task_limit {
                Some(limit) => {
                    let limit = dollars(limit);
                    let limit = limit.trim_end_matches(".00");
                    format!("{spent} {} {limit}", tr("of", "из"))
                }
                None => spent,
            }
        } else if cents > 0 {
            let spent = tr("Spent", "Потрачено");
            format!("{spent} ${}.{:02}", cents / 100, cents % 100)
        } else if assistant.is_on_subscription() {
            tr("On your subscription", "По подписке").into()
        } else {
            agent_kind.name().into()
        };
        let model = model_picker(agent_kind, Size::XSmall, cx);

        let exchanges: Vec<Div> = assistant
            .exchanges
            .iter()
            .enumerate()
            .map(|(index, exchange)| self.exchange(index, exchange, cx))
            .collect();

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .pl(px(23.0))
            .pr(px(24.0))
            .pb(px(26.0))
            .text_size(px(15.0))
            .line_height(px(22.0))
            .on_action(cx.listener(|chat, _: &Escape, _, cx| {
                if chat.assistant.read(cx).is_busy() {
                    chat.assistant
                        .update(cx, |assistant, cx| assistant.cancel(cx));
                } else {
                    cx.propagate();
                }
            }))
            .child(
                div()
                    .id("chat")
                    .min_h_0()
                    .pt(px(28.0))
                    .flex()
                    .flex_col()
                    .gap(px(20.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(exchanges)
                    .children(super::created::unanswered_payment(cx)),
            )
            .child(self.input(is_busy, cx))
            .child(advice_switch(cx))
            .child(
                div()
                    .mt(px(8.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(below)
                    .children(model),
            )
    }
}

fn refusal_text(why: Refused) -> String {
    let refused = tr(
        "The editor refused a request of the agent",
        "Редактор отклонил просьбу агента",
    );
    let reason = match why {
        Refused::TooManyFiles => format!(
            "{} {MAX_REQUEST_FILES}",
            tr(
                "it named too many files at once. The limit is",
                "в ней слишком много файлов сразу. Предел —",
            )
        ),
        Refused::TooLong => tr(
            "it was too long to show in full",
            "она слишком длинная, чтобы показать её целиком",
        )
        .to_owned(),
        Refused::Nothing => tr(
            "it did not say what it is for",
            "в ней не сказано, что нужно сделать",
        )
        .to_owned(),
    };

    let next = tr(
        "Ask the agent again, in smaller steps",
        "Попросите агента ещё раз, по частям",
    );

    format!("{refused}: {reason}. {next}.")
}
