mod permission_card;
mod review_panel;
mod selection;
mod shot_card;
mod work;

pub(super) use work::stop_button;

use std::collections::HashSet;
use std::sync::Arc;

use editor_agent::{
    AgentCommand, AgentFailure, Catalog, MAX_REQUEST_FILES, Refused, Scope, Shortfall, dollars,
};
use editor_core::{MediaId, MediaKind, VideoId};
use gpui::{
    Anchor, AnimationElement, AnyElement, App, AppContext, Context, Div, ElementId, Entity,
    FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Render, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Escape, InputEvent, Textarea, TextareaState};
use gpui_component::label::Label;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::text::{MarkdownExtensions, TextView};
use gpui_component::{Sizable, Size};

use super::CloseTop;
use super::create_tab::problem_text as creation_problem_text;
use super::created::{
    act_button, add_label, aside_note, earlier_charge, may_stop_asking, show_clip, show_version,
    stop_asking_line, task_questions, use_variant, variant_picture,
};
use super::history_text::EditKind;
use super::status_bar::{Activity, activity};
use crate::account;
use crate::app::Workspace;
use crate::assistant::{
    Assistant, Exchange, Pause, PlanState, Problem, StepKind, THOROUGHNESS, TurnState, Watching,
};
use crate::creation::{self, Change as ClipChange, Jobs, Kind, State};
use crate::language::{Language, tr};
use crate::parts::{
    Segmented, clock_text, fade_in, field_ring, icon, plain_button, primary_button, quiet_button,
    spinner,
};
use crate::projects::plural;
use crate::session::{Panel, RequestFiles, Session};
use crate::settings::{AgentKind, Page, Settings, chat_model_name};
use crate::theme;

const INPUT_LINES: usize = 6;
const STEP_HEIGHT: f32 = 32.0;
// The list follows new text only this close to its end; a larger gap takes back small scrolls.
const FOLLOW_SLACK: f32 = 1.0;
const STEP_PICTURE_WIDTH: f32 = 28.0;
const STEP_PICTURE_HEIGHT: f32 = 50.0;
const MICRO_DOLLARS_PER_CENT: i64 = 10_000;
const VARIANT_SIZE: (f32, f32) = (92.0, 164.0);
const REQUEST_PICTURE_SIZE: (f32, f32) = (30.0, 40.0);
const MAX_REQUEST_PICTURES: usize = 8;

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

/// Sent when the turn ends well, if the video and the agent are still those it was typed for.
struct Waiting {
    video_id: VideoId,
    agent: (AgentKind, Option<AgentCommand>),
    text: String,
}

/// The request of the first screen, held until its files are in Media.
struct FirstRequest {
    text: String,
    agent: (AgentKind, Option<AgentCommand>),
    video_id: VideoId,
}

pub fn chosen_agent(cx: &App) -> (AgentKind, Option<AgentCommand>) {
    let agent = &cx.global::<Settings>().agent;
    (agent.kind(), agent.command())
}

pub struct ChatView {
    session: Entity<Session>,
    workspace: WeakEntity<Workspace>,
    assistant: Entity<Assistant>,
    message: Entity<TextareaState>,
    scroll: ScrollHandle,
    jobs: Entity<Jobs>,
    /// Only for the name of the chosen model.
    catalog: Option<Catalog>,
    waiting: Option<Waiting>,
    first: Option<FirstRequest>,
    /// The files the first request was sent with.
    first_files: Vec<MediaId>,
    /// The variant the person marked in the row under a reply.
    chosen: Option<MediaId>,
    /// The long blocks of the permission questions that the person opened.
    unfolded: HashSet<(usize, usize)>,
    /// The reply whose return the person was asked about.
    returning: Option<usize>,
    /// The finished replies whose steps the person opened.
    opened_steps: HashSet<usize>,
    /// What the input says while it is empty.
    placeholder: &'static str,
    /// The newest change this chat has put side by side with what was there.
    compared: Option<MediaId>,
    _subscriptions: [Subscription; 5],
}

/// A message of the person, at the right edge.
fn bubble(id: impl Into<ElementId>, text: SharedString, color: Hsla) -> Div {
    div().flex().flex_none().justify_end().child(
        div()
            .id(id)
            .min_w_0()
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(12.0))
            .bg(theme::raised())
            .child(selectable(text).text_color(color)),
    )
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
        let request = session.update(cx, |session, _| session.starting_request.take());
        let mut idea = String::new();
        let mut first = None;
        if let Some(request) = request {
            match request.agent {
                Some(agent) => {
                    first = Some(FirstRequest {
                        text: request.text,
                        agent,
                        video_id: session.read(cx).video_id(),
                    });
                }
                None => idea = request.text,
            }
        }
        let message = cx.new(|cx| {
            let mut input = TextareaState::new(window, cx)
                .auto_grow(1, INPUT_LINES)
                .submit_on_enter(true);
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
            cx.observe_in(&assistant, window, |chat, _, window, cx| {
                chat.take_unsent(window, cx);
                chat.settle(window, cx);
                chat.update_placeholder(window, cx);
                cx.notify();
            }),
            cx.observe_in(&session, window, |chat, _, window, cx| {
                chat.settle(window, cx);
                chat.forget_return(cx);
                cx.notify();
            }),
            cx.observe_global_in::<Settings>(window, |chat, window, cx| {
                chat.settle(window, cx);
                chat.update_placeholder(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(&message, window, |chat, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => chat.send(window, cx),
                // The Send button is grey while there is nothing to send.
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
        ];

        Self::read_catalog(cx);

        let mut chat = Self {
            session,
            workspace,
            assistant,
            catalog: None,
            message,
            scroll: ScrollHandle::new(),
            jobs,
            waiting: None,
            first,
            first_files: Vec::new(),
            chosen: None,
            unfolded: HashSet::new(),
            returning: None,
            opened_steps: HashSet::new(),
            placeholder: "",
            compared: None,
            _subscriptions: subscriptions,
        };
        chat.update_placeholder(window, cx);

        chat
    }

    fn update_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let assistant = self.assistant.read(cx);
        let text = if assistant.is_busy() || self.first.is_some() {
            tr("You can add something", "Можно дописать")
        } else if assistant.paused().is_some() {
            tr("Or write what to change", "Или напишите, что поменять")
        } else {
            tr("What should change?", "Что изменить?")
        };
        if self.placeholder != text {
            self.placeholder = text;
            self.message
                .update(cx, |message, cx| message.set_placeholder(text, window, cx));
        }
    }

    /// Also after Settings, where a model is picked and the list is fetched.
    pub fn read_catalog(cx: &mut Context<Self>) {
        cx.spawn(async move |chat, cx| {
            let saved = cx.background_spawn(async { account::saved_catalog() });
            let catalog = saved.await;
            let _ = chat.update(cx, |chat, cx| {
                chat.catalog = catalog;
                cx.notify();
            });
        })
        .detach();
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
            let (
                State::Done {
                    media_id, aside, ..
                },
                Some(change),
            ) = (&job.state, &job.order.change)
            else {
                continue;
            };
            if matches!(aside, Some(creation::Aside::AdviceOnly))
                || job.folder != folder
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
                        session.show_panel(Some(Panel::Media), cx);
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

    /// A request sent again shows its jobs once, under the newest reply.
    fn has_newer_reply(&self, index: usize, cx: &App) -> bool {
        let exchanges = &self.assistant.read(cx).exchanges;
        let task_id = exchanges[index].task_id();

        exchanges[index + 1..]
            .iter()
            .any(|later| later.task_id() == task_id)
    }

    /// The questions about a price that the jobs of this message wait on.
    fn questions(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Vec<AnimationElement<Div>> {
        if self.has_newer_reply(index, cx) {
            return Vec::new();
        }
        let folder = self.session.read(cx).folder();

        task_questions(folder, &exchange.task_id(), cx)
            .into_iter()
            .map(|(job_id, card)| fade_in(("question-in", job_id), card.mt(px(20.0))))
            .collect()
    }

    /// What the agent's creations are doing, when no card asks about them.
    fn job_rows(&self, index: usize, cx: &Context<Self>) -> Vec<AnyElement> {
        if self.has_newer_reply(index, cx) {
            return Vec::new();
        }
        let task_id = self.assistant.read(cx).exchanges[index].task_id();
        let folder = self.session.read(cx).folder();

        self.jobs
            .read(cx)
            .list
            .iter()
            .filter(|job| job.folder == folder && job.task_id == task_id)
            .filter_map(|job| match job.state {
                State::Running => {
                    let text = creating_text(job.order.kind).into();
                    Some(step_row(job.job_id as usize, text, true))
                }
                State::Failed { problem, .. } => Some(
                    div()
                        .flex()
                        .gap(px(12.0))
                        .child(icon("warning", px(16.0), theme::text()).mt(px(3.0)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(creation_problem_text(problem)),
                        )
                        .into_any_element(),
                ),
                _ => None,
            })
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
        // A turn can have ended with its news not heard yet: what waited goes first.
        self.settle(window, cx);
        let text = self.message.read(cx).value().trim().to_owned();
        let assistant = self.assistant.read(cx);
        let is_stopping = assistant
            .exchanges
            .last()
            .is_some_and(|exchange| exchange.state == TurnState::Cancelling);
        if text.is_empty() || is_stopping {
            return;
        }
        let is_busy = assistant.is_busy() || self.first.is_some();

        self.message
            .update(cx, |message, cx| message.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
        if is_busy {
            let video_id = self.session.read(cx).video_id();
            let agent = chosen_agent(cx);
            let waiting = self.waiting.get_or_insert_with(|| Waiting {
                video_id,
                agent,
                text: String::new(),
            });
            if !waiting.text.is_empty() {
                waiting.text.push('\n');
            }
            waiting.text.push_str(&text);
            cx.notify();
        } else {
            self.assistant
                .update(cx, |assistant, cx| assistant.send(text, window, cx));
        }
    }

    /// Sends the first request once its files are here, or gives it back.
    fn send_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = self.first.as_ref() else {
            return;
        };
        let session = self.session.read(cx);
        let is_same = first.video_id == session.video_id() && first.agent == chosen_agent(cx);
        let files = match &session.request_files {
            RequestFiles::Copying if is_same => return,
            RequestFiles::Here(files) if is_same => Some(files.clone()),
            _ => None,
        };
        let Some(files) = files else {
            self.give_back(window, cx);
            return;
        };
        if let Some(FirstRequest { text, .. }) = self.first.take() {
            self.first_files = files;
            self.scroll.scroll_to_bottom();
            self.assistant
                .update(cx, |assistant, cx| assistant.send(text, window, cx));
        }
    }

    /// `false` when no first request waits for its files.
    pub fn take_back_first(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let is_waiting = self.first.is_some();
        if is_waiting {
            self.give_back(window, cx);
        }

        is_waiting
    }

    fn take_unsent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unsent = self
            .assistant
            .update(cx, |assistant, _| assistant.unsent.take());
        if let Some(text) = unsent {
            self.put_back(text, window, cx);
        }
    }

    /// Sends the waiting message after a turn that ended well, or gives it back.
    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.first.is_some() {
            self.send_first(window, cx);
            return;
        }
        let Some(waiting) = self.waiting.as_ref() else {
            return;
        };
        let session = self.session.read(cx);
        let assistant = self.assistant.read(cx);
        let is_same_video = waiting.video_id == session.video_id();
        if is_same_video && assistant.is_busy() {
            return;
        }
        let chosen = chosen_agent(cx);
        // A shown plan is a question too: words typed before it must not agree to it.
        let is_sent = is_same_video
            && waiting.agent == chosen
            && !matches!(
                activity(assistant, session.folder(), cx),
                Some(Activity::Waiting)
            )
            && assistant.exchanges.last().is_some_and(|last| {
                last.state == TurnState::Done
                    && last.problem.is_none()
                    && last.agent == chosen.0
                    && last.turned_down_count == 0
                    && last
                        .plan
                        .as_ref()
                        .is_none_or(|plan| plan.state != PlanState::Shown)
            });
        if !is_sent {
            self.give_back(window, cx);
        } else if let Some(Waiting { text, .. }) = self.waiting.take() {
            self.scroll.scroll_to_bottom();
            self.assistant
                .update(cx, |assistant, cx| assistant.send(text, window, cx));
        }
    }

    fn take_held(&mut self) -> Option<String> {
        let first = self.first.take().map(|first| first.text);
        let waiting = self.waiting.take().map(|waiting| waiting.text);
        let texts: Vec<String> = first.into_iter().chain(waiting).collect();

        (!texts.is_empty()).then(|| texts.join("\n"))
    }

    /// The first request, when the person leaves before its files are copied.
    pub fn take_first(&mut self) -> Option<String> {
        self.first.is_some().then(|| self.take_held()).flatten()
    }

    fn give_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.take_held() {
            self.put_back(text, window, cx);
        }
        self.update_placeholder(window, cx);
    }

    /// Before what is typed there.
    fn put_back(&mut self, mut text: String, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.message.read(cx).value();
        if !typed.is_empty() {
            text.push('\n');
            text.push_str(&typed);
        }
        self.message
            .update(cx, |message, cx| message.set_value(text, window, cx));
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A card that asks is answered first.
        if self.returning.take().is_some() {
            cx.notify();
        } else if self.first.is_some() || self.assistant.read(cx).is_busy() {
            self.stop(window, cx);
        } else {
            cx.propagate();
        }
    }

    pub(in crate::editor) fn stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Before the cancel: a stopped turn can still end as done.
        self.give_back(window, cx);
        self.assistant
            .update(cx, |assistant, cx| assistant.cancel(cx));
    }

    /// Small pictures of the files the first request came with. They are not buttons.
    fn request_pictures(&self, cx: &Context<Self>) -> Option<Div> {
        if self.first_files.is_empty() {
            return None;
        }
        let session = self.session.read(cx);
        let (width, height) = REQUEST_PICTURE_SIZE;
        let tile = || {
            div()
                .w(px(width))
                .h(px(height))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .overflow_hidden()
                .bg(theme::raised())
        };
        let pictures = self
            .first_files
            .iter()
            .take(MAX_REQUEST_PICTURES)
            .map(|&media_id| {
                let is_sound = session
                    .project()
                    .media(media_id)
                    .is_some_and(|media| media.kind == MediaKind::Audio);
                if is_sound {
                    return tile().child(icon("sound", px(16.0), theme::muted()));
                }
                let picture = session
                    .filmstrip(media_id)
                    .and_then(|strip| strip.at(0).cloned());

                tile().children(picture.map(|picture| {
                    img(picture)
                        .size_full()
                        .rounded(px(6.0))
                        .object_fit(ObjectFit::Cover)
                }))
            });
        let more = self.first_files.len().saturating_sub(MAX_REQUEST_PICTURES);

        Some(
            div()
                .flex()
                .flex_none()
                .justify_end()
                .items_center()
                .gap(px(4.0))
                .mb(px(8.0))
                .children(pictures)
                .children(
                    (more > 0).then(|| div().text_color(theme::muted()).child(format!("+{more}"))),
                ),
        )
    }

    fn exchange(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Div {
        let question = bubble(
            ("question", index),
            exchange.question.clone(),
            theme::text(),
        );
        let questions = self.questions(index, exchange, cx);
        let job_rows = self.job_rows(index, cx);
        // While it waits for the person there is nothing to wait for on their side.
        let steps = (exchange.is_busy() && questions.is_empty())
            .then(|| steps(exchange))
            .flatten();
        let done_steps = (!exchange.is_busy())
            .then(|| self.done_steps(index, exchange, cx))
            .flatten();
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
                                    .text_size(px(12.0))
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
            .children((index == 0).then(|| self.request_pictures(cx)).flatten())
            .child(question)
            .children(done_steps)
            .children(reply)
            .children(self.variants(index, cx))
            .children(self.new_variants(index, exchange, cx))
            .children(steps)
            .children(
                (!job_rows.is_empty())
                    .then(|| div().mt(px(16.0)).flex().flex_col().children(job_rows)),
            )
            .children(questions)
            .children(self.aside_notes(exchange, cx))
            .children(self.change_row(index, exchange, cx))
            .children(self.stopped_row(index, exchange, cx))
            .children(self.return_card(index, exchange, cx))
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
            .children(self.turned_down(index, exchange, cx))
            .children(self.permissions(exchange, cx))
            .children(self.stopped(index, exchange, cx))
            .children(problem(exchange))
            .children(self.settings_link(index, exchange, cx))
            .children(self.watching(index, exchange, cx))
            .children(self.plan(index, exchange, cx))
            .children(self.send_again(index, exchange, cx))
    }

    /// A stopped last reply shows its steps; any other ended one folds them into one row.
    fn done_steps(&self, index: usize, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        let is_stopped_last = index + 1 == self.assistant.read(cx).exchanges.len()
            && exchange.state == TurnState::Cancelled
            && !exchange.is_restored;
        if is_stopped_last {
            return steps(exchange);
        }
        let count = (exchange.steps.iter().filter(|step| !step.is_cut).count()
            + usize::from(watching_state(exchange).is_some())
            + usize::from(is_pause_shown(exchange))) as u64;
        if count == 0 {
            return None;
        }
        let label: SharedString = match Language::current() {
            Language::English if count == 1 => "1 step".into(),
            Language::English => format!("{count} steps").into(),
            Language::Russian => {
                let unit = plural(count, ["шаг", "шага", "шагов"]);
                format!("{count} {unit}").into()
            }
        };
        let is_opened = self.opened_steps.contains(&index);
        let chevron = if is_opened {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let row = plain_button(("steps", index), label.clone())
            .aria_expanded(is_opened)
            .w_full()
            .h(px(STEP_HEIGHT))
            .gap(px(12.0))
            .text_color(theme::muted())
            .hover(|style| style.text_color(theme::text()))
            .on_click(cx.listener(move |chat, _, _, cx| {
                if !chat.opened_steps.remove(&index) {
                    chat.opened_steps.insert(index);
                }
                cx.notify();
            }))
            .child(icon("check", px(16.0), theme::muted()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(label)
                    .child(icon(chevron, px(14.0), theme::muted())),
            )
            .child(div().flex_1())
            .child(clock_text(exchange.worked_seconds as i64));

        Some(
            div()
                .mt(px(16.0))
                .flex()
                .flex_col()
                .child(row)
                .children(is_opened.then(|| steps(exchange)).flatten()),
        )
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
        let build = tr("Build", "Собрать");
        let build_label = match plan.price() {
            Some(price) => format!(
                "{} {}",
                tr("Build for about", "Собрать примерно за"),
                price_up(price)
            ),
            None => build.to_owned(),
        };
        let change = tr("Change", "Изменить");

        Some(
            card.child(div().mt(px(8.0)).child(choose)).child(
                div()
                    .mt(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        primary_button(("build", index), build_label).on_click(cx.listener(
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
        // Their buttons answer a call of the agent, so they go with the turn.
        let is_waited_for = exchange.state == TurnState::Running;
        match exchange.watching.as_ref()? {
            Watching::Offered(_) | Watching::Short { .. } if !is_waited_for => None,
            Watching::Offered(offer) => {
                let names = offer.names.join(", ");
                let text = match Language::current() {
                    Language::English => format!("Describe what is in {names}?"),
                    Language::Russian => format!("Описать, что в {names}?"),
                };
                let allow = format!(
                    "{} {}",
                    tr("Describe for", "Описать за"),
                    price_up(offer.estimate_micro_dollars)
                );
                let decline = tr("Not now", "Не сейчас");

                Some(
                    card.child(div().mb(px(8.0)).child(text))
                        .child(
                            choice(("watch", index), allow.clone())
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
                        )
                        .children(may_stop_asking(cx).then(|| {
                            stop_asking_line(("watch-stop-asking", index)).on_click(cx.listener(
                                |chat, _, _, cx| {
                                    chat.assistant
                                        .update(cx, |assistant, cx| assistant.stop_asking(cx));
                                },
                            ))
                        })),
                )
            }
            // During the reply it is one of the steps.
            Watching::Preparing | Watching::Looking(_) if !exchange.is_busy() => {
                Some(card.child(step_row(index, watching_text(true).into(), true)))
            }
            Watching::Preparing | Watching::Looking(_) | Watching::Seen => None,
            Watching::Declined => None,
            Watching::Short { offer, problem } => {
                let add = if matches!(problem, Problem::CostIncreased { .. }) {
                    tr("Continue", "Продолжить").to_owned()
                } else {
                    add_label()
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
            Watching::Failed(problem) => {
                let models =
                    matches!(problem, Problem::NoProvider | Problem::ModelGone).then(|| {
                        let label = open_models_label();
                        choice(("watch-models", index), label)
                            .mt(px(8.0))
                            .on_click(cx.listener(|chat, _, window, cx| {
                                chat.answer(Answer::Models, window, cx);
                            }))
                            .child(label)
                    });

                Some(card.child(problem_text(problem)).children(models))
            }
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
        // A stopped last reply offers its return in the row that says it was stopped.
        if change.is_applied
            && exchange.state == TurnState::Cancelled
            && !exchange.is_restored
            && index + 1 == self.assistant.read(cx).exchanges.len()
        {
            return None;
        }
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
            let label = tr("Put it back", "Вернуть как было");
            plain_button(("undo-change", index), label)
                .ml_auto()
                .h(px(28.0))
                .text_color(theme::text())
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |chat, _, window, cx| {
                    chat.ask_to_return(index, change, window, cx);
                }))
                .child(label)
        });

        Some(
            div()
                .mt(px(8.0))
                .min_h(px(28.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(8.0))
                .text_size(px(12.0))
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
        // While spending is paused only the pause card has a way forward.
        let is_paused = crate::creation::jobs(cx).read(cx).unanswered.is_some();
        // Sending the same again cannot help when no provider takes the model.
        let needs_another_model = matches!(
            exchange.problem,
            Some(Problem::NoProvider | Problem::ModelGone)
        );
        if !is_last
            || !has_failed
            || exchange.has_question()
            || exchange.is_restored
            || is_paused
            || needs_another_model
        {
            return None;
        }

        let label = tr("Send again", "Отправить ещё раз");
        Some(
            plain_button("send-again", label)
                .self_start()
                .when(exchange.problem.is_none(), |button| button.ml(px(28.0)))
                .h(px(28.0))
                .text_size(px(12.0))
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
                let add = add_label();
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
            Problem::Ask {
                estimate_micro_dollars,
                ..
            } => vec![
                (
                    Answer::Allow,
                    format!(
                        "{} {}",
                        tr("Continue for", "Продолжить за"),
                        price_up(*estimate_micro_dollars)
                    ),
                ),
                (Answer::Refuse, tr("Not now", "Не сейчас").to_owned()),
            ],
            Problem::NoKey | Problem::NoKeychain | Problem::KeyRefused => {
                let label = tr("Open settings", "Открыть настройки").to_owned();
                vec![(Answer::Settings, label)]
            }
            Problem::NoProvider | Problem::ModelGone => {
                vec![(Answer::Models, open_models_label().to_owned())]
            }
            Problem::TooManySteps | Problem::CostAccepted => {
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
                )
                .children(
                    (is_last && matches!(problem, Problem::Ask { .. }) && may_stop_asking(cx))
                        .then(|| {
                            stop_asking_line(("ask-stop-asking", index)).on_click(cx.listener(
                                |chat, _, _, cx| {
                                    chat.assistant
                                        .update(cx, |assistant, cx| assistant.stop_asking(cx));
                                },
                            ))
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

    fn input(&self, can_send: bool, cx: &Context<Self>) -> Div {
        let (ground, mark) = if can_send {
            (theme::white(), theme::black())
        } else {
            (theme::track(), theme::muted())
        };
        let action = plain_button("send", tr("Send", "Отправить"))
            .size(px(28.0))
            .justify_center()
            .rounded(px(14.0))
            .bg(ground)
            .hover(|style| style.opacity(0.9))
            .on_click(cx.listener(|chat, _, window, cx| {
                // The press took the focus: the next letters would edit the video.
                chat.message
                    .update(cx, |message, cx| message.focus(window, cx));
                chat.send(window, cx);
            }))
            .child(icon("send", px(16.0), mark));

        div()
            .mt(px(16.0))
            .min_h(px(48.0))
            .flex_none()
            .pl(px(4.0))
            .pr(px(8.0))
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .bg(theme::raised())
            .children(self.selection_chip(cx))
            .child(
                div().min_w_0().py(px(5.0)).child(
                    Textarea::new(&self.message)
                        .appearance(false)
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .aria_label(tr("Message to the assistant", "Сообщение помощнику")),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .mb(px(6.0))
                    .child(div().flex_none().child(mode_menu(cx)))
                    .child(div().flex_1().min_w_0().flex().child(model_button(
                        &self.workspace,
                        self.catalog.as_ref(),
                        cx,
                    )))
                    .child(action),
            )
            .relative()
            .child(field_ring(&self.message, 12.0))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    ActsAtOnce,
    PlansFirst,
    AdvisesOnly,
}

impl Mode {
    const ALL: [Self; 3] = [Self::ActsAtOnce, Self::PlansFirst, Self::AdvisesOnly];

    fn of(settings: &Settings) -> Self {
        if settings.advises_only {
            Self::AdvisesOnly
        } else if settings.plans_first {
            Self::PlansFirst
        } else {
            Self::ActsAtOnce
        }
    }

    // "Advice only" leaves the choice between the other two as it was.
    fn choose(self, settings: &mut Settings) {
        settings.advises_only = self == Self::AdvisesOnly;
        if self != Self::AdvisesOnly {
            settings.plans_first = self == Self::PlansFirst;
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::ActsAtOnce => tr("Acts at once", "Делает сразу"),
            Self::PlansFirst => tr("Plan first", "Сначала план"),
            Self::AdvisesOnly => tr("Advice only", "Только советует"),
        }
    }
}

pub fn mode_menu(cx: &App) -> impl IntoElement + use<> {
    let current = Mode::of(cx.global::<Settings>());

    Button::new("agent-mode")
        .ghost()
        .with_size(Size::Small)
        .label(current.name())
        .accessibility_label(format!(
            "{}: {}",
            tr("Agent mode", "Режим агента"),
            current.name()
        ))
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
            Mode::ALL.into_iter().fold(menu, |menu, mode| {
                let item = PopupMenuItem::new(mode.name()).checked(mode == current);

                menu.item(item.on_click(move |_, window, cx| {
                    Settings::change(|settings| mode.choose(settings), cx);
                    window.refresh();
                }))
            })
        })
}

/// The model of the built-in agent, or the outside agent that answers instead.
pub fn model_button(
    workspace: &WeakEntity<Workspace>,
    catalog: Option<&Catalog>,
    cx: &App,
) -> Stateful<Div> {
    let settings = cx.global::<Settings>();
    let (name, page) = match settings.agent.kind() {
        AgentKind::BuiltIn => (chat_model_name(catalog, &settings.models), Page::Models),
        outside => {
            let chosen = settings.agent.models.get(&outside).and_then(|models| {
                let chosen = models.chosen.as_ref()?;
                models
                    .offered
                    .iter()
                    .find(|model| &model.model_id == chosen)
            });
            let name = match chosen {
                Some(model) => model.name.clone(),
                None => outside.name().to_owned(),
            };
            (name, Page::Agent)
        }
    };
    let workspace = workspace.clone();

    plain_button("chat-model", name.clone())
        .h(px(28.0))
        .flex_shrink_1()
        .min_w_0()
        .px(px(8.0))
        .rounded(px(6.0))
        .text_color(theme::muted())
        .hover(|style| style.text_color(theme::text()))
        .on_click(move |_, window, cx| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.show_settings_page(page, window, cx);
            });
        })
        .child(div().min_w_0().truncate().child(name))
}

fn unread_settings_warning(cx: &App) -> Option<Div> {
    cx.global::<Settings>().was_unreadable.then(|| {
        div()
            .mt(px(8.0))
            .flex_none()
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(theme::muted())
            .child(tr(
                "The settings could not be read, so “Advice only” is on. Check your settings",
                "Настройки не удалось прочитать, поэтому включён режим «Только советует». Проверьте настройки",
            ))
    })
}

fn open_models_label() -> &'static str {
    tr("Choose a model", "Выбрать модель")
}

fn choice(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    plain_button(id, label)
        .h(px(28.0))
        .px(px(12.0))
        .bg(theme::raised())
        .hover(|style| style.bg(theme::track()))
        .text_size(px(12.0))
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
            | Problem::Unfinished(Shortfall::Silent | Shortfall::Failed)
            | Problem::BrokenStream
            | Problem::ServerError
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
        Problem::CostIncreased {
            cost,
            estimate,
            is_sum,
            ..
        } => return earlier_charge(*cost, *estimate, *is_sum),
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
        Problem::Ask { .. } => tr("Go on with the next step?", "Сделать следующий шаг?"),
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
        Problem::Unfinished(Shortfall::Silent) => tr(
            "The answer came back empty. Send again",
            "Пришёл пустой ответ. Отправьте ещё раз",
        ),
        Problem::Unfinished(Shortfall::CutOff) => tr(
            "The answer was cut off at the length limit. Ask to go on, or send again",
            "Ответ обрезан по лимиту длины. Попросите продолжить или отправьте ещё раз",
        ),
        Problem::Unfinished(Shortfall::Filtered) => tr(
            "A content filter stopped the answer. Try other words",
            "Ответ остановил фильтр содержимого. Попробуйте другими словами",
        ),
        Problem::Unfinished(Shortfall::Refused) => tr(
            "The model refused to answer. Try other words or another model",
            "Модель отказалась отвечать. Попробуйте другими словами или другую модель",
        ),
        Problem::Unfinished(Shortfall::Failed) => tr(
            "The answer stopped with an error. Send again",
            "Ответ прервался из-за ошибки. Отправьте ещё раз",
        ),
        Problem::BrokenStream => tr(
            "The answer broke off before the end. Send again",
            "Ответ оборвался на середине. Отправьте ещё раз",
        ),
        Problem::BadRequest => tr(
            "The model did not accept the request. Send again or choose another model",
            "Модель не приняла запрос. Отправьте ещё раз или выберите другую модель",
        ),
        Problem::Blocked => tr(
            "OpenRouter blocked the request. Try other words or another model",
            "OpenRouter заблокировал запрос. Попробуйте другими словами или другую модель",
        ),
        Problem::TooLarge => tr(
            "The request is too large for the model. Select less and send again",
            "Запрос слишком большой для модели. Выделите меньше и отправьте ещё раз",
        ),
        Problem::ServerError => tr(
            "OpenRouter or the model has a fault now. Send again in a minute",
            "Сейчас сбой у OpenRouter или у модели. Отправьте ещё раз через минуту",
        ),
        Problem::NoProvider => tr(
            "No provider offers this model at its usual price now. Choose another model",
            "Сейчас никто не даёт эту модель по обычной цене. Выберите другую",
        ),
        Problem::CostAccepted => tr(
            "You accepted that charge. The request waits for you",
            "Вы приняли это списание. Запрос ждёт вас",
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

fn steps(exchange: &Exchange) -> Option<Div> {
    let rows = step_rows(exchange);

    (!rows.is_empty()).then(|| div().mt(px(16.0)).flex().flex_col().children(rows))
}

fn step_rows(exchange: &Exchange) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = exchange
        .steps
        .iter()
        // A step that a stop cut off was not done.
        .filter(|step| !step.is_cut)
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

    if let Some(is_running) = watching_state(exchange) {
        let text = watching_text(is_running).into();
        rows.push(step_row(rows.len(), text, is_running));
    }
    if is_pause_shown(exchange) {
        let text = tr(
            "Paused: you are changing the video",
            "Пауза: вы меняете ролик",
        );
        rows.push(marked_row(
            icon("pause", px(16.0), theme::text()).into_any_element(),
            text.into(),
            theme::text(),
        ));
    }

    rows
}

/// `Some(true)` while the files are watched, `Some(false)` when they were.
fn watching_state(exchange: &Exchange) -> Option<bool> {
    match exchange.watching {
        Some(Watching::Preparing | Watching::Looking(_)) => Some(true),
        Some(Watching::Seen) => Some(false),
        _ => None,
    }
}

fn is_pause_shown(exchange: &Exchange) -> bool {
    exchange.pause == Some(Pause::Asked) && exchange.state == TurnState::Cancelled
}

fn creating_text(kind: Kind) -> &'static str {
    match kind {
        Kind::Video => tr("Creating video", "Создаёт видео"),
        Kind::Image => tr("Creating image", "Создаёт картинку"),
        Kind::Music => tr("Creating music", "Создаёт музыку"),
        Kind::Effect => tr("Creating sound", "Создаёт звук"),
    }
}

fn watching_text(is_running: bool) -> &'static str {
    if is_running {
        tr("Watching your videos", "Смотрит видео")
    } else {
        tr("Watched your videos", "Видео просмотрены")
    }
}

fn step_row(index: usize, text: SharedString, is_running: bool) -> AnyElement {
    let mark = if is_running {
        spinner(("spinner", index)).into_any_element()
    } else {
        icon("check", px(16.0), theme::muted()).into_any_element()
    };

    let color = if is_running {
        theme::text()
    } else {
        theme::muted()
    };

    marked_row(mark, text, color)
}

fn marked_row(mark: AnyElement, text: SharedString, color: Hsla) -> AnyElement {
    div()
        .h(px(STEP_HEIGHT))
        .flex()
        .items_center()
        .gap(px(12.0))
        .text_color(color)
        .child(mark)
        .child(text)
        .into_any_element()
}

fn step_text(kind: StepKind, is_running: bool) -> &'static str {
    let (present, past) = match kind {
        StepKind::Project => (
            tr("Looking at the project", "Смотрит проект"),
            tr("Looked at the project", "Проект просмотрен"),
        ),
        StepKind::Frames => (
            tr("Looking at the frames", "Смотрит кадры"),
            tr("Looked at the frames", "Кадры просмотрены"),
        ),
        StepKind::Speech => (
            tr("Checking speech", "Проверяет речь"),
            tr("Speech check ended", "Речь проверена"),
        ),
        StepKind::Create => (
            tr("Starting to create", "Готовит создание"),
            tr("Started creating", "Создание запущено"),
        ),
        StepKind::Media => (
            tr("Looking at your videos", "Смотрит видео"),
            tr("Looked at your videos", "Видео просмотрены"),
        ),
        StepKind::Search => (
            tr("Searching your videos", "Ищет в видео"),
            tr("Searched your videos", "Поиск в видео закончен"),
        ),
        StepKind::Memes => (
            tr("Looking through your memes", "Смотрит мемы"),
            tr("Looked through your memes", "Мемы просмотрены"),
        ),
        StepKind::AddVideo => (
            tr("Adding a video", "Добавляет ролик"),
            tr("Added a video", "Ролик добавлен"),
        ),
        StepKind::Show => (
            tr("Showing the place", "Показывает место"),
            tr("Showed the place", "Место показано"),
        ),
        StepKind::Stop => (
            tr("Stopping", "Останавливает"),
            tr("Stopped", "Остановлено"),
        ),
        StepKind::SaveToLibrary => (
            tr("Saving to the library", "Сохраняет в библиотеку"),
            tr("Saved to the library", "Сохранено в библиотеку"),
        ),
        StepKind::Undo => (
            tr("Undoing", "Отменяет правку"),
            tr("Undid a change", "Правка отменена"),
        ),
        StepKind::Edit(EditKind::Clips) => (
            tr("Changing the clips", "Расставляет клипы"),
            tr("Changed the clips", "Клипы расставлены"),
        ),
        StepKind::Edit(EditKind::Color) => (
            tr("Setting the color", "Настраивает цвет"),
            tr("Set the color", "Цвет настроен"),
        ),
        StepKind::Edit(EditKind::Effects) => (
            tr("Changing the effects", "Меняет эффекты"),
            tr("Changed the effects", "Эффекты изменены"),
        ),
        StepKind::Edit(EditKind::Transitions) => (
            tr("Changing the transitions", "Меняет переходы"),
            tr("Changed the transitions", "Переходы изменены"),
        ),
        StepKind::Edit(EditKind::Text) => (
            tr("Changing the text", "Меняет текст"),
            tr("Changed the text", "Текст изменён"),
        ),
        StepKind::Edit(EditKind::Captions) => (
            tr("Changing the captions", "Меняет субтитры"),
            tr("Changed the captions", "Субтитры изменены"),
        ),
        StepKind::Edit(EditKind::Sound) => (
            tr("Changing the sound", "Меняет звук"),
            tr("Changed the sound", "Звук изменён"),
        ),
        StepKind::Edit(EditKind::Other) => (
            tr("Changing the video", "Меняет ролик"),
            tr("Changed the video", "Ролик изменён"),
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
        // A stopped reply has a row of its own.
        TurnState::Running | TurnState::Cancelling | TurnState::Done | TurnState::Cancelled => {
            return None;
        }
        TurnState::Failed => tr(
            "The assistant could not finish. Send the request again",
            "Помощник не смог закончить. Отправьте запрос ещё раз",
        ),
        TurnState::Stopped(AgentFailure::SlowStart) => tr(
            "The agent did not answer while it started. Send the request again",
            "Агент не ответил при запуске. Отправьте запрос ещё раз",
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

    Some(
        div()
            .mt(px(20.0))
            .flex()
            .gap(px(12.0))
            .text_color(theme::muted())
            .child(icon("warning", px(16.0), theme::text()).mt(px(3.0)))
            .child(div().flex_1().min_w_0().child(text)),
    )
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Follows new text, unless the person scrolled up to read.
        if self.scroll.offset().y + self.scroll.max_offset().y <= px(FOLLOW_SLACK) {
            self.scroll.scroll_to_bottom();
        }

        let assistant = self.assistant.read(cx);
        let is_stopping = assistant
            .exchanges
            .last()
            .is_some_and(|exchange| exchange.state == TurnState::Cancelling);
        let can_send = !is_stopping && !self.message.read(cx).value().trim().is_empty();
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
            .px(px(16.0))
            .pb(px(12.0))
            .text_size(px(12.0))
            .line_height(px(18.0))
            // In the text field Escape comes as the field's own action, elsewhere as the editor's.
            .on_action(cx.listener(|chat, _: &Escape, window, cx| chat.escape(window, cx)))
            .on_action(cx.listener(|chat, _: &CloseTop, window, cx| chat.escape(window, cx)))
            .child({
                let list = div()
                    .id("chat")
                    .min_h_0()
                    .px(px(16.0))
                    .pt(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(20.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(exchanges)
                    .children(self.first.as_ref().map(|first| {
                        bubble("first-message", first.text.clone().into(), theme::muted())
                    }))
                    .children(self.waiting.as_ref().map(|waiting| {
                        let text = waiting.text.clone().into();
                        let when = tr(
                            "Will be sent when the agent is done",
                            "Уйдёт, когда агент закончит",
                        );
                        div()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .gap(px(4.0))
                            .child(bubble("waiting-message", text, theme::muted()))
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .text_color(theme::muted())
                                    .child(when),
                            )
                    }))
                    .children(super::created::unanswered_payment(cx))
                    .children(unread_settings_warning(cx));
                let bar = Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always);

                // Out to the edges of the panel, so the bar does not cover the messages.
                div()
                    .relative()
                    .min_h_0()
                    .mx(px(-16.0))
                    .flex()
                    .flex_col()
                    .child(list)
                    .child(div().absolute().inset_0().child(bar))
            })
            .children(self.docked(cx))
            .child(self.input(can_send, cx))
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
