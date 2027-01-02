mod create_form;
mod orders;
mod permission_card;
mod review_panel;
mod selection;
mod shot_card;
mod voice;
mod work;

pub(crate) use create_form::Making;
pub(super) use work::stop_button;

use create_form::{Closed, CreateForm, Ordered};

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use editor_agent::{
    AgentCommand, AgentFailure, MAX_REQUEST_FILES, Refused, Scope, Shortfall, Work, dollars,
};
use editor_core::{Item, MediaId, MediaKind, VideoId};
use gpui::{
    Anchor, AnyElement, App, AppContext, ClickEvent, Context, Div, ElementId, Entity, FocusHandle,
    FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Render, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, WeakEntity, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Enter, Escape, InputEvent, Textarea, TextareaState};
use gpui_component::label::Label;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::text::{MarkdownExtensions, TextView};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable, Size};

use super::created::{add_label, earlier_charge, may_stop_asking, show_clip, stop_asking_line};
use super::history_text::EditKind;
use super::status_bar::{Activity, activity};
use crate::app::Workspace;
use crate::assistant::{
    Assistant, Exchange, Pause, PlanState, Problem, Step, StepKind, THOROUGHNESS, TurnState,
    Watching,
};
use crate::creation::{self, Job, Jobs, State};
use crate::language::{Language, spent_dollars, tr};
use crate::model_menu::{Groups, ModelMenu, OpenProviders, Trigger};
use crate::parts::{
    Segmented, clock_text, field_ring, icon, opener, plain_button, primary_button, quiet_button,
    spinner,
};
use crate::playback::Listening;
use crate::projects::plural;
use crate::session::{RequestFiles, Session};
use crate::settings::{AgentKind, Page, Settings};
use crate::theme;

const INPUT_LINES: usize = 6;
const STEP_HEIGHT: f32 = 32.0;
// The list follows new text only this close to its end; a larger gap takes back small scrolls.
const FOLLOW_SLACK: f32 = 1.0;
const STEP_PICTURE_WIDTH: f32 = 28.0;
const STEP_PICTURE_HEIGHT: f32 = 50.0;
const MICRO_DOLLARS_PER_CENT: i64 = 10_000;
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

/// The menu that picks who chats and edits, and with which model.
pub fn chat_model_menu(window: &mut Window, cx: &mut App) -> Entity<ModelMenu> {
    cx.new(|cx| {
        let title = tr("Model", "Модель");
        ModelMenu::new(
            Work::Chat,
            title,
            Groups::Agents,
            Trigger::Inline,
            window,
            cx,
        )
    })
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
    model_menu: Entity<ModelMenu>,
    waiting: Option<Waiting>,
    first: Option<FirstRequest>,
    /// The files the first request was sent with.
    first_files: Vec<MediaId>,
    /// The long blocks of the permission questions that the person opened.
    unfolded: HashSet<(usize, usize)>,
    /// The reply whose return the person was asked about.
    returning: Option<usize>,
    /// The groups of steps the person opened: the reply, and where in its text the group is.
    opened_steps: HashSet<(usize, usize)>,
    /// What the input says while it is empty.
    placeholder: &'static str,
    /// The jobs that were seen as done: what was done before the chat opened is not news.
    seen_done: HashSet<u64>,
    create: Entity<CreateForm>,
    /// The "+" of the input, where the keyboard goes after an order.
    create_focus: FocusHandle,
    /// What the create form was opened from.
    form_opener: Option<FocusHandle>,
    /// By `task_id`: how many messages stand before an order.
    order_places: HashMap<String, usize>,
    /// The messages that were there when the project opened.
    opened_with: usize,
    /// The job whose cancel waits for the person's yes.
    cancelling: Option<u64>,
    listening: Listening,
    /// The sound that plays and its checked file.
    listening_to: Option<(MediaId, PathBuf)>,
    /// The sound that was pressed, while its file is looked up.
    finding_sound: Option<(MediaId, Task<()>)>,
    /// The result the person marked, with the task it belongs to.
    chosen_result: Option<(String, MediaId)>,
    /// The count of key changes that the last look at the key saw.
    key_changes: Option<u64>,
    dictation: voice::Dictation,
    _subscriptions: [Subscription; 9],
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
        let create = cx.new(|cx| CreateForm::new(session.clone(), workspace.clone(), window, cx));
        let model_menu = chat_model_menu(window, cx);
        let subscriptions = [
            cx.subscribe_in(
                &model_menu,
                window,
                |chat, _, _: &OpenProviders, window, cx| {
                    let workspace = chat.workspace.clone();
                    // Leaving the editor updates the chat, which is held here.
                    window.defer(cx, move |window, cx| {
                        let _ = workspace.update(cx, |workspace, cx| {
                            workspace.show_settings_page(Page::Agent, window, cx);
                        });
                    });
                },
            ),
            // The chat is drawn from its cache, so a change in the form has to reach it.
            cx.observe(&create, |_, _, cx| cx.notify()),
            cx.subscribe_in(&create, window, |chat, _, ordered: &Ordered, window, cx| {
                chat.note_order(ordered, window, cx);
            }),
            cx.subscribe_in(&create, window, |chat, _, _: &Closed, window, cx| {
                chat.leave_form(window, cx);
            }),
            cx.observe_in(&jobs, window, |chat, _, window, cx| {
                chat.compare_finished(window, cx);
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

        let opened_with = assistant.read(cx).exchanges.len();
        let seen_done = jobs
            .read(cx)
            .list
            .iter()
            .filter(|job| matches!(job.state, State::Done { .. }))
            .map(|job| job.job_id)
            .collect();
        let mut chat = Self {
            create,
            create_focus: cx.focus_handle().tab_stop(true),
            form_opener: None,
            order_places: HashMap::new(),
            opened_with,
            cancelling: None,
            listening: Listening::default(),
            listening_to: None,
            finding_sound: None,
            chosen_result: None,
            key_changes: None,
            session,
            workspace,
            assistant,
            model_menu,
            message,
            scroll: ScrollHandle::new(),
            jobs,
            waiting: None,
            first,
            first_files: Vec::new(),
            unfolded: HashSet::new(),
            returning: None,
            opened_steps: HashSet::new(),
            placeholder: "",
            seen_done,
            dictation: voice::Dictation::Idle,
            _subscriptions: subscriptions,
        };
        chat.update_placeholder(window, cx);

        chat
    }

    pub(in crate::editor) fn open_form(
        &mut self,
        making: Making,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A change of what is made keeps the first opener.
        if self.create.read(cx).making().is_none() {
            self.form_opener = opener(window, cx);
        }
        self.create
            .update(cx, |create, cx| create.open(making, window, cx));
    }

    /// Back to the opener of the closed form, or else the next letters are a message.
    fn leave_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.form_opener.take() {
            Some(opener) => window.focus(&opener, cx),
            None => self
                .message
                .update(cx, |message, cx| message.focus(window, cx)),
        }
    }

    fn note_order(&mut self, ordered: &Ordered, window: &mut Window, cx: &mut Context<Self>) {
        let jobs = self.jobs.read(cx);
        let job = jobs.list.iter().find(|job| job.job_id == ordered.job_id);
        if let Some(task_id) = job.map(|job| job.task_id.clone()) {
            let before = self.assistant.read(cx).exchanges.len();
            self.order_places.insert(task_id, before);
        }
        self.scroll.scroll_to_bottom();
        // Deferred: the dialog about the face gives the focus back to what it came from.
        cx.defer_in(window, Self::leave_form);
        cx.notify();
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

    /// Also after Settings, where the key is entered and the list is fetched.
    pub fn read_catalog(&mut self, cx: &mut Context<Self>) {
        self.model_menu.update(cx, |menu, cx| menu.read_sources(cx));
    }

    /// A change of the agent shows before and after when it takes its place in front of the
    /// person. Each finished job is looked at once.
    fn compare_finished(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let mut newest = None;
        for job in &self.jobs.read(cx).list {
            let State::Done { aside, .. } = &job.state else {
                continue;
            };
            if !self.seen_done.insert(job.job_id) {
                continue;
            }
            let Some(change) = &job.order.change else {
                continue;
            };
            if job.is_asked_by_agent()
                && job.folder == session.folder()
                && change.video_id == session.video_id()
                && !change.is_extension
                && change.is_placed
                && aside.is_none()
            {
                newest = Some((job.task_id.clone(), change.clone()));
            }
        }
        let Some((task_id, change)) = newest else {
            return;
        };
        let before = orders::project_before(session, &change);
        self.chosen_result.take_if(|(task, _)| *task == task_id);
        if before.is_none() {
            return;
        }

        show_clip(&self.session, change.clip.clip_id, window, cx);
        self.session
            .update(cx, |session, cx| session.set_compare(before, cx));
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A turn can have ended with its news not heard yet: what waited goes first.
        self.settle(window, cx);
        self.drop_dictation(window, cx);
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

    pub(in crate::editor) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.read(cx).making().is_some() {
            self.create.update(cx, |create, cx| create.close(cx));
            self.leave_form(window, cx);
        // A card that asks is answered first.
        } else if self.returning.take().is_some() || self.drop_dictation(window, cx) {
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
        let task_id = exchange.task_id();
        let exchanges = &self.assistant.read(cx).exchanges;
        // A request sent again shows its jobs once, under the newest reply.
        let is_newest_of_task = !exchanges[index + 1..]
            .iter()
            .any(|later| later.task_id() == task_id);
        let made = if is_newest_of_task {
            self.made(&task_id, cx)
        } else {
            Vec::new()
        };
        let folder = self.session.read(cx).folder();
        let is_asking = self.jobs.read(cx).of_task(folder, &task_id).any(Job::asks);
        // While it waits for the person there is nothing to wait for on their side.
        let shows_steps = !(exchange.is_busy() && is_asking);
        let reply = self.reply(index, exchange, shows_steps, cx);
        let assistant = self.assistant.read(cx);
        let advises_only = cx.global::<Settings>().advises_only;
        let suggestions = (index + 1 == assistant.exchanges.len()
            && exchange.state == TurnState::Done
            && !exchange.reply.is_empty()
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
            .children(new_provider(index, exchanges).map(provider_divider))
            .child(question)
            .children(reply)
            .children((!made.is_empty()).then(|| {
                div()
                    .mt(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .children(made)
            }))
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
            .children(problem(exchange, cx))
            .children(self.settings_link(index, exchange, cx))
            .children(self.watching(index, exchange, cx))
            .children(self.plan(index, exchange, cx))
            .children(self.send_again(index, exchange, cx))
    }

    /// What the agent wrote and did, in order. The steps between two texts fold into one row;
    /// a reply that runs, or was stopped last, also shows the step it is at.
    fn reply(
        &self,
        index: usize,
        exchange: &Exchange,
        shows_steps: bool,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let is_stopped_last = index + 1 == self.assistant.read(cx).exchanges.len()
            && exchange.state == TurnState::Cancelled
            && !exchange.is_restored;
        let is_open_ended = exchange.is_busy() || is_stopped_last;
        let is_blank = |from: usize, to: usize| exchange.reply[from..to].trim().is_empty();
        let mut groups: Vec<(usize, Vec<Row>)> = Vec::new();
        for (reply_len, row) in work_rows(exchange) {
            match groups.last_mut() {
                Some((start, rows)) if is_blank(*start, reply_len) => rows.push(row),
                _ => groups.push((reply_len, vec![row])),
            }
        }
        if !shows_steps {
            groups.clear();
        }

        let text = |from: usize, to: usize| {
            (!is_blank(from, to)).then(|| {
                let text = exchange.reply[from..to].trim().to_owned();

                div()
                    .id(SharedString::from(format!("reply-{index}-{from}")))
                    .mt(px(20.0))
                    .line_height(px(22.0))
                    .child(formatted(index, from, text.into()))
                    .into_any_element()
            })
        };
        let mut shown = Vec::new();
        let mut from = 0;
        // Rows are numbered over the whole reply: their spinners need ids of their own.
        let mut first = 0;
        let group_count = groups.len();
        for (number, (start, mut rows)) in groups.into_iter().enumerate() {
            shown.extend(text(from, start));
            from = start;
            let is_last = number + 1 == group_count;
            let current = (is_open_ended && is_blank(start, exchange.reply.len()))
                .then(|| rows.pop())
                .flatten()
                .map(|row| self.work_row(index, first + rows.len(), row, cx));
            // The time of the whole turn, on its last row.
            let seconds = (is_last && !is_open_ended).then_some(exchange.worked_seconds);
            let folded = (!rows.is_empty())
                .then(|| self.folded_steps((index, start), &rows, first, seconds, cx));
            first += rows.len() + usize::from(current.is_some());
            shown.push(
                div()
                    .mt(px(16.0))
                    .flex()
                    .flex_col()
                    .children(folded)
                    .children(current)
                    .into_any_element(),
            );
        }
        shown.extend(text(from, exchange.reply.len()));

        shown
    }

    /// A step that changed things which are still there shows them on a press.
    fn work_row(&self, reply: usize, number: usize, row: Row, cx: &Context<Self>) -> AnyElement {
        let element = row_element(number, row);
        let Row::Step(step) = row else {
            return element;
        };
        let session = self.session.read(cx);
        let is_there = |(video_id, items): &&(VideoId, Arc<HashSet<Item>>)| {
            *video_id == session.video_id()
                && session
                    .video()
                    .items()
                    .iter()
                    .any(|item| items.contains(item))
        };
        let places = step.places.as_ref().filter(|_| step.running == 0);
        let Some((_, items)) = places.filter(is_there) else {
            return element;
        };
        let items = items.clone();
        let tip = tr("Show on the timeline", "Показать на таймлайне");
        let id = SharedString::from(format!("step-{reply}-{number}"));

        plain_button(id, step_text(step.kind, false))
            .w_full()
            .hover(|style| style.bg(theme::raised()))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_click(cx.listener(move |chat, _, _, cx| chat.show_items(&items, cx)))
            .child(element)
            .into_any_element()
    }

    fn show_items(&self, items: &HashSet<Item>, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let (layer, project) = (session.agent_layer.clone(), session.project().clone());
        if let Some(video) = project.video(session.video_id()) {
            layer.update(cx, |layer, cx| layer.light(video, items, cx));
        }
    }

    /// "N steps": the rows under it are built once the person opens it.
    fn folded_steps(
        &self,
        group: (usize, usize),
        rows: &[Row],
        first: usize,
        seconds: Option<u64>,
        cx: &Context<Self>,
    ) -> Div {
        let count = rows.len() as u64;
        let mut label = match Language::current() {
            Language::English if count == 1 => "1 step".to_owned(),
            Language::English => format!("{count} steps"),
            Language::Russian => {
                let unit = plural(count, ["шаг", "шага", "шагов"]);
                format!("{count} {unit}")
            }
        };
        let failed_count = rows.iter().filter(|row| row.is_failed()).count();
        let mark = if failed_count > 0 {
            label = format!("{label} · {}: {failed_count}", tr("failed", "не вышло"));
            icon("warning", px(16.0), theme::text())
        } else {
            icon("check", px(16.0), theme::muted())
        };
        let label = SharedString::from(label);
        let is_opened = self.opened_steps.contains(&group);
        let chevron = if is_opened {
            "chevron-down"
        } else {
            "chevron-right"
        };
        let id = SharedString::from(format!("steps-{}-{}", group.0, group.1));
        let row = plain_button(id, label.clone())
            .aria_expanded(is_opened)
            .w_full()
            .h(px(STEP_HEIGHT))
            .gap(px(12.0))
            .text_color(theme::muted())
            .hover(|style| style.text_color(theme::text()))
            .on_click(cx.listener(move |chat, _, _, cx| {
                if !chat.opened_steps.remove(&group) {
                    chat.opened_steps.insert(group);
                }
                cx.notify();
            }))
            .child(mark)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(label)
                    .child(icon(chevron, px(14.0), theme::muted())),
            )
            .child(div().flex_1())
            .children(seconds.map(|seconds| clock_text(seconds as i64)));

        div()
            .flex()
            .flex_col()
            .child(row)
            .children(is_opened.then(|| {
                let rows = rows.iter().enumerate();
                div().flex().flex_col().children(
                    rows.map(|(number, row)| self.work_row(group.0, first + number, *row, cx)),
                )
            }))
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
                                chat.create.update(cx, |create, cx| create.close(cx));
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

                let text = problem_text(problem, watching_hold_meaning());

                Some(
                    card.child(div().mb(px(8.0)).child(text))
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

                let text = shown_problem_text(problem, watching_hold_meaning(), cx);

                Some(card.child(text).children(models))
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
                let finish = tr("Finish without this", "Закончить без этого").to_owned();
                let cheaper = cheaper_micro_dollars.map(|hold| {
                    let label = tr("Cheaper model, hold", "Модель дешевле, резерв");
                    (Answer::Cheaper, format!("{label} {}", price_up(hold)))
                });
                [
                    Some((Answer::Raise, add_label())),
                    Some((Answer::Finish, finish)),
                    cheaper,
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
                        tr("Continue, hold", "Продолжить, резерв"),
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
        let is_about_hold = matches!(problem, Problem::OverLimit { .. } | Problem::Ask { .. });
        let mut text = shown_problem_text(problem, step_hold_meaning(), cx);
        if is_about_hold && exchange.spent_micro_dollars > 0 {
            let spent = tr(
                "Spent on this request, including money still held:",
                "Потрачено на эту просьбу, включая ещё не списанные резервы:",
            );
            let sum = spent_dollars(exchange.spent_micro_dollars);
            text = format!("{spent} {sum}.\n{text}");
        }

        Some(
            div()
                .mt(px(20.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(div().mb(px(8.0)).child(text))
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

    /// The "+" that opens the menu of what can be created.
    fn create_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let chat = cx.weak_entity();

        Button::new("chat-create")
            .ghost()
            .with_size(Size::Small)
            .icon(Icon::empty().path("icons/plus.svg"))
            .accessibility_label(tr("Create", "Создать"))
            .track_focus(&self.create_focus)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                let menu = menu.label(tr("Create", "Создать"));
                Making::ALL.into_iter().fold(menu, |menu, making| {
                    let menu = if making == Making::Change {
                        menu.separator()
                    } else {
                        menu
                    };
                    let icon = Icon::empty().path(format!("icons/{}.svg", making.mark()));
                    let item = PopupMenuItem::new(making.label()).icon(icon);
                    let chat = chat.clone();

                    menu.item(item.on_click(move |_, window, cx| {
                        let chat = chat.clone();
                        // After the menu has given the focus back.
                        window.defer(cx, move |window, cx| {
                            let _ = chat.update(cx, |chat, cx| {
                                // What the menu gave the focus to is gone with it.
                                window.focus(&chat.create_focus, cx);
                                chat.open_form(making, window, cx);
                            });
                        });
                    }))
                })
            })
    }

    fn input(&self, can_send: bool, cx: &Context<Self>) -> Div {
        if self.create.read(cx).making().is_some() {
            let prompt = self.create.read(cx).prompt();

            return div()
                .mt(px(16.0))
                .flex_none()
                .p(px(8.0))
                .rounded(px(12.0))
                .bg(theme::raised())
                .relative()
                .child(self.create.clone())
                .child(
                    div()
                        .absolute()
                        .left(px(8.0))
                        .bottom(px(8.0))
                        .child(self.create_menu(cx)),
                )
                .child(field_ring(prompt, 12.0));
        }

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
            .on_click(cx.listener(|chat, event: &ClickEvent, window, cx| {
                // The press took the focus: the next letters would edit the video.
                chat.message
                    .update(cx, |message, cx| message.focus(window, cx));
                // The second press of a double click that bought must not send.
                if event.click_count() <= 1 {
                    chat.send(window, cx);
                }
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
            .children(self.dictation_status(cx))
            .child(
                div()
                    .min_w_0()
                    .py(px(5.0))
                    // A readonly field handles no Enter, so it arrives here.
                    .when(self.is_dictating(), |field| {
                        field.on_action(cx.listener(|chat, enter: &Enter, window, cx| {
                            if !enter.shift {
                                chat.send(window, cx);
                            }
                        }))
                    })
                    .child(
                        Textarea::new(&self.message)
                            // What is heard is written here: an edit would be written over.
                            .readonly(self.is_dictating())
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
                    .child(div().flex_none().child(self.create_menu(cx)))
                    .child(div().flex_none().child(mode_menu(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .child(self.model_menu.clone()),
                    )
                    .child(self.dictation_button(cx))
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
fn shown_problem_text(problem: &Problem, hold_meaning: &str, cx: &App) -> String {
    let mut text = problem_text(problem, hold_meaning);
    let asks_to_send = matches!(
        problem,
        Problem::Model
            | Problem::Network
            | Problem::Timeout
            | Problem::RateLimit
            | Problem::NoModels
            | Problem::Unfinished(_)
            | Problem::BrokenStream
            | Problem::BadRequest
            | Problem::Blocked
            | Problem::TooLarge
            | Problem::ServerError
    );
    if asks_to_send {
        drop_advice_while_paused(&mut text, cx);
    }

    text
}

fn drop_advice_while_paused(text: &mut String, cx: &App) {
    if crate::creation::jobs(cx).read(cx).unanswered.is_some()
        && let Some(end) = text.rfind(". ")
    {
        text.truncate(end);
    }
}

fn step_hold_meaning() -> &'static str {
    tr(
        "A step usually costs less than its hold, often several times less. The first step or one \
         after a pause can cost about as much, and a long answer can go a little over the limit. \
         The real price is recorded after the step.",
        "Шаг обычно стоит меньше резерва, часто в несколько раз. Первый шаг или шаг после паузы \
         может стоить почти столько же, а длинный ответ — немного превысить лимит. Настоящая цена \
         записывается после шага.",
    )
}

fn watching_hold_meaning() -> &'static str {
    tr(
        "The hold is a ceiling for the budget check before the step, not its expected price. The \
         real price is recorded after it.",
        "Резерв — это потолок для проверки бюджета до шага, а не его ожидаемая цена. Настоящая \
         цена записывается после шага.",
    )
}

fn problem_text(problem: &Problem, hold_meaning: &str) -> String {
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
                format!(
                    "На следующий шаг нужен резерв {price}, а {budget} осталось {left}. {hold_meaning}\nЧто делаем?"
                )
            } else {
                format!(
                    "The next step needs a hold of {price}, and {budget} has {left} left. {hold_meaning}\nWhat do we do?"
                )
            };
        }
        Problem::Ask { .. } => {
            let question = tr("Go on with the next step?", "Сделать следующий шаг?");
            return format!("{question} {hold_meaning}");
        }
        Problem::NoKey => tr(
            "The built-in agent needs your OpenRouter key. Add it in Settings",
            "Встроенному агенту нужен ваш ключ OpenRouter. Добавьте его в настройках",
        ),
        Problem::NoKeychain => tr(
            "No keychain is available on this computer. Choose another agent in the model menu",
            "На этом компьютере нет связки ключей. Выберите другого агента в меню моделей",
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
            "The model refused to answer. Choose another model. Or try other words",
            "Модель отказалась отвечать. Выберите другую модель. Или попробуйте другими словами",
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
            "The model did not accept the request. Choose another model. Or send again",
            "Модель не приняла запрос. Выберите другую модель. Или отправьте ещё раз",
        ),
        Problem::Blocked => tr(
            "OpenRouter blocked the request. Choose another model. Or try other words",
            "OpenRouter заблокировал запрос. Выберите другую модель. Или попробуйте другими словами",
        ),
        Problem::TooLarge => tr(
            "The request is too large for the model. Select less. Then send again",
            "Запрос слишком большой для модели. Выделите меньше. Потом отправьте ещё раз",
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
fn formatted(index: usize, from: usize, text: SharedString) -> TextView {
    let id = SharedString::from(format!("reply-text-{index}-{from}"));

    TextView::markdown(id, text)
        .selectable(true)
        .markdown_extensions(MarkdownExtensions::default().raw_html(false))
        .link(|_, _| None)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
}

/// A line of the work on a reply. Its element is built only when it shows.
#[derive(Clone, Copy)]
enum Row<'a> {
    Step(&'a Step),
    Watching { is_running: bool },
    Paused,
}

impl Row<'_> {
    fn is_failed(self) -> bool {
        matches!(self, Self::Step(step) if step.is_failed && step.running == 0)
    }
}

/// Each row with the length of the reply when it began.
fn work_rows(exchange: &Exchange) -> Vec<(usize, Row<'_>)> {
    let mut rows: Vec<(usize, Row)> = exchange
        .steps
        .iter()
        // A step that a stop cut off was not done.
        .filter(|step| !step.is_cut)
        .map(|step| (step.reply_len, Row::Step(step)))
        .collect();

    if let Some(is_running) = watching_state(exchange) {
        let began = exchange.watch_reply_len;
        // A watch that ended goes before the steps of its place, so it never stands as current.
        let position = rows.partition_point(|&(reply_len, _)| {
            reply_len < began || (is_running && reply_len == began)
        });
        rows.insert(position, (began, Row::Watching { is_running }));
    }
    if is_pause_shown(exchange) {
        rows.push((exchange.reply.len(), Row::Paused));
    }

    rows
}

fn row_element(number: usize, row: Row) -> AnyElement {
    match row {
        Row::Step(step) => {
            let is_running = step.running > 0;
            let label = step_text(step.kind, is_running);
            if row.is_failed() {
                let text = format!("{label} · {}", tr("failed", "не вышло"));
                let mark = icon("warning", px(16.0), theme::text()).into_any_element();

                return marked_row(mark, text.into(), theme::text());
            }
            let text = match step.percent.filter(|_| is_running) {
                Some(percent) => format!("{label} · {percent}%").into(),
                None => SharedString::from(label),
            };

            step_row(number, text, is_running)
        }
        Row::Watching { is_running } => {
            step_row(number, watching_text(is_running).into(), is_running)
        }
        Row::Paused => {
            let text = tr(
                "Paused: you are changing the video",
                "Пауза: вы меняете ролик",
            );
            let mark = icon("pause", px(16.0), theme::text()).into_any_element();

            marked_row(mark, text.into(), theme::text())
        }
    }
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
        StepKind::Action => (tr("Action", "Действие"), tr("Action", "Действие")),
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

/// The provider of a reply when the last one that answered before it was another. A reply that
/// never began names nobody, and neither does a restored one.
fn new_provider(index: usize, exchanges: &[Exchange]) -> Option<AgentKind> {
    let agent = exchanges[index].answered_by?;
    let mut earlier = exchanges[..index].iter().rev();
    let before = earlier.find_map(|exchange| exchange.answered_by)?;

    (before != agent).then_some(agent)
}

fn provider_divider(agent: AgentKind) -> Div {
    let provider = agent.provider_name();
    let text = match Language::current() {
        Language::English => format!("{provider} answers now and has the recent messages"),
        Language::Russian => format!("Теперь отвечает {provider} и видит последние сообщения"),
    };
    let line = || div().flex_1().h(px(1.0)).bg(theme::line());

    div()
        .mt(px(8.0))
        .mb(px(16.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(11.0))
        .text_color(theme::muted())
        .child(line())
        .child(div().min_w_0().child(text))
        .child(line())
}

fn problem(exchange: &Exchange, cx: &App) -> Option<Div> {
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
        TurnState::Stopped(AgentFailure::Quiet) => tr(
            "The agent stopped answering. Send the request again",
            "Агент перестал отвечать. Отправьте запрос ещё раз",
        ),
        TurnState::Stopped(AgentFailure::Crashed) => tr(
            "The assistant stopped. Send the request again",
            "Помощник остановился. Отправьте запрос ещё раз",
        ),
        TurnState::Stopped(AgentFailure::UnsafeConfiguration) => tr(
            "The editor could not limit Codex access to files, commands, and personal services. Update Codex ACP. Then try again.",
            "Редактор не смог ограничить доступ Codex к файлам, командам и личным сервисам. Обновите Codex ACP. Потом попробуйте ещё раз.",
        ),
        TurnState::Stopped(AgentFailure::SlowConfiguration) => tr(
            "Checking the limits of Codex took too long, so it was not started. Try again.",
            "Проверка ограничений Codex заняла слишком много времени, поэтому он не запущен. Попробуйте ещё раз.",
        ),
        TurnState::Stopped(AgentFailure::NotAsking) => tr(
            "The agent is not in the mode in which it asks before it acts, so it was stopped. Check its own settings and the rules of your organization, or choose another agent in the model menu",
            "Агент не в том режиме, в котором он спрашивает перед действиями, поэтому он остановлен. Проверьте его настройки и правила вашей организации или выберите другого агента в меню моделей",
        ),
        TurnState::Stopped(AgentFailure::ProgramNotFound) if is_claude => tr(
            "Claude Code needs Node.js. Install it, or choose another agent in the model menu",
            "Claude Code нужен Node.js. Установите его или выберите другого агента в меню моделей",
        ),
        TurnState::Stopped(AgentFailure::ProgramNotFound) => tr(
            "The agent program was not found. Check the command in Settings",
            "Программа агента не найдена. Проверьте команду в настройках",
        ),
        TurnState::Stopped(AgentFailure::SignInNeeded) if is_claude => tr(
            "Sign in to Claude Code in Settings, under Agent",
            "Войдите в Claude Code в настройках, в разделе «Агент»",
        ),
        TurnState::Stopped(AgentFailure::SignInNeeded) => tr(
            "Sign in to the agent: see Settings, Agent",
            "Войдите в агента: см. настройки, раздел «Агент»",
        ),
    };
    let mut text = text.to_owned();
    // The other failures say what to change in the settings, which still helps while paused.
    if matches!(
        exchange.state,
        TurnState::Failed
            | TurnState::Stopped(
                AgentFailure::SlowStart
                    | AgentFailure::Quiet
                    | AgentFailure::Crashed
                    | AgentFailure::SlowConfiguration
                    | AgentFailure::UnsafeConfiguration
            )
    ) {
        drop_advice_while_paused(&mut text, cx);
    }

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
        self.look_for_key(cx);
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
        let orders = self.orders(cx);
        let mut messages: Vec<Div> = Vec::new();
        for count in 0..=assistant.exchanges.len() {
            if let Some(index) = count.checked_sub(1) {
                messages.push(self.exchange(index, &assistant.exchanges[index], cx));
            }
            let ordered = orders.iter().filter(|(before, _)| *before == count);
            messages.extend(ordered.filter_map(|(_, task_id)| self.order(task_id, cx)));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .px(px(16.0))
            .pb(px(12.0))
            .text_size(px(12.0))
            .line_height(px(18.0))
            // In the text field Escape comes as the field's own action, elsewhere as `CloseTop`.
            .on_action(cx.listener(|chat, _: &Escape, window, cx| chat.escape(window, cx)))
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
                    .children(messages)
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
