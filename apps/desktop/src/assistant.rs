use std::collections::BTreeMap;
use std::io::{Cursor, ErrorKind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use editor_agent::{
    Agent, AgentCommand, AgentEvent, AgentFailure, ApiError, BuiltinAgent, BuiltinSettings,
    CREATION_TIMEOUT, Changes, Confirmation, EditRequest, Halt, Ledger, LedgerError, MatchColor,
    Message, PermissionRequest, PlanStep, Scope, Thoroughness, ToolAction, ToolCall, ToolReply,
    TurnEnd, Usage, Work, describe_catalog, describe_project, describe_view, read_key,
};
use editor_core::{Author, MediaId, MessageId, Operation, Project, Video, VideoId};
use editor_engine::{PreviewFrame, video_pictures};
use gpui::{AppContext, Context, Entity, SharedString, Task, Window};
use image::{ImageFormat, RgbaImage};

use crate::account;
use crate::color_match;
use crate::creation::{self, Asked, order_of, started};
use crate::cut;
use crate::editor::history_text::{EditKind, edit_kind, sentence};
use crate::insert;
use crate::see::{self, Offer};
use crate::session::Session;
use crate::settings::{AgentKind, Settings, settings_folder};

const BIG_EDIT: &str = "This is a big edit and nothing was changed. Call propose_plan \
                        with the steps, then stop.";
const STOPPED: &str = "The person stopped the turn";
const PERSONS_STEP: &str = "The last change is the person's own and was left as it is. They can \
                            undo it themselves.";
const POLL_MILLIS: u64 = 16;
const SLOW_AFTER: Duration = Duration::from_secs(5);
const FRAME_EDGE: u32 = 512;
// A rough size of one step of the built-in agent, on the high side.
const CALL_INPUT_TOKENS: u64 = 6_000;
const CALL_OUTPUT_TOKENS: u64 = 500;
// Looking at the project and saying what was done.
const SPARE_CALLS: u64 = 3;
const THOROUGH_CALLS_PER_CALL: u64 = 2;
const MICRO_DOLLARS_PER_CENT: u64 = 10_000;
const AGENT_FOLDER: &str = "agent";
const CREATION_POLL: Duration = Duration::from_millis(200);
// The app answers before the tool call gives up on it.
const REPORT_MARGIN: Duration = Duration::from_secs(10);
pub const RAISE_MICRO_DOLLARS: i64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Project,
    Create,
    Frames,
    Edit(EditKind),
    Undo,
    Media,
    Search,
    Memes,
}

/// What the agent wants to do before a big edit.
pub struct Plan {
    pub steps: Vec<PlanStep>,
    pub thoroughness: Thoroughness,
    /// What doing it costs, for each thoroughness; none for an agent the app does not pay.
    prices: [Option<i64>; 3],
    pub state: PlanState,
}

impl Plan {
    pub fn price(&self) -> Option<i64> {
        self.prices[THOROUGHNESS
            .iter()
            .position(|&each| each == self.thoroughness)?]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlanState {
    Shown,
    Agreed,
    Declined,
}

pub const THOROUGHNESS: [Thoroughness; 3] = [
    Thoroughness::Fast,
    Thoroughness::Normal,
    Thoroughness::Thorough,
];

/// The paid description of source files that the agent's look asked for.
pub enum Watching {
    Offered(Arc<Offer>),
    Looking,
    Seen {
        spent_micro_dollars: i64,
    },
    Declined,
    /// Over a limit: the person raises it, takes the cheaper model or leaves it.
    Short {
        offer: Arc<Offer>,
        problem: Problem,
    },
    Failed(Problem),
}

pub struct Step {
    pub kind: StepKind,
    pub running: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TurnState {
    Running,
    Cancelling,
    Done,
    Cancelled,
    Failed,
    Stopped(AgentFailure),
}

/// Why the built-in agent did not finish, and so what the person can do about it.
#[derive(Clone)]
pub enum Problem {
    NoKey,
    NoKeychain,
    KeyRefused,
    NoModels,
    NoMoney,
    Network,
    Timeout,
    RateLimit,
    Model,
    TooManySteps,
    NoBudget,
    OverLimit {
        scope: Scope,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
        cheaper_micro_dollars: Option<i64>,
    },
    Ask {
        task_id: String,
        estimate_micro_dollars: i64,
        threshold_micro_dollars: i64,
    },
}

pub struct Exchange {
    message_id: MessageId,
    /// One request of the person: a plan and its go-ahead, or a message sent again, share it.
    task_id: String,
    /// What an outside agent spent on the task, as the ledger has it.
    outside_cost: i64,
    video_id: VideoId,
    pub agent: AgentKind,
    pub question: SharedString,
    pub reply: String,
    pub steps: Vec<Step>,
    pub permissions: Vec<PermissionRequest>,
    pub state: TurnState,
    pub problem: Option<Problem>,
    pub spent_micro_dollars: i64,
    /// What an outside agent had spent before this turn.
    cost_before: i64,
    pub has_edited: bool,
    pub is_writing: bool,
    /// Nothing has come from the agent for a while.
    pub is_slow: bool,
    pub watching: Option<Watching>,
    pub plan: Option<Plan>,
    changes: Changes,
    /// The person agreed to the plan this message carries out.
    is_agreed: bool,
}

impl Exchange {
    /// What the jobs this message asked for are counted under.
    pub fn task_id(&self) -> String {
        self.task_id.clone()
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state, TurnState::Running | TurnState::Cancelling)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Applied { can_undo: bool },
    Undone,
}

/// What a running agent was started with; another choice starts another agent.
#[derive(Clone, PartialEq, Eq)]
enum Config {
    Program(Option<AgentCommand>),
    BuiltIn {
        project_id: String,
        key_changes: u64,
        models: BTreeMap<String, String>,
        thoroughness: Thoroughness,
    },
}

enum Backend {
    Program(Agent),
    BuiltIn { agent: BuiltinAgent, ledger: Ledger },
}

impl Backend {
    fn send(&self, message: Message) {
        match self {
            Self::Program(agent) => agent.send(message),
            Self::BuiltIn { agent, .. } => agent.send(message),
        }
    }

    fn cancel(&self) {
        match self {
            Self::Program(agent) => agent.cancel(),
            Self::BuiltIn { agent, .. } => agent.cancel(),
        }
    }
}

enum NotStarted {
    Program(AgentFailure),
    BuiltIn(Problem),
}

struct Running {
    backend: Backend,
    config: Config,
    events: Receiver<AgentEvent>,
    cost_micro_dollars: i64,
    is_on_subscription: bool,
}

pub struct Assistant {
    session: Entity<Session>,
    pub exchanges: Vec<Exchange>,
    running: Option<Running>,
    spent_before: i64,
    /// The task limit of the built-in agent, for the line under the input.
    pub task_limit: Option<i64>,
    heard_at: Instant,
    preparing: Option<Task<()>>,
    polling: Option<Task<()>>,
}

impl Assistant {
    pub fn new(session: Entity<Session>) -> Self {
        Self {
            session,
            exchanges: Vec::new(),
            running: None,
            spent_before: 0,
            task_limit: None,
            heard_at: Instant::now(),
            preparing: None,
            polling: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.exchanges.last().is_some_and(Exchange::is_busy)
    }

    pub fn spent_micro_dollars(&self) -> i64 {
        let running = self.running.as_ref();
        let paid = running.filter(|running| !running.is_on_subscription);
        self.spent_before + paid.map_or(0, |running| running.cost_micro_dollars)
    }

    pub fn is_on_subscription(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.is_on_subscription)
    }

    pub fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let question = text.clone();
        self.send_as(question, text, None, None, window, cx);
    }

    /// The same request once more, on the budget it already has.
    pub fn send_again(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchanges.get(index) else {
            return;
        };
        let question = exchange.question.to_string();
        self.send_as(question.clone(), question, None, Some(index), window, cx);
    }

    /// `agreed` is the thoroughness of a plan the person agreed to, and `same_request` the
    /// exchange this one goes on with.
    fn send_as(
        &mut self,
        question: String,
        text: String,
        agreed: Option<Thoroughness>,
        same_request: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.handle_events(window, cx);

        let settings = cx.global::<Settings>();
        let (kind, command) = (settings.agent.kind, settings.agent.command());
        let config = match kind {
            AgentKind::BuiltIn => Config::BuiltIn {
                project_id: self.session.read(cx).project().project_id.to_string(),
                key_changes: account::KEY_CHANGES.load(Ordering::Relaxed),
                models: settings.models.clone(),
                thoroughness: agreed.unwrap_or(Thoroughness::Normal),
            },
            AgentKind::ClaudeCode | AgentKind::Other => Config::Program(command),
        };
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.config != config)
        {
            self.drop_agent();
        }

        let session = self.session.read(cx);
        let (folder, project) = (session.folder().to_owned(), session.project().clone());
        let video_id = session.video_id();
        let selected_clip = session.selected_clip().map(|placed| placed.clip.clip_id);
        let playhead = session.playback.read(cx).frame();

        // A new offer covers what an older one did; clicking both would pay twice.
        for exchange in &mut self.exchanges {
            if matches!(
                exchange.watching,
                Some(Watching::Offered(_) | Watching::Short { .. })
            ) {
                exchange.watching = Some(Watching::Declined);
            }
        }

        let message_id = MessageId::new();
        let (task_id, outside_cost) = same_request
            .and_then(|index| self.exchanges.get(index))
            .map_or_else(
                || (message_id.to_string(), 0),
                |exchange| (exchange.task_id.clone(), exchange.outside_cost),
            );
        let cost_now = self
            .running
            .as_ref()
            .map_or(0, |running| running.cost_micro_dollars);

        self.exchanges.push(Exchange {
            message_id,
            task_id: task_id.clone(),
            outside_cost,
            video_id,
            agent: kind,
            question: question.into(),
            reply: String::new(),
            steps: Vec::new(),
            permissions: Vec::new(),
            state: TurnState::Running,
            problem: None,
            spent_micro_dollars: 0,
            // The row of the task holds its whole cost, so what it had counts on.
            cost_before: cost_now - outside_cost,
            has_edited: false,
            is_writing: false,
            is_slow: false,
            watching: None,
            plan: None,
            changes: Changes {
                length_at_start: project.video(video_id).map_or(0, Video::duration),
                clips_added: 0,
            },
            is_agreed: agreed.is_some(),
        });
        self.heard_at = Instant::now();
        cx.notify();

        let needs_start = self.running.is_none();
        self.preparing = Some(cx.spawn_in(window, async move |assistant, cx| {
            let prepared = cx.background_spawn(async move {
                let view = describe_view(&project, video_id, selected_clip, playhead);
                let frame_png = frames_png(
                    folder,
                    project,
                    video_id,
                    &[playhead],
                    FRAME_EDGE,
                    video_pictures,
                )
                .ok()
                .and_then(|mut frames| frames.pop());
                let task_limit = matches!(config, Config::BuiltIn { .. })
                    .then(|| account::ledger().ok()?.task_limit(&task_id).ok()?)
                    .flatten();
                let started = needs_start.then(|| start_agent(config));
                let message = Message {
                    task_id,
                    text,
                    view,
                    frame_png,
                };
                (message, started, task_limit)
            });
            let (message, started, task_limit) = prepared.await;

            let _ = assistant.update_in(cx, |assistant, _, cx| {
                assistant.task_limit = task_limit;
                match started {
                    Some(Ok(running)) => assistant.running = Some(running),
                    Some(Err(NotStarted::Program(failure))) => assistant.stop(failure, cx),
                    Some(Err(NotStarted::BuiltIn(problem))) => assistant.fail(problem, cx),
                    None => {}
                }
                if let Some(running) = &assistant.running {
                    running.backend.send(message);
                }
            });
        }));
        // From here, so a slow start shows too.
        self.poll(window, cx);
    }

    /// A second call ends a process that does not answer the first one.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        for request in exchange.permissions.drain(..) {
            let _ = request.reply.send(false);
        }
        let task_id = exchange.task_id();
        creation::jobs(cx).update(cx, |jobs, cx| jobs.stop_request(&task_id, cx));

        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        let has_sent = self.preparing.as_ref().is_none_or(Task::is_ready);
        match exchange.state {
            // Nothing went to the agent yet, so it stays.
            TurnState::Running if !has_sent => {
                exchange.state = TurnState::Cancelled;
                self.preparing = None;
                self.drop_stopped_task();
            }
            TurnState::Running if let Some(running) = &self.running => {
                running.backend.cancel();
                exchange.state = TurnState::Cancelling;
            }
            TurnState::Running | TurnState::Cancelling => {
                exchange.state = TurnState::Cancelled;
                self.drop_agent();
            }
            _ => {}
        }
        cx.notify();
    }

    fn fail(&mut self, problem: Problem, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.last_mut()
            && exchange.is_busy()
        {
            exchange.problem = Some(problem);
            exchange.state = TurnState::Failed;
        }
        cx.notify();
    }

    /// Takes the question the built-in agent stopped on. Only a click of the person gets here.
    fn take_question(&mut self) -> Option<Problem> {
        let exchange = self.exchanges.last_mut()?;
        let problem = exchange.problem.take_if(|problem| {
            matches!(
                problem,
                Problem::OverLimit { .. } | Problem::Ask { .. } | Problem::TooManySteps
            )
        })?;
        exchange.state = TurnState::Running;
        exchange.is_writing = false;

        Some(problem)
    }

    /// Raises the limit that stopped the task and goes on with it.
    pub fn raise_limit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(running) = &self.running else {
            return;
        };
        let Backend::BuiltIn { ledger, .. } = &running.backend else {
            return;
        };
        let ledger = ledger.clone();
        let Some(Problem::OverLimit { scope, .. }) = self.take_question() else {
            return;
        };
        let Some(exchange) = self.exchanges.last() else {
            return;
        };
        let task_id = exchange.task_id();
        let project_id = self.session.read(cx).project().project_id.to_string();
        cx.notify();

        self.preparing = Some(cx.spawn_in(window, async move |assistant, cx| {
            let raised = cx
                .background_spawn(async move { raise(&ledger, scope, &task_id, &project_id) })
                .await;
            let _ = assistant.update_in(cx, |assistant, window, cx| match raised {
                Ok(task_limit) => {
                    assistant.task_limit = task_limit;
                    assistant.resume(window, cx, |agent| agent.resume(None));
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot raise the limit");
                    assistant.fail(Problem::NoBudget, cx);
                }
            });
        }));
    }

    pub fn use_cheaper_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_question().is_some() {
            self.resume(window, cx, BuiltinAgent::resume_cheaper);
        }
    }

    pub fn allow_price(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Problem::Ask {
            task_id,
            estimate_micro_dollars,
            ..
        }) = self.take_question()
        else {
            return;
        };
        let yes = Confirmation::given_by_the_person(&task_id, estimate_micro_dollars);
        self.resume(window, cx, |agent| agent.resume(Some(yes)));
    }

    /// Goes on with the task that made as many steps as one turn may, on the same budget.
    pub fn continue_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_question().is_some() {
            self.resume(window, cx, |agent| agent.resume(None));
        }
    }

    /// Ends the turn where it stopped.
    pub fn finish_without(&mut self, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.last_mut() {
            exchange.problem = None;
            exchange.state = TurnState::Cancelled;
            self.drop_stopped_task();
            cx.notify();
        }
    }

    fn drop_stopped_task(&self) {
        if let Some(Running {
            backend: Backend::BuiltIn { agent, .. },
            ..
        }) = &self.running
        {
            agent.cancel();
        }
    }

    fn resume(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        resume: impl FnOnce(&BuiltinAgent),
    ) {
        if let Some(Running {
            backend: Backend::BuiltIn { agent, .. },
            ..
        }) = &self.running
        {
            resume(agent);
            self.poll(window, cx);
            cx.notify();
        }
    }

    pub fn answer_permission(&mut self, index: usize, is_allowed: bool, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.last_mut()
            && index < exchange.permissions.len()
        {
            let request = exchange.permissions.remove(index);
            let _ = request.reply.send(is_allowed);
            cx.notify();
        }
    }

    pub fn change(&self, exchange: &Exchange, session: &Session) -> Option<Change> {
        if !exchange.has_edited {
            return None;
        }

        let editor = session.editor();
        let author = Author::Agent(exchange.message_id);
        let applied = editor.applied(exchange.video_id);
        let step = editor
            .entries(exchange.video_id)
            .iter()
            .rposition(|entry| entry.author == author);

        Some(match step {
            Some(index) if index < applied => Change::Applied {
                can_undo: index + 1 == applied,
            },
            _ => Change::Undone,
        })
    }

    pub fn undo(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchanges.get(index) else {
            return;
        };
        if self.change(exchange, self.session.read(cx)) == Some(Change::Applied { can_undo: true })
        {
            let video_id = exchange.video_id;
            self.session
                .update(cx, |session, cx| session.undo_video(video_id, window, cx));
            cx.notify();
        }
    }

    fn drop_agent(&mut self) {
        self.spent_before = self.spent_micro_dollars();
        self.running = None;
    }

    fn stop(&mut self, failure: AgentFailure, cx: &mut Context<Self>) {
        tracing::warn!(?failure, "the agent stopped");
        self.drop_agent();
        if let Some(exchange) = self.exchanges.last_mut()
            && exchange.is_busy()
        {
            exchange.permissions.clear();
            exchange.state = TurnState::Stopped(failure);
        }
        cx.notify();
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.heard_at = Instant::now();
        self.polling = Some(cx.spawn_in(window, async move |assistant, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MILLIS))
                    .await;
                let is_busy = assistant.update_in(cx, |assistant, window, cx| {
                    assistant.handle_events(window, cx);
                    assistant.watch_silence(cx);
                    assistant.is_busy()
                });
                if !matches!(is_busy, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn watch_silence(&mut self, cx: &mut Context<Self>) {
        let is_slow = self.heard_at.elapsed() >= SLOW_AFTER;
        if let Some(exchange) = self.exchanges.last_mut()
            && exchange.is_slow != is_slow
        {
            exchange.is_slow = is_slow;
            cx.notify();
        }
    }

    fn handle_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(running) = &self.running {
            let event = match running.events.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => AgentEvent::Stopped(AgentFailure::Crashed),
            };
            self.heard_at = Instant::now();
            self.handle(event, window, cx);
        }
    }

    /// What arrives between turns is dropped, and so are its reply channels.
    fn handle(&mut self, event: AgentEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            AgentEvent::Stopped(AgentFailure::SignInNeeded)
                if matches!(
                    self.running,
                    Some(Running {
                        config: Config::BuiltIn { .. },
                        ..
                    })
                ) =>
            {
                self.fail(Problem::KeyRefused, cx);
                self.drop_agent();
            }
            AgentEvent::Stopped(failure) => self.stop(failure, cx),
            AgentEvent::TaskSpent { micro_dollars } => {
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.spent_micro_dollars = micro_dollars;
                    cx.notify();
                }
            }
            AgentEvent::Cost { micro_dollars } => {
                if let Some(running) = &mut self.running {
                    running.cost_micro_dollars = micro_dollars;
                    cx.notify();
                }
                self.record_outside_cost(cx);
            }
            AgentEvent::OnSubscription => {
                if let Some(running) = &mut self.running {
                    running.is_on_subscription = true;
                    cx.notify();
                }
            }
            AgentEvent::Text(text) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    if !exchange.is_writing && !exchange.reply.is_empty() {
                        exchange.reply.push_str("\n\n");
                    }
                    let is_start = exchange.reply.is_empty();
                    exchange
                        .reply
                        .push_str(if is_start { text.trim_start() } else { &text });
                    exchange.is_writing = true;
                    cx.notify();
                }
            }
            AgentEvent::Tool(call) => self.run_tool(*call, window, cx),
            AgentEvent::Permission(request) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.permissions.push(request);
                    cx.notify();
                }
            }
            AgentEvent::Halted(halt) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.problem = Some(problem(halt));
                    cx.notify();
                }
            }
            AgentEvent::TurnEnded(end) => {
                if let Some(exchange) = self.exchanges.last_mut()
                    && exchange.is_busy()
                {
                    exchange.permissions.clear();
                    exchange.state = match end {
                        TurnEnd::Done => TurnState::Done,
                        TurnEnd::Cancelled => TurnState::Cancelled,
                        TurnEnd::Failed => TurnState::Failed,
                    };
                    cx.notify();
                }
            }
        }
    }

    /// The built-in agent writes its own calls; an outside agent only says what it spent.
    fn record_outside_cost(&mut self, cx: &mut Context<Self>) {
        let (Some(running), Some(exchange)) = (&self.running, self.exchanges.last_mut()) else {
            return;
        };
        if !matches!(running.config, Config::Program(_)) || running.is_on_subscription {
            return;
        }

        let cost = running.cost_micro_dollars - exchange.cost_before;
        exchange.outside_cost = cost;
        let task_id = exchange.task_id();
        let project_id = self.session.read(cx).project().project_id.to_string();
        let agent = match exchange.agent {
            AgentKind::ClaudeCode => "claude-code",
            AgentKind::BuiltIn | AgentKind::Other => "other-agent",
        };
        cx.background_spawn(async move {
            match account::ledger() {
                Ok(ledger) => ledger.record_agent_cost(&task_id, &project_id, agent, cost),
                Err(error) => tracing::warn!(%error, "cannot record what the agent spent"),
            }
        })
        .detach();
    }

    fn exchange_in(&mut self, state: TurnState) -> Option<&mut Exchange> {
        self.exchanges
            .last_mut()
            .filter(|exchange| exchange.state == state)
    }

    fn is_running(&self, message_id: MessageId) -> bool {
        self.exchanges.last().is_some_and(|exchange| {
            exchange.message_id == message_id && exchange.state == TurnState::Running
        })
    }

    fn run_tool(&mut self, call: ToolCall, window: &mut Window, cx: &mut Context<Self>) {
        let ToolCall { action, reply } = call;
        let Some(exchange) = self.exchange_in(TurnState::Running) else {
            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
            return;
        };
        let (message_id, video_id) = (exchange.message_id, exchange.video_id);
        let task_id = exchange.task_id();
        let (is_agreed, changes) = (exchange.is_agreed, exchange.changes);
        exchange.is_writing = false;
        let session = self.session.clone();
        let project = session.read(cx).project().clone();

        match action {
            ToolAction::GetProject => {
                let folder = session.read(cx).folder().to_owned();
                let jobs = creation::jobs(cx).read(cx).report(&folder);
                let text = describe_project(&project, video_id) + &jobs;
                self.answer(StepKind::Project, text, Vec::new(), reply, cx);
            }
            ToolAction::ViewFrames { at_ms } => {
                let Some(video) = project.video(video_id).filter(|video| video.duration() > 0)
                else {
                    let _ = reply.send(ToolReply::Refused("The video is empty".into()));
                    return;
                };
                let last = video.duration() - 1;
                let frames = at_ms
                    .iter()
                    .map(|at| {
                        let micros = at.saturating_mul(1000);
                        video.frame_rate.micros_to_frames(micros).clamp(0, last)
                    })
                    .collect();
                let text = "The frames, in the order of the times".into();
                self.answer(StepKind::Frames, text, frames, reply, cx);
            }
            ToolAction::Create {
                what,
                request,
                is_estimate,
            } => {
                let folder = session.read(cx).folder().to_owned();
                let asked = Asked {
                    folder: folder.clone(),
                    project: project.clone(),
                    video_id,
                    what,
                    request,
                    chosen: cx.global::<Settings>().models.clone(),
                };
                let project_id = project.project_id.to_string();
                cx.spawn(async move |assistant, cx| {
                    let planned = cx.background_spawn(async move { order_of(asked) }).await;
                    let _ = assistant.update(cx, |assistant, cx| match planned {
                        // A stopped turn buys nothing.
                        _ if !assistant.is_running(message_id) => {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        }
                        Ok((_, estimate)) if is_estimate => {
                            let text = format!(
                                "About {}. Nothing was started.",
                                editor_agent::dollars(estimate)
                            );
                            assistant.answer(StepKind::Project, text, Vec::new(), reply, cx);
                        }
                        Ok((order, estimate)) => {
                            let job_id = creation::jobs(cx).update(cx, |jobs, cx| {
                                jobs.start_for_task(order, folder, project_id, task_id, cx)
                            });
                            let text = started(job_id, estimate);
                            assistant.report_creation(job_id, message_id, text, reply, cx);
                        }
                        Err(why) => {
                            let _ = reply.send(ToolReply::Refused(why));
                        }
                    });
                })
                .detach();
            }
            ToolAction::GetTranscript { media_id } => {
                let folder = session.read(cx).folder().to_owned();
                cx.spawn(async move |assistant, cx| {
                    let text = cx
                        .background_spawn(async move { cut::transcript(&folder, media_id) })
                        .await;
                    let _ = assistant.update(cx, |assistant, cx| match text {
                        Some(text) => {
                            assistant.answer(StepKind::Project, text, Vec::new(), reply, cx);
                        }
                        None => {
                            let _ = reply.send(ToolReply::Refused(
                                "There is no transcript of this media. The person can make one: \
                                 Captions, then captions from speech"
                                    .into(),
                            ));
                        }
                    });
                })
                .detach();
            }
            ToolAction::ProposePlan {
                steps,
                estimated_cost_cents,
            } => {
                let chosen = cx.global::<Settings>().models.clone();
                let is_paid = cx.global::<Settings>().agent.kind == AgentKind::BuiltIn;
                cx.spawn(async move |assistant, cx| {
                    let count = steps.len() as u64;
                    let prices = cx
                        .background_spawn(async move {
                            if is_paid {
                                plan_prices(&chosen, count, estimated_cost_cents)
                            } else {
                                [None; 3]
                            }
                        })
                        .await;
                    let _ = assistant.update(cx, |assistant, cx| {
                        if !assistant.is_running(message_id) {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                            return;
                        }
                        if let Some(exchange) = assistant.exchanges.last_mut() {
                            exchange.plan = Some(Plan {
                                steps,
                                thoroughness: Thoroughness::Normal,
                                prices,
                                state: PlanState::Shown,
                            });
                            cx.notify();
                        }
                        let _ = reply.send(ToolReply::Done {
                            text:
                                "The plan is shown to the person. Stop now and wait; do not edit."
                                    .into(),
                            frames_png: Vec::new(),
                        });
                    });
                })
                .detach();
            }
            ToolAction::ViewMedia { media_id, at_ms } => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                self.look(StepKind::Media, project, reply, cx, move || {
                    see::view(&folder, &looked, video_id, media_id, &at_ms).map(|look| {
                        (
                            look.text,
                            look.frames_png,
                            look.undescribed.into_iter().collect(),
                        )
                    })
                });
            }
            ToolAction::GetScenes { media_id } => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                self.look(StepKind::Media, project, reply, cx, move || {
                    see::scenes(&folder, &looked, media_id).map(|look| {
                        (
                            look.text,
                            look.frames_png,
                            look.undescribed.into_iter().collect(),
                        )
                    })
                });
            }
            ToolAction::ListCatalog { kind } => {
                let text = describe_catalog(kind);
                self.answer(StepKind::Project, text, Vec::new(), reply, cx);
            }
            ToolAction::SearchMedia { query } => {
                let folder = session.read(cx).folder().to_owned();
                let searched = project.clone();
                self.look(StepKind::Search, project, reply, cx, move || {
                    let (text, undescribed) = see::find(&folder, &searched, &query);
                    Ok((text, Vec::new(), undescribed))
                });
            }
            ToolAction::Edit(request) => {
                let adds_clip = matches!(request, EditRequest::AddClip(_));
                let moves_clip = matches!(request, EditRequest::MoveClip(_));
                let gate = (!is_agreed && !cx.global::<Settings>().skips_plans).then_some(changes);
                let applied = request
                    .operation(&project, video_id)
                    .map_err(|error| format!("{error:#}"))
                    .and_then(|operation| {
                        if let Some(changes) = gate
                            && is_big_edit(
                                &project, video_id, &operation, changes, adds_clip, moves_clip,
                            )
                        {
                            return Err(BIG_EDIT.into());
                        }
                        session
                            .update(cx, |session, cx| {
                                session.apply_agent_edit(message_id, operation.clone(), window, cx)
                            })
                            .map_err(|error| error.to_string())?;
                        Ok(operation)
                    });
                let operation = match applied {
                    Ok(operation) => operation,
                    Err(refusal) => {
                        let _ = reply.send(ToolReply::Refused(refusal));
                        return;
                    }
                };
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.changes.clips_added += u32::from(adds_clip);
                }
                self.edited(&project, &operation, None, reply, cx);
            }
            ToolAction::SearchMemes(search) => {
                self.look(StepKind::Memes, project, reply, cx, move || {
                    insert::search_memes(&search).map(|text| (text, Vec::new(), Vec::new()))
                });
            }
            ToolAction::Cut(request) => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let prepared = cx
                        .background_spawn(async move {
                            cut::prepare(&folder, &looked, video_id, &request)
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        assistant.insert(message_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::MatchColor(request) => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let prepared = cx
                        .background_spawn(async move {
                            let MatchColor {
                                clip_id,
                                like_clip_id,
                            } = request;
                            color_match::like(&folder, &looked, video_id, clip_id, like_clip_id)
                                .map(|operation| (operation, None))
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        assistant.insert(message_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::Insert(request) => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let prepared = cx
                        .background_spawn(async move {
                            insert::prepare(&folder, &looked, video_id, &request)
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        assistant.insert(message_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::Undo => {
                if !session.read(cx).editor().can_undo(video_id) {
                    let _ = reply.send(ToolReply::Refused("There is nothing to undo".into()));
                    return;
                }
                if !session.read(cx).editor().last_step_is_agents(video_id) {
                    let _ = reply.send(ToolReply::Refused(PERSONS_STEP.into()));
                    return;
                }
                session.update(cx, |session, cx| session.undo_video(video_id, window, cx));
                let text = format!(
                    "Undone. {}",
                    length_text(session.read(cx).project(), video_id)
                );
                self.answer(StepKind::Undo, text, Vec::new(), reply, cx);
            }
        }
    }

    fn insert(
        &mut self,
        message_id: MessageId,
        prepared: Result<(Operation, Option<String>)>,
        reply: Sender<ToolReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let skips_plans = cx.global::<Settings>().skips_plans;
        let Some(exchange) = self
            .exchange_in(TurnState::Running)
            .filter(|exchange| exchange.message_id == message_id)
        else {
            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
            return;
        };
        let video_id = exchange.video_id;
        let gate = (!exchange.is_agreed && !skips_plans).then_some(exchange.changes);
        let project = self.session.read(cx).project().clone();
        let applied = prepared.and_then(|(operation, note)| {
            if let Some(changes) = gate
                && is_big_edit(&project, video_id, &operation, changes, false, false)
            {
                bail!(BIG_EDIT);
            }
            self.session.update(cx, |session, cx| {
                session.apply_agent_edit(message_id, operation.clone(), window, cx)
            })?;
            Ok((operation, note))
        });

        match applied {
            Ok((operation, note)) => self.edited(&project, &operation, note, reply, cx),
            Err(error) => {
                tracing::info!("the agent could not add from the library");
                let _ = reply.send(ToolReply::Refused(format!("{error:#}")));
            }
        }
    }

    fn edited(
        &mut self,
        project: &Project,
        operation: &Operation,
        note: Option<String>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        exchange.has_edited = true;
        let video_id = exchange.video_id;

        let edited = self.session.read(cx).project().clone();
        let frames = project
            .video(video_id)
            .zip(edited.video(video_id))
            .filter(|(_, after)| after.duration() > 0)
            .map(|(before, after)| after.first_change_since(before).min(after.duration() - 1));
        let mut text = format!(
            "{}. {}",
            sentence(operation),
            length_text(&edited, video_id)
        );
        if let Some(note) = note {
            text = format!("{text}. {note}");
        }
        let kind = StepKind::Edit(edit_kind(operation));
        self.answer(kind, text, frames.into_iter().collect(), reply, cx);
    }

    fn step(&mut self, kind: StepKind, cx: &mut Context<Self>) -> Option<(usize, usize)> {
        let exchange_index = self.exchanges.len().checked_sub(1)?;
        let steps = &mut self.exchanges[exchange_index].steps;
        if steps.last().is_none_or(|step| step.kind != kind) {
            steps.push(Step { kind, running: 0 });
        }
        cx.notify();

        Some((exchange_index, steps.len() - 1))
    }

    /// Runs a look at the source files in the background. When it finds files that nobody has
    /// described, the person gets the price of a description, once for each message.
    fn look(
        &mut self,
        kind: StepKind,
        project: Arc<Project>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
        run: impl FnOnce() -> Result<(String, Vec<Vec<u8>>, Vec<MediaId>)> + Send + 'static,
    ) {
        let Some((exchange_index, step_index)) = self.step(kind, cx) else {
            return;
        };
        self.exchanges[exchange_index].steps[step_index].running += 1;
        let may_offer = self.exchanges[exchange_index].watching.is_none();
        let folder = self.session.read(cx).folder().to_owned();
        let chosen = cx.global::<Settings>().models.clone();

        cx.spawn(async move |assistant, cx| {
            let found = cx.background_spawn(async move { run() }).await;
            let undescribed = assistant
                .update(cx, |assistant, cx| {
                    assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                    cx.notify();
                    let (answer, undescribed) = match found {
                        Ok((mut text, frames_png, undescribed)) => {
                            if may_offer && !undescribed.is_empty() {
                                text.push_str(
                                    "\nScenes not described yet cost money to describe; the person \
                                     is asked. Do not wait for it.",
                                );
                            }
                            (ToolReply::Done { text, frames_png }, undescribed)
                        }
                        Err(error) => {
                            tracing::warn!(
                                error = format!("{error:#}"),
                                "cannot look for the agent"
                            );
                            (ToolReply::Refused(format!("{error:#}")), Vec::new())
                        }
                    };
                    let _ = reply.send(answer);
                    undescribed
                })
                .unwrap_or_default();
            if !may_offer || undescribed.is_empty() {
                return;
            }

            // After the reply: making the offer reads every file, and the agent does not wait.
            let offer = cx
                .background_spawn(
                    async move { see::offer(&folder, &project, &undescribed, &chosen) },
                )
                .await;
            let _ = assistant.update(cx, |assistant, cx| {
                let exchange = &mut assistant.exchanges[exchange_index];
                if let Some(offer) = offer.filter(|_| exchange.watching.is_none()) {
                    exchange.watching = Some(Watching::Offered(Arc::new(offer)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn set_thoroughness(&mut self, index: usize, choice: usize, cx: &mut Context<Self>) {
        let plan = self.exchanges.get_mut(index).and_then(|e| e.plan.as_mut());
        if let Some(plan) = plan {
            plan.thoroughness = THOROUGHNESS[choice.min(THOROUGHNESS.len() - 1)];
            cx.notify();
        }
    }

    /// The person agreed: the plan goes back to the agent, and its edits are one step.
    pub fn agree_to_plan(
        &mut self,
        index: usize,
        question: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        let Some(plan) = self.exchanges.get_mut(index).and_then(|e| e.plan.as_mut()) else {
            return;
        };
        if plan.state != PlanState::Shown {
            return;
        }
        plan.state = PlanState::Agreed;
        let steps: Vec<String> = plan
            .steps
            .iter()
            .enumerate()
            .map(|(number, step)| format!("{}. {}", number + 1, step.text))
            .collect();
        let thoroughness = plan.thoroughness;
        let check = match thoroughness {
            Thoroughness::Thorough => {
                "\nAfter each step look with view_frames and fix what is wrong."
            }
            Thoroughness::Fast | Thoroughness::Normal => "",
        };
        let text = format!(
            "The person agreed to your plan. Do it now:\n{}{check}",
            steps.join("\n")
        );
        self.send_as(question, text, Some(thoroughness), Some(index), window, cx);
    }

    pub fn decline_plan(&mut self, index: usize, cx: &mut Context<Self>) {
        let plan = self.exchanges.get_mut(index).and_then(|e| e.plan.as_mut());
        if let Some(plan) = plan
            && plan.state == PlanState::Shown
        {
            plan.state = PlanState::Declined;
            cx.notify();
        }
    }

    /// Only the click on the card with the price gets here.
    pub fn allow_watching(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        let project_id = self.session.read(cx).project().project_id.to_string();
        let folder = self.session.read(cx).folder().to_owned();
        let Some(exchange) = self.exchanges.get_mut(exchange_index) else {
            return;
        };
        let Some(Watching::Offered(offer) | Watching::Short { offer, .. }) = &exchange.watching
        else {
            return;
        };
        let offer = offer.clone();
        let task_id = exchange.task_id();
        exchange.watching = Some(Watching::Looking);
        cx.notify();

        cx.spawn(async move |assistant, cx| {
            let (spent, looked) = see::watch(offer.clone(), folder, project_id, task_id).await;
            let _ = assistant.update(cx, |assistant, cx| {
                assistant.spent_before = assistant.spent_before.saturating_add(spent);
                if let Some(exchange) = assistant.exchanges.get_mut(exchange_index) {
                    // The line under the input counts the whole task, so the look too.
                    exchange.spent_micro_dollars =
                        exchange.spent_micro_dollars.saturating_add(spent);
                    exchange.watching = Some(match looked {
                        Ok(()) => Watching::Seen {
                            spent_micro_dollars: spent,
                        },
                        Err(problem @ Problem::OverLimit { .. }) => {
                            Watching::Short { offer, problem }
                        }
                        Err(problem) => Watching::Failed(problem),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn raise_for_watching(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        let Some(Watching::Short {
            problem: Problem::OverLimit { scope, .. },
            ..
        }) = self
            .exchanges
            .get(exchange_index)
            .and_then(|exchange| exchange.watching.as_ref())
        else {
            return;
        };
        let scope = *scope;
        let Some(exchange) = self.exchanges.get(exchange_index) else {
            return;
        };
        let task_id = exchange.task_id();
        let project_id = self.session.read(cx).project().project_id.to_string();

        cx.spawn(async move |assistant, cx| {
            let raised = cx
                .background_spawn(async move {
                    let ledger = account::ledger()?;
                    anyhow::Ok(raise(&ledger, scope, &task_id, &project_id)?)
                })
                .await;
            let _ = assistant.update(cx, |assistant, cx| match raised {
                Ok(task_limit) => {
                    assistant.task_limit = task_limit;
                    assistant.allow_watching(exchange_index, cx);
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot raise the limit");
                    if let Some(exchange) = assistant.exchanges.get_mut(exchange_index) {
                        exchange.watching = Some(Watching::Failed(Problem::NoBudget));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn watch_cheaper(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchanges.get_mut(exchange_index) else {
            return;
        };
        let Some(Watching::Short { offer, .. }) = &exchange.watching else {
            return;
        };
        if let Some(cheaper) = offer.with_cheaper() {
            exchange.watching = Some(Watching::Offered(Arc::new(cheaper)));
            self.allow_watching(exchange_index, cx);
        }
    }

    pub fn decline_watching(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.get_mut(exchange_index)
            && matches!(
                exchange.watching,
                Some(Watching::Offered(_) | Watching::Short { .. })
            )
        {
            exchange.watching = Some(Watching::Declined);
            cx.notify();
        }
    }

    /// The agent hears of a job once its request is sent or the person said no: until then
    /// nothing runs.
    fn report_creation(
        &mut self,
        job_id: u64,
        message_id: MessageId,
        text: String,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let deadline = Instant::now() + CREATION_TIMEOUT - REPORT_MARGIN;
        cx.spawn(async move |assistant, cx| {
            loop {
                cx.background_executor().timer(CREATION_POLL).await;
                let told = assistant.update(cx, |assistant, cx| {
                    let jobs = creation::jobs(cx);
                    let outcome = jobs.read(cx).outcome(job_id);
                    if !assistant.is_running(message_id) {
                        let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        return true;
                    }
                    let text = match outcome {
                        Some(Ok(())) => text.clone(),
                        Some(Err(why)) => {
                            let _ = reply.send(ToolReply::Refused(why));
                            return true;
                        }
                        None if Instant::now() < deadline => return false,
                        None => format!(
                            "Job {job_id} still waits for the person's answer to the price. \
                             Nothing was sent"
                        ),
                    };
                    assistant.answer(StepKind::Create, text, Vec::new(), reply.clone(), cx);
                    true
                });
                if told.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn answer(
        &mut self,
        kind: StepKind,
        text: String,
        frames: Vec<i64>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let Some((exchange_index, step_index)) = self.step(kind, cx) else {
            return;
        };

        if frames.is_empty() {
            let _ = reply.send(ToolReply::Done {
                text,
                frames_png: Vec::new(),
            });
            return;
        }

        self.exchanges[exchange_index].steps[step_index].running += 1;
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project = session.project().clone();
        let video_id = self.exchanges[exchange_index].video_id;

        cx.spawn(async move |assistant, cx| {
            let drawn = cx
                .background_spawn(async move {
                    frames_png(
                        folder,
                        project,
                        video_id,
                        &frames,
                        FRAME_EDGE,
                        video_pictures,
                    )
                })
                .await;
            let _ = reply.send(match drawn {
                Ok(frames_png) => ToolReply::Done { text, frames_png },
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot draw for the agent");
                    ToolReply::Refused(format!("{text}. The frames could not be drawn"))
                }
            });

            let _ = assistant.update(cx, |assistant, cx| {
                assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                cx.notify();
            });
        })
        .detach();
    }
}

fn length_text(project: &Project, video_id: VideoId) -> String {
    let micros = project.video(video_id).map_or(0, |video| {
        video.frame_rate.frames_to_micros(video.duration())
    });
    let tenths = micros / 100_000;

    format!("The video is now {}.{} s long", tenths / 10, tenths % 10)
}

/// The composed picture, or the clean one that may be generated from.
type Render = fn(PathBuf, Arc<Project>, VideoId, &[i64], u32, u32) -> Result<Vec<PreviewFrame>>;

pub(crate) fn frames_png(
    folder: PathBuf,
    project: Arc<Project>,
    video_id: VideoId,
    frames: &[i64],
    edge: u32,
    render: Render,
) -> Result<Vec<Vec<u8>>> {
    let video = project.video(video_id).context("the video is gone")?;
    let longest = video.width.max(video.height).max(edge);
    let (width, height) = (video.width * edge / longest, video.height * edge / longest);

    render(folder, project, video_id, frames, width, height)?
        .into_iter()
        .map(|picture| png(picture.width, picture.height, picture.bgra))
        .collect()
}

pub(crate) fn png(width: u32, height: u32, mut bgra: Vec<u8>) -> Result<Vec<u8>> {
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    let image = RgbaImage::from_raw(width, height, bgra).context("the frame has a wrong size")?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, ImageFormat::Png)?;

    Ok(png.into_inner())
}

pub(crate) fn problem(halt: Halt) -> Problem {
    match halt {
        Halt::Budget(
            LedgerError::OverLimit {
                scope,
                left_micro_dollars,
                estimate_micro_dollars,
            },
            cheaper_micro_dollars,
        ) => Problem::OverLimit {
            scope,
            left_micro_dollars,
            estimate_micro_dollars,
            cheaper_micro_dollars,
        },
        Halt::Budget(
            LedgerError::NeedsConfirmation {
                task_id,
                estimate_micro_dollars,
                threshold_micro_dollars,
            },
            _,
        ) => Problem::Ask {
            task_id,
            estimate_micro_dollars,
            threshold_micro_dollars,
        },
        Halt::Budget(..) => Problem::NoBudget,
        Halt::Api(ApiError::KeyRefused) => Problem::KeyRefused,
        Halt::Api(ApiError::NoMoney) => Problem::NoMoney,
        Halt::Api(ApiError::Network) => Problem::Network,
        Halt::Api(ApiError::Timeout) => Problem::Timeout,
        Halt::Api(ApiError::RateLimit) => Problem::RateLimit,
        Halt::Api(_) => Problem::Model,
        Halt::TooManySteps => Problem::TooManySteps,
    }
}

fn is_big_edit(
    project: &Project,
    video_id: VideoId,
    operation: &Operation,
    changes: Changes,
    adds_clip: bool,
    moves_clip: bool,
) -> bool {
    let mut after = project.clone();

    operation.apply(&mut after).is_ok()
        && after
            .video(video_id)
            .is_some_and(|video| changes.needs_plan(video.duration(), adds_clip, moves_clip))
}

pub(crate) fn raise(
    ledger: &Ledger,
    scope: Scope,
    task_id: &str,
    project_id: &str,
) -> Result<Option<i64>, LedgerError> {
    let more = RAISE_MICRO_DOLLARS;
    ledger.add_allowance_chosen_by_the_person(scope, task_id, project_id, more)?;
    ledger.task_limit(task_id)
}

fn start_agent(config: Config) -> Result<Running, NotStarted> {
    let (backend, events) = match &config {
        Config::Program(command) => start_program(command.clone()).map_err(NotStarted::Program)?,
        Config::BuiltIn {
            project_id,
            models,
            thoroughness,
            ..
        } => start_built_in(project_id.clone(), models, *thoroughness)
            .map_err(NotStarted::BuiltIn)?,
    };

    Ok(Running {
        backend,
        config,
        events,
        cost_micro_dollars: 0,
        is_on_subscription: false,
    })
}

fn start_built_in(
    project_id: String,
    models: &BTreeMap<String, String>,
    thoroughness: Thoroughness,
) -> Result<(Backend, Receiver<AgentEvent>), Problem> {
    let key = read_key()
        .map_err(|_| Problem::NoKeychain)?
        .ok_or(Problem::NoKey)?;
    let client = account::client(Some(key)).map_err(|_| Problem::Network)?;
    let ledger = account::ledger().map_err(|_| Problem::NoBudget)?;
    let catalog = account::catalog(&client).ok_or(Problem::NoModels)?;
    let model = account::model_for(&catalog, models, Work::Chat, thoroughness)
        .cloned()
        .ok_or(Problem::NoModels)?;
    let cheaper = catalog.automatic(Work::Chat, Thoroughness::Fast).cloned();

    let settings = BuiltinSettings {
        client,
        ledger: ledger.clone(),
        cheaper: cheaper.filter(|cheaper| cheaper.model_id != model.model_id),
        model,
        project_id,
    };
    let (agent, events) = BuiltinAgent::start(settings).map_err(|error| {
        tracing::warn!(
            error = format!("{error:#}"),
            "cannot start the built-in agent"
        );
        Problem::Model
    })?;

    Ok((Backend::BuiltIn { agent, ledger }, events))
}

fn start_program(
    command: Option<AgentCommand>,
) -> Result<(Backend, Receiver<AgentEvent>), AgentFailure> {
    let command = command.ok_or(AgentFailure::ProgramNotFound)?;
    let folder = settings_folder()
        .ok_or(AgentFailure::Crashed)?
        .join(AGENT_FOLDER);
    let started = std::fs::create_dir_all(&folder)
        .and_then(|()| std::env::current_exe())
        .map_err(anyhow::Error::from)
        .and_then(|editor| Agent::start(command, folder, editor));

    match started {
        Ok((agent, events)) => Ok((Backend::Program(agent), events)),
        Err(error) => {
            let is_missing = error.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|cause| cause.kind() == ErrorKind::NotFound)
            });
            Err(if is_missing {
                AgentFailure::ProgramNotFound
            } else {
                AgentFailure::Crashed
            })
        }
    }
}

/// What a plan of so many steps costs with the chat model of each thoroughness.
fn plan_prices(
    chosen: &BTreeMap<String, String>,
    steps: u64,
    stated_cents: u64,
) -> [Option<i64>; 3] {
    let catalog = account::saved_catalog();
    let calls = steps + SPARE_CALLS;
    let creation = i64::try_from(stated_cents * MICRO_DOLLARS_PER_CENT).unwrap_or(0);

    THOROUGHNESS.map(|thoroughness| {
        let model = account::model_for(catalog.as_ref()?, chosen, Work::Chat, thoroughness)?;
        let calls = match thoroughness {
            Thoroughness::Thorough => calls * THOROUGH_CALLS_PER_CALL,
            Thoroughness::Fast | Thoroughness::Normal => calls,
        };
        let price = model.estimate(Usage::Tokens {
            input: calls * CALL_INPUT_TOKENS,
            output: calls * CALL_OUTPUT_TOKENS,
        })?;

        Some(price.saturating_add(creation))
    })
}
