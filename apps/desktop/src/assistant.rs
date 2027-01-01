mod saved;
mod ship;
mod shots;

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, ErrorKind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use editor_agent::{
    Agent, AgentCommand, AgentEvent, AgentFailure, AllowanceOffer, ApiError, AttachedFrame,
    BuiltinAgent, BuiltinSettings, CREATION_TIMEOUT, Changes, ChangesByVideo, Confirmation,
    CreateRequest, Creation, EditRequest, Halt, Ledger, LedgerError, MUSE_FOLDER, MatchColor,
    Message, PermissionKind, PermissionRequest, PlanStep, Refused, Scope, Screen, Selected,
    Shortfall, Submission, Suggestion, Thoroughness, ToolAction, ToolCall, ToolReply, TurnEnd,
    Usage, Work, Yes, describe_catalog, describe_changes, describe_project, describe_view,
    read_key, removes_material,
};
use editor_core::{
    Author, ChatMessage, Finding, HistoryEntry, Item, MediaId, MessageId, Operation,
    OperationError, PlatformTable, Project, ReplySteps, TrackKind, VideoId,
};
use editor_engine::{ExportStatus, PreviewFrame, video_pictures};
use editor_media::{Evened, even_loudness};
use gpui::{App, AppContext, Context, Entity, Global, SharedString, Subscription, Task, Window};
use gpui_component::WindowExt;
use image::{ImageFormat, RgbaImage};

use crate::account;
use crate::color_match;
use crate::creation::{
    self, Asked, AskedBy, Jobs, Kind, Place, Quote, order_of, started, total_price,
};
use crate::cut;
use crate::editor::history_text::{EditKind, age_text, edit_kind, sentence};
use crate::editor::is_cropping;
use crate::editor::speech_job::stored_voice_words;
use crate::insert;
use crate::language::tr;
use crate::see::{self, Offer, WatchConsent};
use crate::session::{
    CaptionSelection, ExportState, LibrarySave, Panel, PersonEdited, Session, VideoSwitched,
    write_canvas,
};
use crate::settings::{self, AgentKind, LastStart, Settings, settings_folder, sign_in};

pub use shots::ShotCard;

const MAX_SHOWN_REFUSALS: usize = 50;
const BIG_EDIT: &str = "This is a big edit and nothing was changed. Call propose_plan \
                        with the steps, then stop.";
const KEEPS_MATERIAL: &str = "The person has not agreed that the cheaper model removes, cuts \
                              or replaces what is in the video: nothing was changed. Do not try \
                              another way. Finish the rest of the request. If it asks for this \
                              change, offer it with suggest, naming what goes and its time. undo \
                              still takes back an edit of this reply.";
const STOPPED: &str = "The person stopped the turn: stop now";
const SOUND_PLACED_BY_ITSELF: &str = " When ready, it goes to the timeline as voice at the playhead by itself: do not add it. If it \
     is longer than the video has left there, it stays in the media and get_project says so.";
const ADVICE_ONLY: &str = "The person wants advice only: nothing was changed. Do not try another \
                           way. Name each edit, its time and the reason, and offer it with \
                           suggest.";
const ADVICE_NOTE: &str = "\nAdvice only is on: the editor refuses every change. Offer each edit \
                           with suggest, with its time and the reason. A press there agrees to \
                           edits, so ask a question in plain text, without suggest.";
const ACTS_AT_ONCE_NOTE: &str = "\nNo approval is needed: apply the edits, and call propose_plan \
                                 only if the person asks for a plan. A question you must ask about \
                                 a vague request still comes first.";
const FIRST_REQUEST_NOTE: &str = "\nThis is the first request and the project has no brief. \
                                  If it names no edit, no audience and no goal (\"make something \
                                  cool for Instagram\"), make no edit and no plan in this reply: \
                                  look at the footage, ask ONE short question with two or three \
                                  likely answers in suggest, and stop. The subject of the footage, \
                                  the platform and a word of praise do not answer it.";
const SPENDS_UNASKED_NOTE: &str = "\nThe person is not asked about prices: start a paid \
                                   creation only when they asked in this request to create \
                                   something. Put your own idea in suggest, with its price in \
                                   the text.";
const OTHER_VIDEO: &str = "The person opened another video: nothing was changed. Stop now.";
const PLAN_WAITS: &str = "The plan waits for the person: nothing was changed. Stop now.";
const PLAN_ALREADY_AGREED: &str = "The person already approved the plan. Do not ask again: \
                                   go on with it now.";
const EDITED_BEFORE_PLAN: &str = "You already changed the video in this reply. Call undo, then \
                                  propose_plan with every step, the undone ones too.";
const PERSONS_STEP: &str = "The last change is the person's own and was left as it is. They can \
                            undo it themselves: tell them.";
const GO_ON: &str = "Go on with the request below: you were stopped before it was done. What you \
    did is still there unless the person changed it: read get_project again, keep the person's \
    edits and do only what is left. It also lists the paid creations already ordered: do not \
    order them again.\n\nThe request: ";
const EDITED_MEANWHILE: &str = "The person changed the video while you waited: nothing was \
    changed. Read get_project again, keep the person's edits, then go on.";
const POLL_MILLIS: u64 = 16;
const SLOW_AFTER: Duration = Duration::from_secs(5);
const ANSWER_PAUSE: Duration = Duration::from_millis(500);
const FRAME_EDGE: u32 = 512;
const MAX_LISTED_VIDEOS: usize = 100;
const MAX_VIDEO_NAME_CHARS: usize = 80;
const MAX_REPORTED_EXPORTS: usize = 20;
const MAX_REPORTED_BEATS: usize = 1000;
const MICROS_PER_MILLISECOND: i64 = 1000;
const MAX_RECENT_EDITS: usize = 4;
const MAX_EDIT_LABEL_CHARS: usize = 300;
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
    Speech,
    Project,
    Create,
    Frames,
    Edit(EditKind),
    Undo,
    Media,
    Search,
    Memes,
    AddVideo,
    Show,
    Stop,
    SaveToLibrary,
    /// A call that failed before it had a step of its own.
    Action,
}

/// What a look that lacks descriptions does next.
enum NextWatch {
    Stopped,
    /// What was waited for may have described these files: look once more.
    LookAgain,
    Start,
    Wait,
    /// It was watched and some files are still not described: one watch does not take them all.
    Watched,
    /// Why there are no descriptions.
    Missing(&'static str),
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
    /// The files are read for their price; nothing is sent.
    Preparing,
    /// The limits or "advice only" want the person's yes.
    Offered(Arc<Offer>),
    Looking(Submission),
    Seen,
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
    pub percent: Option<u32>,
    /// A stop came before it ended.
    pub is_cut: bool,
    pub is_failed: bool,
    /// How long the reply was when the step began, in bytes: the chat shows it there.
    pub reply_len: usize,
    /// What the step changed, for its row in the chat to show. Not saved.
    pub places: Option<(VideoId, Arc<HashSet<Item>>)>,
}

/// A manual edit stopped the turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    /// The card asks the person whether to go on.
    Asked,
    /// The person goes on alone.
    Left,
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

/// Why the agent did not finish, and so what the person can do about it.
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
    NoProvider,
    ModelGone,
    TooManySteps,
    /// The turn ended without a whole answer, of the built-in agent or an outside one.
    Unfinished(Shortfall),
    BrokenStream,
    BadRequest,
    Blocked,
    TooLarge,
    ServerError,
    /// The charge the task stopped on was accepted elsewhere; going on still takes a press.
    CostAccepted,
    NoBudget,
    UnconfirmedPayment,
    StopNotSaved,
    CostIncreased {
        call_id: String,
        cost: i64,
        estimate: i64,
        is_sum: bool,
    },
    OverLimit {
        scope: Scope,
        offer: Box<AllowanceOffer>,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
        cheaper_micro_dollars: Option<i64>,
    },
    Ask {
        task_id: String,
        estimate_micro_dollars: i64,
    },
}

/// One run of a reply. What a run started is dropped once it is over, also when the reply
/// goes on since: `message_id` alone does not tell the runs apart.
#[derive(Clone, Copy, PartialEq, Eq)]
struct TurnId {
    message_id: MessageId,
    run: u32,
}

pub struct Exchange {
    message_id: MessageId,
    /// One request of the person: a plan and its go-ahead, or a message sent again, share it.
    task_id: String,
    creations: Vec<Submission>,
    creation_quotes: Vec<((VideoId, Creation, CreateRequest), Quote)>,
    /// What an outside agent spent on the task, as the ledger has it.
    outside_cost: i64,
    pub video_id: VideoId,
    pub agent: AgentKind,
    /// The agent that last began to answer. A start that failed and a restored reply have none.
    pub answered_by: Option<AgentKind>,
    pub question: SharedString,
    /// What the agent got, when it names more than the person reads.
    unseen: Option<String>,
    /// What the agent was asked, in full: the steps of an agreed plan too.
    request: String,
    thoroughness: Option<Thoroughness>,
    started_at: Instant,
    pub worked_seconds: u64,
    pub pause: Option<Pause>,
    /// The person edited while a question about money was open.
    is_stale: bool,
    run: u32,
    pub reply: String,
    pub steps: Vec<Step>,
    /// Failures that a step shows already, so their `ToolFailed` adds none.
    shown_failures: u32,
    pub permissions: Vec<PermissionRequest>,
    /// Why the app said no to a request of the agent by itself.
    pub refused: Option<Refused>,
    /// The switch when the message was sent; turned on since, it asks again for good.
    skips_questions: Option<u64>,
    /// The first of the requests refused without a question, and how many there were.
    pub turned_down: Vec<PermissionRequest>,
    pub turned_down_count: u64,
    pub state: TurnState,
    pub problem: Option<Problem>,
    pub spent_micro_dollars: i64,
    spent_read: Option<Task<()>>,
    /// What an outside agent had spent before this turn.
    cost_before: i64,
    /// The videos this message changed; the agent can open another one in between.
    edited: Vec<VideoId>,
    /// An undo changes the video and leaves no step of this reply.
    has_undone: bool,
    pub is_writing: bool,
    /// Nothing has come from the agent for a while.
    pub is_slow: bool,
    pub watching: Option<Watching>,
    /// How long the reply was when the newest watch began.
    pub watch_reply_len: usize,
    pub plan: Option<Plan>,
    pub suggestions: Vec<Suggestion>,
    pub shots: Vec<ShotCard>,
    pub export_notices: Vec<String>,
    pub review: Option<(Arc<Project>, Vec<Finding>)>,
    changes: ChangesByVideo,
    /// Set as soon as the agent proposes a plan: from then nothing changes until the person says.
    plan_waits: bool,
    /// The person agreed to the plan this message carries out.
    is_agreed: bool,
    /// Read back from the project: there is nothing of it to send again.
    pub is_restored: bool,
    /// The person pressed the button of a plan or a suggestion: advice only lets it through.
    yes: Option<Yes>,
    /// The press may only answer a question of the agent: no yes to removals.
    is_answer: bool,
    /// The person took the cheaper model in the middle: a yes to its price, not to removals.
    is_on_cheaper_model: bool,
    screen: Screen,
}

impl Exchange {
    /// What the jobs this message asked for are counted under.
    pub fn message_id(&self) -> MessageId {
        self.message_id
    }

    pub fn task_id(&self) -> String {
        self.task_id.clone()
    }

    fn turn(&self) -> TurnId {
        TurnId {
            message_id: self.message_id,
            run: self.run,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.state, TurnState::Running | TurnState::Cancelling)
    }

    /// Also by a paid file that arrived while the reply runs.
    pub fn has_changed(&self, session: &Session) -> bool {
        self.has_undone || videos_changed(self, session).next().is_some()
    }

    /// A stopped turn ends as stopped, whatever the agent answers.
    fn end(&mut self, state: TurnState) {
        let is_stopped = self.state == TurnState::Cancelling || state == TurnState::Cancelled;
        self.state = if !is_stopped {
            state
        } else if matches!(self.problem, Some(Problem::StopNotSaved)) {
            TurnState::Failed
        } else {
            TurnState::Cancelled
        };
    }

    /// A question of the built-in agent that a press answers, and the turn goes on.
    pub fn has_question(&self) -> bool {
        matches!(
            self.problem,
            Some(
                Problem::OverLimit { .. }
                    | Problem::CostIncreased { .. }
                    | Problem::Ask { .. }
                    | Problem::TooManySteps
                    | Problem::CostAccepted
            )
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// Some of the edits are in the video, some were taken back; both can be true.
    pub is_applied: bool,
    pub is_undone: bool,
    /// Steps of others that go with the edits of the message, or went with them.
    pub by_person: usize,
    pub by_agent: usize,
}

impl Change {
    fn of(steps: Option<ReplySteps>) -> Self {
        // No step is kept: the history is full, or a new edit dropped the undone ones. Which of the
        // two is not known, so it is not called undone.
        let Some(steps) = steps else {
            return Self {
                is_applied: false,
                is_undone: false,
                by_person: 0,
                by_agent: 0,
            };
        };

        Self {
            is_applied: steps.applied > 0,
            is_undone: steps.undone > 0,
            by_person: steps.by_person,
            by_agent: steps.by_agent,
        }
    }

    /// Two videos as one: the button counts only what it would still take away.
    fn with(self, other: Self) -> Self {
        let (by_person, by_agent) = match (self.is_applied, other.is_applied) {
            (true, false) => (self.by_person, self.by_agent),
            (false, true) => (other.by_person, other.by_agent),
            _ => (
                self.by_person + other.by_person,
                self.by_agent + other.by_agent,
            ),
        };

        Self {
            is_applied: self.is_applied || other.is_applied,
            is_undone: self.is_undone || other.is_undone,
            by_person,
            by_agent,
        }
    }
}

/// What a running agent was started with; another choice starts another agent.
/// What the person pressed to send a message.
#[derive(Clone, Copy)]
enum Consent {
    Unasked,
    Suggestion,
    /// A suggestion under a reply that asked something: a press, but no yes to removals.
    Answer,
    Plan(Thoroughness),
    /// "Repeat with questions": no consent, and this message asks whatever the switch says.
    AsksQuestions,
}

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

#[derive(Default)]
struct StartedOutsideAgents(HashSet<AgentCommand>);

impl Global for StartedOutsideAgents {}

/// Whether the agent starts without a question: the editor limits its tools, or the person
/// allowed it already.
pub fn may_start(command: &AgentCommand, cx: &App) -> bool {
    !command.needs_start_warning()
        || cx
            .try_global::<StartedOutsideAgents>()
            .is_some_and(|started| started.0.contains(command))
}

pub fn allow_start(command: AgentCommand, cx: &mut App) {
    cx.default_global::<StartedOutsideAgents>()
        .0
        .insert(command);
}

/// The question before the first start of an agent whose tools the editor cannot limit.
pub fn warn_before_start(
    window: &mut Window,
    cx: &mut App,
    on_start: impl Fn(&mut Window, &mut App) + Clone + 'static,
    on_cancel: impl Fn(&mut App) + Clone + 'static,
) {
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (on_start, on_cancel) = (on_start.clone(), on_cancel.clone());
        dialog
            .confirm()
            .centered()
            .title(tr("Start this agent?", "Запустить агента?"))
            .description(tr(
                "This agent may read files, run commands, and use services from its own settings. The editor shows approval requests only when the agent sends them.",
                "Этот агент может читать файлы, запускать команды и пользоваться сервисами из своих настроек. Редактор показывает запросы на разрешение, только если агент их отправляет.",
            ))
            .ok_text(tr("Start", "Запустить"))
            .cancel_text(tr("Cancel", "Отмена"))
            .on_ok(move |_, window, cx| {
                on_start(window, cx);
                true
            })
            .on_cancel(move |_, _, cx| {
                on_cancel(cx);
                true
            })
    });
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
    /// When the person last answered a permission card.
    answered_at: Option<Instant>,
    session: Entity<Session>,
    pub exchanges: Vec<Exchange>,
    running: Option<Running>,
    /// The task limit of the built-in agent, for the line under the input.
    pub task_limit: Option<i64>,
    /// What the whole project spent and its limit, as the ledger last had them.
    pub project_spending: Option<(i64, Option<i64>)>,
    _project_spending: Task<()>,
    heard_at: Instant,
    preparing: Option<Task<()>>,
    polling: Option<Task<()>>,
    saving_stop: bool,
    stop_reported: bool,
    /// A message whose agent the person did not let start. The chat takes it back into the input.
    pub unsent: Option<String>,
    /// The turns as the project's chat file has them.
    saved_turns: Vec<(TurnState, Option<PlanState>)>,
    chat_revision: Arc<AtomicU64>,
    _exports: Subscription,
    _edits: Subscription,
    _switches: Subscription,
    _spending: Subscription,
    _accepted: Subscription,
    _turns: Subscription,
    _settings: Subscription,
}

impl Assistant {
    pub fn new(session: Entity<Session>, saved: Vec<ChatMessage>, cx: &mut Context<Self>) -> Self {
        let exports = cx.subscribe(
            &session,
            |assistant, _, notice: &crate::session::ExportNotice, cx| {
                if let Some(exchange) = assistant
                    .exchanges
                    .iter_mut()
                    .find(|exchange| exchange.message_id == notice.message_id)
                {
                    exchange.export_notices.push(notice.text.clone());
                    cx.notify();
                }
            },
        );
        let edits = cx.subscribe(&session, |assistant, _, edited: &PersonEdited, cx| {
            assistant.person_edited(edited.0, cx);
        });
        // A card of an export is for the video that was open when it was asked.
        let switches = cx.subscribe(&session, |assistant, _, _: &VideoSwitched, cx| {
            if let Some(exchange) = assistant.exchanges.last_mut() {
                exchange
                    .permissions
                    .retain(|request| request.kind != PermissionKind::Export);
                cx.notify();
            }
        });
        // The built-in agent hears of the switch at once, also in the middle of a reply.
        let settings = cx.observe_global::<Settings>(|assistant, _| assistant.tell_about_prices());
        // A job can be charged, and a limit can rise, after the turn is over.
        let spending = cx.subscribe(
            &creation::jobs(cx),
            |assistant, _, changed: &creation::SpendingChanged, cx| {
                let last = || assistant.exchanges.last().map(Exchange::task_id);
                if let Some(task_id) = changed.0.clone().or_else(last) {
                    assistant.read_task_spent(&task_id, cx);
                }
            },
        );
        let accepted = cx.subscribe(
            &creation::jobs(cx),
            |assistant, _, accepted: &creation::CostAccepted, cx| {
                assistant.stop_asking_about(&accepted.0, cx);
            },
        );
        let agent = cx.global::<Settings>().agent.kind();
        let exchanges = saved
            .into_iter()
            .map(|message| Exchange::restored(message, agent))
            .collect();
        // Every payment of the project moves its sum, also one the chat knows nothing of.
        let project_id = session.read(cx).project().project_id.to_string();
        let project_reads = cx.spawn(async move |assistant, cx| {
            let opened = cx.background_spawn(async { account::ledger() }).await;
            let Ok(ledger) = opened else {
                return;
            };
            loop {
                let changed = ledger.next_change();
                let (reader, project_id) = (ledger.clone(), project_id.clone());
                let read = cx
                    .background_spawn(async move { reader.project_spending(&project_id) })
                    .await;
                let shown = assistant.update(cx, |assistant, cx| {
                    assistant.project_spending = read.ok();
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
                changed.await;
            }
        });
        let mut assistant = Self {
            session,
            exchanges,
            running: None,
            task_limit: None,
            project_spending: None,
            _project_spending: project_reads,
            heard_at: Instant::now(),
            preparing: None,
            polling: None,
            answered_at: None,
            saving_stop: false,
            stop_reported: false,
            unsent: None,
            saved_turns: Vec::new(),
            chat_revision: Arc::default(),
            _exports: exports,
            _edits: edits,
            _switches: switches,
            _settings: settings,
            _spending: spending,
            _accepted: accepted,
            _turns: cx.observe_self(Self::save_chat),
        };
        assistant.saved_turns = assistant.turns();

        assistant
    }

    fn tell_about_prices(&self) {
        if let Some(Running {
            backend: Backend::BuiltIn { agent, .. },
            ..
        }) = &self.running
        {
            let exchange = self.exchanges.last();
            agent.set_questions_off(
                exchange.is_some_and(|exchange| settings::is_unasked(exchange.skips_questions)),
            );
        }
    }

    pub fn is_busy(&self) -> bool {
        self.exchanges.last().is_some_and(Exchange::is_busy)
            || self
                .exchanges
                .iter()
                .any(|exchange| matches!(exchange.watching, Some(Watching::Looking(_))))
    }

    pub fn is_on_subscription(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.is_on_subscription)
    }

    pub fn send(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if confirms_plan(&text)
            && let Some(index) = self.shown_plan(cx)
            && is_last_finished_exchange(index, self.exchanges.len(), self.exchanges[index].state)
        {
            self.agree_to_plan(index, text, window, cx);
            return;
        }
        self.send_message(text, window, cx);
    }

    pub fn send_message(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let question = text.clone();
        self.send_as(question, text, Consent::Unasked, None, window, cx);
    }

    /// Only the press on a suggestion or on "Fix" gets here.
    pub fn apply_suggestion(
        &mut self,
        question: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // shortcut: a question is known by its mark; the suggest tool would have to say it to be sure.
        let is_answer = self.exchanges.last().is_some_and(|asked| {
            asked.reply.contains(['?', '？', '؟'])
                && asked.suggestions.iter().any(|offered| offered.text == text)
        });
        let consent = if is_answer {
            Consent::Answer
        } else {
            Consent::Suggestion
        };
        self.send_as(question, text, consent, None, window, cx);
    }

    fn is_advice_only(&self) -> bool {
        let yes = self.exchanges.last().and_then(|exchange| exchange.yes);
        settings::advice().refuses(yes)
    }

    /// Why this message may no longer edit, buy or export. Asked at the call and again where the
    /// work is applied: the person, the plan or the open video can change in between.
    fn barred(
        &self,
        turn: TurnId,
        edited_video: Option<VideoId>,
        cx: &App,
    ) -> Option<&'static str> {
        let Some(exchange) = self.exchanges.last().filter(|_| self.is_running(turn)) else {
            return Some(STOPPED);
        };
        if self.is_advice_only() {
            return Some(ADVICE_ONLY);
        }
        if exchange.plan_waits {
            return Some(PLAN_WAITS);
        }
        let open = self.session.read(cx).video_id();

        edited_video
            .filter(|&video_id| exchange.video_id != video_id || open != video_id)
            .map(|_| OTHER_VIDEO)
    }

    /// Whether the cheaper model works on without a yes of the person to what it removes.
    fn keeps_material(&self) -> bool {
        self.exchanges.last().is_some_and(|exchange| {
            exchange.is_on_cheaper_model && (exchange.is_answer || exchange.yes.is_none())
        })
    }

    fn removes_unasked(&self, project: &Project, video_id: VideoId, operation: &Operation) -> bool {
        if !self.keeps_material() {
            return false;
        }
        let mut after = project.clone();

        operation.apply(&mut after).is_ok() && removes_material(project, &after, video_id)
    }

    /// The last reply, while its card asks whether to go on after a manual edit.
    pub fn paused(&self) -> Option<&Exchange> {
        self.exchanges.last().filter(|exchange| {
            exchange.pause == Some(Pause::Asked) && exchange.state == TurnState::Cancelled
        })
    }

    pub fn shown_plan(&self, cx: &App) -> Option<usize> {
        if self.is_busy() {
            return None;
        }
        let index = self
            .exchanges
            .iter()
            .rposition(|exchange| exchange.plan.is_some())?;
        let exchange = &self.exchanges[index];
        let is_open = plan_is_open_for_video(
            exchange.plan.as_ref()?.state,
            exchange.video_id,
            self.session.read(cx).video_id(),
        );

        (is_open && !exchange.is_restored).then_some(index)
    }

    pub fn send_again(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.send_once_more(index, Consent::Unasked, window, cx);
    }

    pub fn repeat_with_questions(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.send_once_more(index, Consent::AsksQuestions, window, cx);
    }

    /// The same request once more, on the budget it already has.
    fn send_once_more(
        &mut self,
        index: usize,
        consent: Consent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(exchange) = self.exchanges.get(index) else {
            return;
        };
        let question = exchange.question.to_string();
        let text = exchange.unseen.clone().unwrap_or_else(|| question.clone());
        if self
            .exchanges
            .iter()
            .any(|related| related.task_id == exchange.task_id && !related.creations.is_empty())
        {
            let assistant = cx.entity().downgrade();
            window.open_alert_dialog(cx, move |dialog, _, _| {
                let assistant = assistant.clone();
                let (question, text) = (question.clone(), text.clone());
                dialog
                    .confirm()
                    .centered()
                    .title(tr("Run this request again?", "Повторить запрос?"))
                    .description(tr(
                        "This request prepared a paid creation. Sending it again can buy another.",
                        "Этот запрос подготовил платное задание. Повтор может купить ещё одно.",
                    ))
                    .ok_text(tr("Send again", "Отправить ещё раз"))
                    .cancel_text(tr("Cancel", "Отмена"))
                    .on_ok(move |_, window, cx| {
                        let _ = assistant.update(cx, |assistant, cx| {
                            assistant.send_as(
                                question.clone(),
                                text.clone(),
                                consent,
                                Some(index),
                                window,
                                cx,
                            );
                        });
                        true
                    })
            });
            return;
        }
        self.send_as(question, text, consent, Some(index), window, cx);
    }

    /// `true`: the person has to allow the chosen agent first, and `then` runs when they do.
    /// `words` go back to the input when they do not.
    fn asks_to_start(
        &self,
        words: Option<String>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(warning_command) = cx
            .global::<Settings>()
            .agent
            .command()
            .filter(|command| !may_start(command, cx))
        else {
            return false;
        };
        let video_id = self.session.read(cx).video_id();
        let assistant = cx.entity().downgrade();
        let (cancelled, declined) = (assistant.clone(), words.clone());
        let on_start = move |window: &mut Window, cx: &mut App| {
            let _ = assistant.update(cx, |assistant, cx| {
                if cx.global::<Settings>().agent.command().as_ref() == Some(&warning_command)
                    && assistant.session.read(cx).video_id() == video_id
                {
                    allow_start(warning_command.clone(), cx);
                    then(assistant, window, cx);
                } else if words.is_some() {
                    assistant.unsent = words.clone();
                    cx.notify();
                }
            });
        };
        warn_before_start(window, cx, on_start, move |cx| {
            if declined.is_some() {
                let _ = cancelled.update(cx, |assistant, cx| {
                    assistant.unsent = declined.clone();
                    cx.notify();
                });
            }
        });

        true
    }

    /// `consent` is what the person pressed, and `same_request` the exchange this one goes on with.
    fn send_as(
        &mut self,
        question: String,
        text: String,
        consent: Consent,
        same_request: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy() {
            return;
        }
        self.handle_events(window, cx);
        let agreed = match consent {
            Consent::Plan(thoroughness) => Some(thoroughness),
            Consent::Unasked | Consent::Suggestion | Consent::Answer | Consent::AsksQuestions => {
                None
            }
        };

        // Only words of the person go back: not a suggestion, a plan or a repeat.
        let is_typed = matches!(consent, Consent::Unasked) && same_request.is_none();
        let again = (question.clone(), text.clone());
        let asks = self.asks_to_start(
            is_typed.then(|| question.clone()),
            move |assistant, window, cx| {
                let (question, text) = again.clone();
                assistant.send_as(question, text, consent, same_request, window, cx);
            },
            window,
            cx,
        );
        if asks {
            return;
        }
        let kind = cx.global::<Settings>().agent.kind();
        let session = self.session.read(cx);
        let video_id = session.video_id();
        // "Send again" means what the person meant the first time, while it is still there.
        let screen = same_request
            .filter(|_| agreed.is_none())
            .and_then(|index| self.exchanges.get(index))
            .filter(|first| {
                first.video_id == video_id && first.screen.is_selection_in(session.video())
            })
            .map_or_else(|| screen_of(session, cx), |first| first.screen.clone());

        // A new offer covers what an older one did; clicking both would pay twice.
        for exchange in &mut self.exchanges {
            exchange.review = None;
            if matches!(
                exchange.watching,
                Some(Watching::Preparing | Watching::Offered(_) | Watching::Short { .. })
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
        self.exchanges.push(Exchange {
            message_id,
            task_id: task_id.clone(),
            creations: Vec::new(),
            creation_quotes: Vec::new(),
            outside_cost,
            video_id,
            agent: kind,
            answered_by: None,
            unseen: (agreed.is_none() && text != question).then(|| text.clone()),
            request: text.clone(),
            thoroughness: agreed,
            started_at: Instant::now(),
            worked_seconds: 0,
            pause: None,
            is_stale: false,
            run: 0,
            question: question.into(),
            reply: String::new(),
            steps: Vec::new(),
            shown_failures: 0,
            permissions: Vec::new(),
            refused: None,
            skips_questions: settings::questions_off_now()
                .filter(|_| !matches!(consent, Consent::AsksQuestions)),
            turned_down: Vec::new(),
            turned_down_count: 0,
            state: TurnState::Running,
            problem: None,
            spent_micro_dollars: 0,
            spent_read: None,
            cost_before: 0,
            edited: Vec::new(),
            has_undone: false,
            is_writing: false,
            is_slow: false,
            watching: None,
            watch_reply_len: 0,
            plan: None,
            suggestions: Vec::new(),
            shots: Vec::new(),
            export_notices: Vec::new(),
            review: None,
            changes: ChangesByVideo::default(),
            plan_waits: false,
            is_agreed: agreed.is_some(),
            is_restored: false,
            yes: matches!(
                consent,
                Consent::Suggestion | Consent::Answer | Consent::Plan(_)
            )
            .then(|| settings::advice().yes()),
            is_answer: matches!(consent, Consent::Answer),
            is_on_cheaper_model: false,
            screen,
        });
        self.deliver(text, agreed, window, cx);
    }

    /// Runs the last reply again after a stop or a pause, with the same budget and consents.
    pub fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        self.handle_events(window, cx);
        let Some(exchange) = self.exchanges.last() else {
            return;
        };
        let (turn, video_id) = (exchange.turn(), exchange.video_id);
        if exchange.state != TurnState::Cancelled
            || exchange.is_restored
            || self.session.read(cx).project().video(video_id).is_none()
        {
            return;
        }
        if self.session.read(cx).video_id() != video_id {
            self.session
                .update(cx, |session, cx| session.open_video(video_id, window, cx));
        }
        let asks = self.asks_to_start(
            None,
            move |assistant, window, cx| {
                // The reply the press was for may be an older one by now.
                if assistant
                    .exchanges
                    .last()
                    .is_some_and(|last| last.turn() == turn)
                {
                    assistant.go_on(window, cx);
                }
            },
            window,
            cx,
        );
        if asks {
            return;
        }
        let screen = screen_of(self.session.read(cx), cx);
        let kind = cx.global::<Settings>().agent.kind();
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        exchange.agent = kind;
        exchange.state = TurnState::Running;
        exchange.pause = None;
        exchange.problem = None;
        exchange.refused = None;
        exchange.is_stale = false;
        // A proposal that the stop gave up has no card to wait for.
        exchange.plan_waits = exchange
            .plan
            .as_ref()
            .is_some_and(|plan| plan.state == PlanState::Shown);
        exchange.run += 1;
        exchange.shown_failures = 0;
        exchange.is_writing = false;
        exchange.is_slow = false;
        exchange.is_on_cheaper_model = false;
        exchange.screen = screen;
        exchange.started_at = started_before(exchange.worked_seconds);
        let text = format!("{GO_ON}{}", exchange.request);
        let thoroughness = exchange.thoroughness;
        self.deliver(text, thoroughness, window, cx);
    }

    /// "I'll go on myself": the reply stays stopped.
    pub fn leave_paused(&mut self, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.last_mut() {
            exchange.pause = exchange.pause.map(|_| Pause::Left);
            cx.notify();
        }
    }

    fn person_edited(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        // Then the agent cannot edit anyway.
        if self.is_advice_only() {
            return;
        }
        let Some(exchange) = self
            .exchanges
            .last_mut()
            .filter(|exchange| exchange.video_id == video_id && !exchange.plan_waits)
        else {
            return;
        };
        if exchange.state == TurnState::Running {
            exchange.pause = Some(Pause::Asked);
            self.cancel(cx);
        } else if exchange.state == TurnState::Failed && exchange.has_question() {
            exchange.is_stale = true;
        }
    }

    /// The part of sending that prepares the view and sends, for a new and for a resumed reply.
    fn deliver(
        &mut self,
        text: String,
        thoroughness: Option<Thoroughness>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = cx.global::<Settings>();
        let (kind, command) = (settings.agent.kind(), settings.agent.command());
        let config = match kind {
            AgentKind::BuiltIn => Config::BuiltIn {
                project_id: self.session.read(cx).project().project_id.to_string(),
                key_changes: account::KEY_CHANGES.load(Ordering::Relaxed),
                // A change of another model must not restart the chat agent.
                models: settings
                    .models
                    .iter()
                    .filter(|(work, _)| *work == Work::Chat.name())
                    .map(|(work, model_id)| (work.clone(), model_id.clone()))
                    .collect(),
                thoroughness: thoroughness.unwrap_or(Thoroughness::Normal),
            },
            AgentKind::ClaudeCode
            | AgentKind::Codex
            | AgentKind::Gemini
            | AgentKind::OpenCode
            | AgentKind::Goose
            | AgentKind::Cursor
            | AgentKind::Antigravity
            | AgentKind::Grok
            | AgentKind::Muse
            | AgentKind::Other => Config::Program(command),
        };
        if self
            .running
            .as_ref()
            .is_some_and(|running| {
                running.config != config
                    || matches!(&running.backend, Backend::BuiltIn { agent, .. } if !agent.prices_are_fresh())
            })
        {
            // Dropping an outside agent waits for its thread.
            let old = self.running.take();
            cx.background_spawn(async move { drop(old) }).detach();
        }
        let cost_now = self
            .running
            .as_ref()
            .map_or(0, |running| running.cost_micro_dollars);
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        // The row of the task holds its whole cost, so what it had counts on.
        exchange.cost_before = cost_now - exchange.outside_cost;
        let (task_id, screen) = (exchange.task_id(), exchange.screen.clone());

        let session = self.session.read(cx);
        let (folder, project) = (session.folder().to_owned(), session.project().clone());
        let video_id = session.video_id();
        let history = recent_edits(session, video_id);
        let shown_frame = screen.shown_frame(session.video());
        let shown_at = if shown_frame == screen.playhead {
            "at the playhead"
        } else {
            "in the middle of what is selected"
        };
        self.heard_at = Instant::now();
        cx.notify();

        let needs_start = self.running.is_none();
        let earlier_chat = if needs_start {
            self.earlier_chat()
        } else {
            Vec::new()
        };
        let advises_only = self.is_advice_only();
        // Only the app knows that nobody was asked yet: the agent has not said or done a thing.
        let is_first_request = project.brief.is_none()
            && self
                .exchanges
                .iter()
                .all(|exchange| exchange.reply.is_empty() && exchange.edited.is_empty());
        let needs_approval = cx.global::<Settings>().plans_first
            && !self
                .exchanges
                .last()
                .is_some_and(|exchange| exchange.is_agreed);
        let spends_unasked = self
            .exchanges
            .last()
            .is_some_and(|exchange| settings::is_unasked(exchange.skips_questions));
        let platforms = cx.global::<Settings>().platforms.clone();
        self.preparing = Some(cx.spawn_in(window, async move |assistant, cx| {
            let prepared = cx.background_spawn(async move {
                let creation_task =
                    (!matches!(config, Config::BuiltIn { .. })).then_some(task_id.as_str());
                let mut view = view_with_budget(
                    &project,
                    video_id,
                    &screen,
                    creation_task,
                    &history,
                    &platforms,
                );
                let frame = frames_png(
                    folder,
                    project,
                    video_id,
                    &[shown_frame],
                    FRAME_EDGE,
                    video_pictures,
                )
                .ok()
                .and_then(|mut frames| frames.pop())
                .map(|png| AttachedFrame {
                    png,
                    line: format!(
                        "The attached picture is the app's frame {shown_at}. The person sent no \
                         picture."
                    ),
                });
                if advises_only {
                    view.push_str(ADVICE_NOTE);
                } else if !needs_approval {
                    view.push_str(ACTS_AT_ONCE_NOTE);
                }
                if spends_unasked {
                    view.push_str(SPENDS_UNASKED_NOTE);
                }
                // Its buttons are no question under advice only, and nothing is edited there.
                if is_first_request && !advises_only {
                    view.push_str(FIRST_REQUEST_NOTE);
                }
                let task_limit = matches!(config, Config::BuiltIn { .. })
                    .then(|| account::ledger().ok()?.task_limit(&task_id).ok()?)
                    .flatten();
                let started = needs_start.then(|| start_agent(config, earlier_chat));
                let message = Message {
                    task_id,
                    text,
                    view,
                    frame,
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
                    if let Backend::Program(agent) = &running.backend {
                        let models = cx.global::<Settings>().agent.models.get(&kind);
                        agent.choose_model(models.and_then(|models| models.chosen.clone()));
                        agent.work_on(assistant.session.read(cx).folder().to_owned());
                    }
                    assistant.tell_about_prices();
                    running.backend.send(message);
                }
            });
        }));
        // From here, so a slow start shows too.
        self.poll(window, cx);
    }

    /// A second call ends a process that does not answer the first one.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.saving_stop {
            return;
        }
        for exchange in &mut self.exchanges {
            if let Some(Watching::Looking(submission)) = &exchange.watching {
                submission.stop();
            }
            // Also a card at a limit: its button may still be on the way to the budget.
            if matches!(
                exchange.watching,
                Some(
                    Watching::Preparing
                        | Watching::Offered(_)
                        | Watching::Looking(_)
                        | Watching::Short { .. }
                )
            ) {
                // Not "declined": the agent may ask again when the reply goes on.
                exchange.watching = None;
            }
        }
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        for request in exchange.permissions.drain(..) {
            let _ = request.reply.send(false);
        }
        // A halt just before the stop: its buttons would have nothing to answer to.
        if exchange.is_busy() && exchange.has_question() {
            exchange.problem = None;
        }
        for step in &mut exchange.steps {
            step.is_cut |= step.running > 0;
        }
        let (task_id, turn) = (exchange.task_id(), exchange.turn());
        // A shot that is still being prepared has no job yet for the line below to stop.
        for ordering in self
            .exchanges
            .iter()
            .filter(|exchange| exchange.task_id == task_id)
            .flat_map(|exchange| &exchange.shots)
            .filter_map(|card| card.ordering.as_ref())
        {
            ordering.stop();
        }
        if let Some(saved) =
            creation::jobs(cx).update(cx, |jobs, cx| jobs.stop_request(&task_id, cx))
        {
            self.saving_stop = true;
            self.stop_reported = false;
            cx.spawn(async move |assistant, cx| {
                let saved = saved.await;
                let _ = assistant.update(cx, |assistant, cx| {
                    assistant.saving_stop = false;
                    let stopped = assistant.exchanges.last_mut();
                    if let Some(exchange) = stopped.filter(|exchange| exchange.turn() == turn) {
                        if saved.is_err() {
                            exchange.problem = Some(Problem::StopNotSaved);
                        }
                        if assistant.stop_reported {
                            exchange.end(TurnState::Cancelled);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        let has_sent = self.preparing.as_ref().is_none_or(Task::is_ready);
        match exchange.state {
            // Nothing went to the agent yet, so it stays.
            TurnState::Running if !has_sent => {
                if self.saving_stop {
                    exchange.state = TurnState::Cancelling;
                } else {
                    exchange.end(TurnState::Cancelled);
                }
                self.stop_reported = self.saving_stop;
                self.preparing = None;
                self.drop_stopped_task();
            }
            TurnState::Running if let Some(running) = &self.running => {
                running.backend.cancel();
                exchange.state = TurnState::Cancelling;
            }
            TurnState::Running | TurnState::Cancelling => {
                if self.saving_stop {
                    exchange.state = TurnState::Cancelling;
                } else {
                    exchange.end(TurnState::Cancelled);
                }
                self.stop_reported = self.saving_stop;
                self.running.take();
            }
            _ => {}
        }
        cx.notify();
    }

    fn fail(&mut self, problem: Problem, cx: &mut Context<Self>) {
        if let Some(exchange) = self.exchanges.last_mut()
            && exchange.is_busy()
        {
            // The warning that the stop was not saved outlives a later failure.
            if !matches!(exchange.problem, Some(Problem::StopNotSaved)) {
                exchange.problem = Some(problem);
            }
            // The save of the stop ends the turn, else a new run would start under it.
            if self.saving_stop && exchange.state == TurnState::Cancelling {
                self.stop_reported = true;
            } else {
                exchange.end(TurnState::Failed);
            }
        }
        cx.notify();
    }

    /// Takes the question the built-in agent stopped on. Only a click of the person gets here.
    fn take_question(&mut self) -> Option<Problem> {
        let exchange = self.exchanges.last_mut()?;
        let problem = exchange.problem.take_if(|problem| {
            matches!(
                problem,
                Problem::OverLimit { .. }
                    | Problem::CostIncreased { .. }
                    | Problem::Ask { .. }
                    | Problem::TooManySteps
                    | Problem::CostAccepted
            )
        })?;
        exchange.state = TurnState::Running;
        exchange.is_writing = false;

        Some(problem)
    }

    fn stop_asking_about(&mut self, accepted: &str, cx: &mut Context<Self>) {
        let is_accepted = |problem: &Problem| matches!(problem, Problem::CostIncreased { call_id, .. } if call_id == accepted);
        // Only the last exchange can go on; the cards of older ones have no buttons.
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        if exchange.problem.as_ref().is_some_and(is_accepted) {
            exchange.problem = Some(Problem::CostAccepted);
            cx.notify();
        }
        if let Some(Watching::Short { offer, problem }) = &exchange.watching
            && is_accepted(problem)
        {
            exchange.watching = Some(Watching::Offered(offer.clone()));
            cx.notify();
        }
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
        let accept = match self.take_question() {
            Some(Problem::OverLimit { offer, .. }) => Ok(offer),
            Some(Problem::CostIncreased { call_id, cost, .. }) => Err((call_id, cost)),
            _ => return,
        };
        let accepted_call = accept.as_ref().err().map(|(call_id, _)| call_id.clone());
        let task_id = self
            .exchanges
            .last()
            .map(Exchange::task_id)
            .unwrap_or_default();
        cx.notify();

        self.preparing = Some(cx.spawn_in(window, async move |assistant, cx| {
            let raised = cx
                .background_spawn(async move {
                    match accept {
                        Ok(offer) => raise(&ledger, &offer),
                        Err((call_id, cost)) => {
                            ledger.accept_cost_chosen_by_the_person(&call_id, cost)?;
                            ledger.task_limit(&task_id)
                        }
                    }
                })
                .await;
            let _ = assistant.update_in(cx, |assistant, window, cx| match raised {
                Ok(task_limit) => {
                    assistant.task_limit = task_limit;
                    if let Some(call_id) = accepted_call {
                        creation::jobs(cx).update(cx, |jobs, cx| jobs.cost_accepted(&call_id, cx));
                    }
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
        let Some(Problem::OverLimit {
            cheaper_micro_dollars: Some(price),
            ..
        }) = self.take_question()
        else {
            return;
        };
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        // A press on a price: the switch says nothing more about this request.
        exchange.skips_questions = None;
        exchange.is_on_cheaper_model = true;
        let yes = Confirmation::given_by_the_person(&exchange.task_id, price);
        self.resume(window, cx, |agent| agent.resume_cheaper(Some(yes)));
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
        self.tell_about_prices();
        if let Some(exchange) = self.exchanges.last_mut() {
            exchange.started_at = started_before(exchange.worked_seconds);
        }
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

    pub fn answer_permission(&mut self, request_id: u64, is_allowed: bool, cx: &mut Context<Self>) {
        // The next card moves to the place of the answered one: a double click is not for it.
        if self
            .answered_at
            .is_some_and(|answered| answered.elapsed() < ANSWER_PAUSE)
        {
            return;
        }
        if let Some(exchange) = self.exchanges.last_mut()
            && let Some(index) = exchange
                .permissions
                .iter()
                .position(|request| request.request_id == request_id)
        {
            let request = exchange.permissions.remove(index);
            let _ = request.reply.send(is_allowed);
            self.answered_at = Some(Instant::now());
            cx.notify();
        }
    }

    /// "Do not ask again" on a card: for the next messages. No waiting card is answered by it.
    pub fn stop_asking(&mut self, cx: &mut Context<Self>) {
        // A second click of a pair can land here when the card above goes away.
        if self
            .answered_at
            .is_some_and(|answered| answered.elapsed() < ANSWER_PAUSE)
        {
            return;
        }
        Settings::change(|settings| settings.skips_questions = true, cx);
        cx.notify();
    }

    /// What became of the edits of a message, in all the videos it changed.
    pub fn change(&self, exchange: &Exchange, session: &Session) -> Option<Change> {
        videos_changed(exchange, session)
            .map(|video_id| Change::of(session.editor().reply_steps(video_id, exchange.message_id)))
            .reduce(Change::with)
    }

    /// Takes back all edits of a message and what came after them. `shown` is what the button
    /// said: when the history has moved since, nothing is undone.
    pub fn undo(
        &mut self,
        index: usize,
        shown: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(exchange) = self.exchanges.get(index) else {
            return;
        };
        let session = self.session.read(cx);
        if self.change(exchange, session) != Some(shown) {
            cx.notify();
            return;
        }
        let returns: Vec<(VideoId, u64)> = videos_changed(exchange, session)
            .filter_map(|video_id| {
                let steps = session
                    .editor()
                    .reply_steps(video_id, exchange.message_id)?;
                (steps.applied > 0).then_some((video_id, steps.before))
            })
            .collect();
        for (video_id, before) in returns {
            self.session.update(cx, |session, cx| {
                let _ = session.return_to(Author::Person, video_id, before, window, cx);
            });
        }
        cx.notify();
    }

    fn stop(&mut self, failure: AgentFailure, cx: &mut Context<Self>) {
        tracing::warn!(?failure, "the agent stopped");
        match failure {
            AgentFailure::SignInNeeded => self.remember_start(LastStart::SignInNeeded, cx),
            AgentFailure::ProgramNotFound => self.remember_start(LastStart::NotFound, cx),
            AgentFailure::UnsafeConfiguration
            | AgentFailure::SlowConfiguration
            | AgentFailure::NotAsking
            | AgentFailure::SlowStart
            | AgentFailure::Quiet
            | AgentFailure::Crashed => {}
        }
        self.running.take();
        if let Some(exchange) = self.exchanges.last_mut()
            && exchange.is_busy()
        {
            exchange.permissions.clear();
            // The save of the stop ends the turn.
            if self.saving_stop && exchange.state == TurnState::Cancelling {
                self.stop_reported = true;
            } else {
                exchange.end(TurnState::Stopped(failure));
            }
        }
        cx.notify();
    }

    /// Kept for the settings, which say whether each agent is ready.
    fn remember_start(&self, start: LastStart, cx: &mut Context<Self>) {
        let command = match &self.running {
            Some(Running {
                config: Config::Program(command),
                ..
            }) => command.clone(),
            // The agent did not start at all, so it is the one that is chosen.
            _ => cx.global::<Settings>().agent.command(),
        };
        if let Some(command) = command {
            if matches!(start, LastStart::Worked { .. }) {
                sign_in::forget_ended(&command, cx);
            }
            settings::record_start(&command, Some(start), cx);
        }
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.heard_at = Instant::now();
        self.polling = Some(cx.spawn_in(window, async move |assistant, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MILLIS))
                    .await;
                let goes_on = assistant.update_in(cx, |assistant, window, cx| {
                    // Read before the events: a call that ends in between is heard next time.
                    let is_paying = assistant.is_paying();
                    assistant.handle_events(window, cx);
                    assistant.watch_silence(cx);
                    is_paying || assistant.is_busy()
                });
                if !matches!(goes_on, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn is_paying(&self) -> bool {
        matches!(
            &self.running,
            Some(Running {
                backend: Backend::BuiltIn { agent, .. },
                ..
            }) if agent.is_paying()
        )
    }

    fn watch_silence(&mut self, cx: &mut Context<Self>) {
        let is_slow = self.heard_at.elapsed() >= SLOW_AFTER;
        if let Some(exchange) = self.exchanges.last_mut() {
            let seconds = if exchange.is_busy() {
                exchange.started_at.elapsed().as_secs()
            } else {
                exchange.worked_seconds
            };
            if exchange.is_slow != is_slow || exchange.worked_seconds != seconds {
                exchange.is_slow = is_slow;
                exchange.worked_seconds = seconds;
                cx.notify();
            }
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
                self.running.take();
            }
            AgentEvent::Stopped(failure) => self.stop(failure, cx),
            AgentEvent::TaskSpent { task_id } => {
                creation::jobs(cx).update(cx, Jobs::refresh_payment);
                self.read_task_spent(&task_id, cx);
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
                    exchange.answered_by = Some(exchange.agent);
                    cx.notify();
                }
            }
            // Text on the two sides of a call of the agent's own tools is not one sentence.
            AgentEvent::ToolStarted => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.is_writing = false;
                    exchange.answered_by = Some(exchange.agent);
                    cx.notify();
                }
            }
            AgentEvent::Tool(call) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.answered_by = Some(exchange.agent);
                }
                self.run_tool(*call, window, cx);
            }
            AgentEvent::ToolFailed => self.tool_failed(cx),
            // Starting an agent changes nothing, so advice may still be asked of it.
            AgentEvent::Permission(request)
                if self.is_advice_only() && request.kind != PermissionKind::StartWithoutAsking =>
            {
                let _ = request.reply.send(false);
            }
            AgentEvent::Permission(request) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    // The question whether to use an agent that never asks is always the person's.
                    if settings::is_unasked(exchange.skips_questions)
                        && request.kind != PermissionKind::StartWithoutAsking
                    {
                        if let Some(refused) = request.answer_unasked() {
                            exchange.turned_down_count += 1;
                            if exchange.turned_down.len() < MAX_SHOWN_REFUSALS {
                                exchange.turned_down.push(refused);
                            }
                        }
                    } else {
                        exchange.permissions.push(request);
                    }
                    cx.notify();
                }
            }
            AgentEvent::Refused(refused) => {
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.refused = Some(refused);
                    cx.notify();
                }
            }
            AgentEvent::Halted(halt) => {
                creation::jobs(cx).update(cx, Jobs::refresh_payment);
                if let Some(exchange) = self.exchange_in(TurnState::Running) {
                    exchange.problem = Some(problem(halt));
                    cx.notify();
                }
            }
            AgentEvent::Models(offered) => {
                if let Some(exchange) = self.exchanges.last() {
                    let kind = exchange.agent;
                    Settings::change(
                        |settings| settings.agent.models.entry(kind).or_default().offered = offered,
                        cx,
                    );
                }
            }
            AgentEvent::TurnEnded(mut end) => {
                if self.saving_stop {
                    self.stop_reported = true;
                    return;
                }
                // A reply without words still answers when the chat shows what it did.
                if let Some(index) = self.exchanges.len().checked_sub(1)
                    && let Some(Problem::Unfinished(Shortfall::Silent)) =
                        self.exchanges[index].problem
                    && self.shows_result(&self.exchanges[index], cx)
                {
                    self.exchanges[index].problem = None;
                    end = TurnEnd::Done;
                }
                if let (TurnEnd::Done, Some(running)) = (end, &self.running) {
                    let is_on_subscription = running.is_on_subscription;
                    if matches!(running.config, Config::Program(_)) {
                        self.remember_start(LastStart::Worked { is_on_subscription }, cx);
                    }
                }
                if let Some(exchange) = self.exchanges.last_mut()
                    && exchange.is_busy()
                {
                    exchange.permissions.clear();
                    exchange.end(match end {
                        TurnEnd::Done => TurnState::Done,
                        TurnEnd::Cancelled => TurnState::Cancelled,
                        TurnEnd::Failed => TurnState::Failed,
                    });
                    cx.notify();
                }
                self.refresh_review(cx);
            }
        }
    }

    /// Whether the chat shows something of a reply besides words and steps.
    fn shows_result(&self, exchange: &Exchange, cx: &App) -> bool {
        let session = self.session.read(cx);
        let has_findings = exchange
            .review
            .as_ref()
            .is_some_and(|(_, findings)| !findings.is_empty());

        exchange.plan.is_some()
            || !exchange.shots.is_empty()
            || has_findings
            || self.change(exchange, session).is_some()
            || !exchange.creations.is_empty()
            || !exchange.export_notices.is_empty()
            || session.is_exporting_for(exchange.message_id)
    }

    /// The sum and the limit of a task as the ledger has them now. A newer read replaces one
    /// that still runs, so an older sum never lands last.
    fn read_task_spent(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let Some(index) = self.exchanges.iter().rposition(|it| it.task_id == task_id) else {
            return;
        };
        let task_id = task_id.to_owned();
        self.exchanges[index].spent_read = Some(cx.spawn(async move |assistant, cx| {
            let sums = cx
                .background_spawn(async move {
                    let ledger = account::ledger().ok()?;
                    let spent = ledger.spent_on_task(&task_id).ok()?;
                    Some((spent, ledger.task_limit(&task_id).ok()?))
                })
                .await;
            let Some((spent, limit)) = sums else {
                return;
            };
            let _ = assistant.update(cx, |assistant, cx| {
                if index + 1 == assistant.exchanges.len() {
                    assistant.task_limit = limit;
                }
                if let Some(exchange) = assistant.exchanges.get_mut(index) {
                    exchange.spent_micro_dollars = spent;
                    cx.notify();
                }
            });
        }));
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
            AgentKind::BuiltIn
            | AgentKind::Codex
            | AgentKind::Gemini
            | AgentKind::OpenCode
            | AgentKind::Goose
            | AgentKind::Cursor
            | AgentKind::Antigravity
            | AgentKind::Grok
            | AgentKind::Muse
            | AgentKind::Other => "other-agent",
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

    fn is_running(&self, turn: TurnId) -> bool {
        self.exchanges
            .last()
            .is_some_and(|exchange| exchange.turn() == turn && exchange.state == TurnState::Running)
    }

    /// The message goes on in another video, with no consent carried over.
    fn follow_video(&mut self, video_id: VideoId, cx: &mut Context<Self>) {
        let screen = screen_of(self.session.read(cx), cx);
        if let Some(exchange) = self.exchanges.last_mut() {
            exchange.video_id = video_id;
            exchange.is_agreed = false;
            exchange.yes = None;
            exchange.screen = screen;
        }
    }

    fn run_tool(&mut self, call: ToolCall, window: &mut Window, cx: &mut Context<Self>) {
        let ToolCall { action, reply } = call;
        let Some(exchange) = self.exchange_in(TurnState::Running) else {
            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
            return;
        };
        let (turn, video_id) = (exchange.turn(), exchange.video_id);
        let message_id = turn.message_id;
        let task_id = exchange.task_id();
        let is_outside = exchange.agent != AgentKind::BuiltIn;
        let (is_agreed, changes) = (exchange.is_agreed, exchange.changes.of(video_id));
        exchange.is_writing = false;
        if action.changes_something() {
            if let Some(refusal) = self.barred(turn, Some(video_id), cx) {
                let _ = reply.send(ToolReply::Refused(refusal.into()));
                return;
            }
            // Only an edit that would go through takes the mark.
            if self
                .exchanges
                .last_mut()
                .is_some_and(|exchange| std::mem::take(&mut exchange.is_stale))
            {
                let _ = reply.send(ToolReply::Refused(EDITED_MEANWHILE.into()));
                return;
            }
        }
        let session = self.session.clone();
        let project = session.read(cx).project().clone();

        match action {
            ToolAction::ListVideos => {
                let current = session.read(cx).video_id();
                let text = project
                    .videos
                    .iter()
                    .take(MAX_LISTED_VIDEOS)
                    .map(|video| {
                        let name: String = video.name.chars().take(MAX_VIDEO_NAME_CHARS).collect();
                        let open = if video.video_id == current {
                            " (open)"
                        } else {
                            ""
                        };
                        format!("{}: {name:?}{open}", video.video_id)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                self.answer(StepKind::Project, text, Vec::new(), reply, cx);
            }
            ToolAction::SelectVideo { video_id: chosen } => {
                if project.video(chosen).is_none() {
                    let _ = reply.send(ToolReply::Refused(
                        "The video is not in this project: list_videos lists the videos".into(),
                    ));
                    return;
                }
                if session.read(cx).video_id() != video_id {
                    let _ = reply.send(ToolReply::Refused(OTHER_VIDEO.into()));
                    return;
                }
                // The card of a plan is for the open video: it must not move to another one.
                if chosen != video_id
                    && self
                        .exchanges
                        .last()
                        .is_some_and(|exchange| exchange.plan_waits)
                {
                    let _ = reply.send(ToolReply::Refused(PLAN_WAITS.into()));
                    return;
                }
                if chosen != video_id {
                    session.update(cx, |session, cx| session.open_video(chosen, window, cx));
                    self.follow_video(chosen, cx);
                }
                self.answer(
                    StepKind::Project,
                    format!("Open video: {chosen}"),
                    Vec::new(),
                    reply,
                    cx,
                );
            }
            ToolAction::AddVideo { name } => {
                let added =
                    session.update(cx, |session, cx| session.add_named_video(name, window, cx));
                self.follow_video(added, cx);
                let text = format!("Added and opened video {added}");
                self.step(StepKind::AddVideo, cx);
                let _ = reply.send(ToolReply::Changed {
                    text,
                    video_id: added,
                });
            }
            ToolAction::Show(show) => {
                let open = session.read(cx);
                if open.video_id() != video_id {
                    let _ = reply.send(ToolReply::Refused(OTHER_VIDEO.into()));
                    return;
                }
                let playhead = open.playback.read(cx).frame();
                let placed = project
                    .video(video_id)
                    .context("video is not in the project")
                    .and_then(|video| show.place(video, playhead));
                let (items, frame) = match placed {
                    Ok(placed) => placed,
                    Err(error) => {
                        let _ = reply.send(ToolReply::Refused(format!("{error:#}")));
                        return;
                    }
                };
                session.update(cx, |session, cx| {
                    session.show(items, frame, show.is_playing, window, cx);
                });
                self.answer(StepKind::Show, "Shown".into(), Vec::new(), reply, cx);
            }
            ToolAction::GetExportStatus => {
                let session = session.read(cx);
                let text = session
                    .exports
                    .iter()
                    .rev()
                    .filter(|export| export.video_id == session.video_id())
                    .take(MAX_REPORTED_EXPORTS)
                    .map(|export| match &export.state {
                        ExportState::WaitingForSound { .. } => {
                            "Waiting for the sound analysis".into()
                        }
                        ExportState::Queued | ExportState::Preparing(_) => "Queued".into(),
                        ExportState::Running(job) => match job.status() {
                            ExportStatus::Running { percent } => format!("Rendering: {percent}%"),
                            ExportStatus::Finished => "Rendered".into(),
                            ExportStatus::Cancelled => "Cancelled".into(),
                            ExportStatus::ReadFailed(_) | ExportStatus::Failed(_) => {
                                "Failed".into()
                            }
                        },
                        ExportState::Copying { .. } => "Copying".into(),
                        ExportState::CopyFailed { .. } => "Rendered, copy failed".into(),
                        ExportState::Done(_) => "Ready".into(),
                        ExportState::Failed { .. } => "Failed".into(),
                    })
                    .collect::<Vec<_>>();
                let text = if text.is_empty() {
                    "No exports for this video".into()
                } else {
                    text.join("\n")
                };
                self.answer(StepKind::Project, text, Vec::new(), reply, cx);
            }
            ToolAction::GetView => {
                let session = session.read(cx);
                let video_id = session.video_id();
                let screen = screen_of(session, cx);
                let history = recent_edits(session, video_id);
                let looked = project.clone();
                let platforms = cx.global::<Settings>().platforms.clone();
                self.look(StepKind::Project, project, reply, cx, move || {
                    let creation_task = is_outside.then_some(task_id.as_str());
                    let text = view_with_budget(
                        &looked,
                        video_id,
                        &screen,
                        creation_task,
                        &history,
                        &platforms,
                    );
                    Ok((text, Vec::new(), Vec::new()))
                });
            }
            ToolAction::GetProject => {
                let folder = session.read(cx).folder().to_owned();
                let jobs = creation::jobs(cx).read(cx).report(&folder);
                let looked = project.clone();
                self.look(StepKind::Project, project, reply, cx, move || {
                    let text = describe_project(&looked, video_id)
                        + &jobs
                        + &see::clip_notes(&folder, &looked, video_id);
                    Ok((text, Vec::new(), Vec::new()))
                });
            }
            ToolAction::GetHistory => {
                let editor = session.read(cx).editor().clone();
                self.look(StepKind::Project, project, reply, cx, move || {
                    let entries = editor.entries(video_id);
                    let applied = editor.applied(video_id);
                    let mut text = String::from(if entries.is_empty() {
                        "There are no history steps."
                    } else {
                        "History, newest first:"
                    });
                    for (index, entry) in entries.iter().enumerate().rev() {
                        let author = match entry.author {
                            Author::Person => "Person",
                            Author::Agent(_) => "Agent",
                        };
                        let status = if index + 1 == applied {
                            "current, in effect"
                        } else if editor.is_in_effect(video_id, index) {
                            "in effect"
                        } else {
                            "not in effect"
                        };
                        let what: String = edit_label(&entry.operation)
                            .chars()
                            .take(MAX_EDIT_LABEL_CHARS)
                            .collect();
                        let step_id = entry.step_id;
                        let age = age_text(entry.at);
                        text.push_str(&format!(
                            "\n{step_id} | {author}, {age}, {status}: {what:?}"
                        ));
                    }
                    let current = if applied == 0 { " (current)" } else { "" };
                    text.push_str(&format!("\nstart{current} | before any kept steps"));
                    Ok((text, Vec::new(), Vec::new()))
                });
            }
            ToolAction::ViewFrames { at_ms } => {
                let Some(video) = project.video(video_id).filter(|video| video.duration() > 0)
                else {
                    let why = "The video is empty: add_clip first";
                    let _ = reply.send(ToolReply::Refused(why.into()));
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
                let place = Place {
                    video_id,
                    frame: session.read(cx).playback.read(cx).frame(),
                };
                // One estimate counts for any number of variants: its total is what is compared.
                let quote_key = (
                    video_id,
                    what,
                    CreateRequest {
                        variant_count: None,
                        ..request.clone()
                    },
                );
                let variants = request.variant_count.unwrap_or(1);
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
                        _ if !assistant.is_running(turn) => {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        }
                        Ok((_, quote)) if is_estimate => {
                            let text = format!(
                                "About {} with {}. Nothing was started.",
                                editor_agent::dollars(total_price(quote.estimate, variants)),
                                quote.model_name,
                            );
                            if let Some(exchange) = assistant.exchanges.last_mut() {
                                exchange
                                    .creation_quotes
                                    .retain(|(key, _)| key != &quote_key);
                                exchange
                                    .creation_quotes
                                    .push((quote_key, Quote { variants, ..quote }));
                            }
                            assistant.answer(StepKind::Project, text, Vec::new(), reply, cx);
                        }
                        Ok(_) if assistant.barred(turn, Some(video_id), cx).is_some() => {
                            let why = assistant.barred(turn, Some(video_id), cx);
                            let _ = reply.send(ToolReply::Refused(why.unwrap_or(STOPPED).into()));
                        }
                        // Its result takes the place of a clip when it comes, after this check.
                        Ok((order, _))
                            if assistant.keeps_material()
                                && order.change.as_ref().is_some_and(|change| {
                                    change.is_placed && !change.is_extension
                                }) =>
                        {
                            let _ = reply.send(ToolReply::Refused(KEEPS_MATERIAL.into()));
                        }
                        Ok((mut order, quote)) => {
                            let is_effect = order.kind == Kind::Effect;
                            order.place = is_effect.then_some(place);
                            let previous = assistant
                                .exchanges
                                .iter()
                                .rev()
                                .filter(|exchange| exchange.task_id == task_id)
                                .flat_map(|exchange| &exchange.creation_quotes)
                                .find_map(|(key, quote)| (key == &quote_key).then_some(quote));
                            let ordered = total_price(quote.estimate, variants);
                            let asked_by = assistant.exchanges.last().map(|exchange| AskedBy {
                                message_id,
                                yes: exchange.yes,
                                skips_questions: exchange.skips_questions,
                            });
                            let (job_id, submission) = creation::jobs(cx).update(cx, |jobs, cx| {
                                let job_id = jobs.start_for_task(
                                    (order, quote),
                                    previous,
                                    folder,
                                    project_id,
                                    task_id,
                                    variants,
                                    asked_by,
                                    Submission::default(),
                                    cx,
                                );
                                (job_id, jobs.submission(job_id))
                            });
                            if let Some(submission) = submission
                                && let Some(exchange) = assistant.exchanges.last_mut()
                            {
                                exchange.creations.push(submission);
                            }
                            let describe = move |price: Option<i64>| {
                                let mut text = started(job_id, price.unwrap_or(ordered), variants);
                                if is_effect {
                                    text.push_str(SOUND_PLACED_BY_ITSELF);
                                }
                                text
                            };
                            assistant.report_creation(job_id, turn, describe, reply, cx);
                        }
                        Err(why) => {
                            let _ = reply.send(ToolReply::Refused(why));
                        }
                    });
                })
                .detach();
            }
            ToolAction::GetTranscript { media_id, range } => {
                self.get_transcript(turn, media_id, range, reply, cx);
            }
            ToolAction::GetBeats { music_id } => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                self.look(StepKind::Media, project, reply, cx, move || {
                    let beats = cut::beats(&folder, &looked, video_id, music_id)?;
                    let at_ms: Vec<_> = beats
                        .iter()
                        .take(MAX_REPORTED_BEATS)
                        .map(|time| time / MICROS_PER_MILLISECOND)
                        .collect();
                    let text = serde_json::json!({"source_ms": at_ms, "total": beats.len()});
                    Ok((text.to_string(), Vec::new(), Vec::new()))
                });
            }
            ToolAction::AutoColor { clip_id } => {
                let video = project.video(video_id);
                if video.is_some_and(|video| video.tracks.main.is_locked) {
                    let why = OperationError::LockedTrack(TrackKind::Main, 0).to_string();
                    let _ = reply.send(ToolReply::Refused(why));
                    return;
                }
                let Some(clip) = video
                    .and_then(|video| video.placed_clip(clip_id))
                    .map(|placed| placed.clip.clone())
                else {
                    let why = "The clip is not in the video: get_project lists the clips";
                    let _ = reply.send(ToolReply::Refused(why.into()));
                    return;
                };
                let folder = session.read(cx).folder().to_owned();
                cx.spawn_in(window, async move |assistant, cx| {
                    let prepared = cx
                        .background_spawn(async move {
                            color_match::auto(&folder, &project, video_id, clip_id)
                                .map(|operation| (operation, None))
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        let current = assistant
                            .session
                            .read(cx)
                            .project()
                            .video(video_id)
                            .and_then(|video| video.placed_clip(clip_id));
                        if current.is_some_and(|placed| *placed.clip == clip) {
                            assistant.insert(turn, video_id, prepared, reply, window, cx);
                        } else {
                            let _ = reply.send(ToolReply::Refused(
                                "The clip changed during measurement: read get_project, try again"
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
                if is_agreed && !self.is_advice_only() {
                    let _ = reply.send(ToolReply::Done {
                        text: PLAN_ALREADY_AGREED.into(),
                        frames_png: Vec::new(),
                    });
                    return;
                }
                // A plan is for the open video: edits of another one do not stand in its way.
                let editor = session.read(cx).editor();
                let top = editor.entries(video_id)[..editor.applied(video_id)].last();
                let is_on_top = self.exchanges.last().is_some_and(|exchange| {
                    exchange.edited.contains(&video_id)
                        && top.is_some_and(|step| step.author == Author::Agent(exchange.message_id))
                });
                if is_on_top {
                    let _ = reply.send(ToolReply::Refused(EDITED_BEFORE_PLAN.into()));
                    return;
                }
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.plan_waits = true;
                }
                let chosen = cx.global::<Settings>().models.clone();
                let is_paid = (self.exchanges.last())
                    .is_some_and(|exchange| exchange.agent == AgentKind::BuiltIn);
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
                        if !assistant.is_running(turn) {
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
                let added_clips = match &request {
                    EditRequest::AddClip(_) => 1,
                    EditRequest::DuplicateClips(request) => {
                        u32::try_from(request.clip_ids.len()).unwrap_or(u32::MAX)
                    }
                    _ => 0,
                };
                let moves_clip = matches!(request, EditRequest::MoveClip(_));
                let note = match &request {
                    EditRequest::AddTrack(add) => project
                        .video(video_id)
                        .map(|video| format!("The new track is index {}", add.index_in(video))),
                    _ => None,
                };
                let gate = (!is_agreed && cx.global::<Settings>().plans_first).then_some(changes);
                let applied = request
                    .operation(&project, video_id)
                    .map_err(|error| format!("{error:#}"))
                    .and_then(|operation| {
                        if self.removes_unasked(&project, video_id, &operation) {
                            return Err(KEEPS_MATERIAL.into());
                        }
                        if let Some(changes) = gate
                            && (added_clips > 1
                                || is_big_edit(
                                    &project,
                                    video_id,
                                    &operation,
                                    changes,
                                    session
                                        .read(cx)
                                        .editor()
                                        .length_before_reply(video_id, message_id),
                                    added_clips > 0,
                                    moves_clip,
                                ))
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
                    exchange.changes.add_clips(video_id, added_clips);
                }
                self.edited(&project, &operation, note, reply, cx);
            }
            ToolAction::SearchMemes(search) => {
                self.look(StepKind::Memes, project, reply, cx, move || {
                    insert::search_memes(&search).map(|text| (text, Vec::new(), Vec::new()))
                });
            }
            ToolAction::SearchLibrary(search) => {
                self.look(StepKind::Media, project, reply, cx, move || {
                    let text = insert::search_library(&search).map_err(|_| {
                        anyhow::anyhow!("The media library could not be searched: tell the person")
                    })?;
                    Ok((text, Vec::new(), Vec::new()))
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
                        assistant.insert(turn, video_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::EvenLoudness { clip_ids } => {
                let folder = session.read(cx).folder().to_owned();
                let measured = project.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let evened = cx
                        .background_spawn(async move {
                            let never = AtomicBool::new(false);
                            even_loudness(&folder, &measured, video_id, &clip_ids, &never)
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        assistant.evened(turn, video_id, project, evened, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::MakeCaptions {
                media_ids,
                language,
            } => {
                let speech = (media_ids, language);
                self.make_captions(turn, video_id, speech, reply, window, cx);
            }
            ToolAction::Review => self.review(turn, project, video_id, reply, cx),
            ToolAction::Export {
                platforms,
                is_youtube,
                options,
            } => {
                let targets = (platforms, is_youtube);
                self.export(turn, project, video_id, (targets, options), reply, cx);
            }
            ToolAction::CancelExport => {
                let stopped =
                    session.update(cx, |session, cx| session.cancel_video_exports(video_id, cx));
                let (step, text) = match stopped {
                    0 => (
                        StepKind::Project,
                        "No export of this video is queued or running".into(),
                    ),
                    count => (StepKind::Stop, format!("Stopped exports: {count}")),
                };
                self.answer(step, text, Vec::new(), reply, cx);
            }
            ToolAction::CancelCreation { job_id } => {
                let folder = session.read(cx).folder().to_owned();
                let jobs = creation::jobs(cx);
                let cancelled = jobs.update(cx, |jobs, cx| jobs.cancel(job_id, &folder, cx));
                let (is_sent, saved) = match cancelled {
                    Ok(cancelled) => cancelled,
                    Err(why) => {
                        let _ = reply.send(ToolReply::Refused(why.into()));
                        return;
                    }
                };
                let text = if is_sent {
                    "The request was sent already and may be charged. The result will be in the \
                     media, not in the video"
                } else {
                    "Stopped before it was sent: nothing was bought"
                };
                cx.spawn(async move |assistant, cx| {
                    if let Some(saved) = saved
                        && saved.await.is_err()
                    {
                        let why = "The job was stopped, but this could not be saved: after a \
                                   restart its result may still go into the video. Tell the person";
                        let _ = reply.send(ToolReply::Refused(why.into()));
                        return;
                    }
                    let _ = assistant.update(cx, |assistant, cx| {
                        if !assistant.is_running(turn) {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                            return;
                        }
                        assistant.answer(StepKind::Stop, text.into(), Vec::new(), reply, cx);
                    });
                })
                .detach();
            }
            ToolAction::SaveToLibrary { media_id } => {
                let found = project
                    .media(media_id)
                    .filter(|media| !media.is_sticker_canvas())
                    .context("the project has no such file: get_project lists the media")
                    .and_then(|media| {
                        let path = session.read(cx).media_file(media);
                        let why = "the file is outside the project: tell the person";
                        Ok((media, path.context(why)?))
                    });
                let (media, path) = match found {
                    Ok(found) => found,
                    Err(error) => {
                        let _ = reply.send(ToolReply::Refused(format!("{error:#}")));
                        return;
                    }
                };
                let saving =
                    session.update(cx, |session, cx| session.save_to_library(media, path, cx));
                let Some(saving) = saving else {
                    if session.read(cx).library_saves.get(&media_id) == Some(&LibrarySave::Saved) {
                        let text = "It is in the library already".into();
                        self.answer(StepKind::SaveToLibrary, text, Vec::new(), reply, cx);
                    } else {
                        let why = "It is being saved to the library now: do not call again";
                        let _ = reply.send(ToolReply::Refused(why.into()));
                    }
                    return;
                };
                cx.spawn(async move |assistant, cx| {
                    if !saving.await {
                        let why = "Could not save to the library: the file may be missing or the \
                                   disk full. Tell the person";
                        let _ = reply.send(ToolReply::Refused(why.into()));
                        return;
                    }
                    let _ = assistant.update(cx, |assistant, cx| {
                        if !assistant.is_running(turn) {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                            return;
                        }
                        let text = "Saved to the library".into();
                        assistant.answer(StepKind::SaveToLibrary, text, Vec::new(), reply, cx);
                    });
                })
                .detach();
            }
            ToolAction::SuggestShots { shots } => {
                self.suggest_shots(project, video_id, shots, reply, cx);
            }
            ToolAction::Suggest { suggestions } => {
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.suggestions = suggestions;
                }
                let _ = reply.send(ToolReply::Done {
                    text: "Suggestions saved for the end of this reply".into(),
                    frames_png: Vec::new(),
                });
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
                        assistant.insert(turn, video_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::Insert(request) => {
                let folder = session.read(cx).folder().to_owned();
                let looked = project.clone();
                let platforms = cx.global::<Settings>().platforms.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let prepared = cx
                        .background_spawn(async move {
                            insert::prepare(&folder, &looked, video_id, &request, &platforms)
                        })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        assistant.insert(turn, video_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::AddSticker(request) => {
                let folder = session.read(cx).folder().to_owned();
                let platforms = cx.global::<Settings>().platforms.clone();
                cx.spawn_in(window, async move |assistant, cx| {
                    let written = cx
                        .background_spawn(async move { write_canvas(&folder) })
                        .await;
                    let _ = assistant.update_in(cx, |assistant, window, cx| {
                        let project = assistant.session.read(cx).project().clone();
                        let prepared = written
                            .context("cannot write to the project folder")
                            .and_then(|()| request.operation(&project, video_id, &platforms))
                            .map(|(operation, overlay_id)| {
                                (
                                    operation,
                                    Some(format!("Added sticker, overlay {overlay_id}")),
                                )
                            });
                        assistant.insert(turn, video_id, prepared, reply, window, cx);
                    });
                })
                .detach();
            }
            ToolAction::Undo => {
                if !session.read(cx).editor().can_undo(video_id) {
                    let why = "There is nothing to undo: go on";
                    let _ = reply.send(ToolReply::Refused(why.into()));
                    return;
                }
                if !session.read(cx).editor().last_step_is_agents(video_id) {
                    let _ = reply.send(ToolReply::Refused(PERSONS_STEP.into()));
                    return;
                }
                let editor = session.read(cx).editor();
                let last = editor.entries(video_id)[..editor.applied(video_id)].last();
                let is_of_this_reply =
                    last.is_some_and(|step| step.author == Author::Agent(message_id));
                if self.keeps_material() && !is_of_this_reply {
                    let _ = reply.send(ToolReply::Refused(KEEPS_MATERIAL.into()));
                    return;
                }
                let result = session.update(cx, |session, cx| {
                    session.undo_agent_step(message_id, video_id, window, cx)
                });
                if let Err(error) = result {
                    let _ = reply.send(ToolReply::Refused(error.to_string()));
                    return;
                }
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.has_undone = true;
                }
                let text = "Undone.".to_owned();
                self.report_changes(StepKind::Undo, text, project, video_id, reply, cx);
            }
            ToolAction::ReturnToStep(request) => {
                let editor = session.read(cx).editor();
                let step_id = match request.step_id.as_str() {
                    "start" => Some(0),
                    digits => digits.parse::<u64>().ok().filter(|&id| id > 0),
                };
                let Some((step_id, video)) = step_id
                    .and_then(|id| editor.video_at_step(video_id, id).map(|video| (id, video)))
                else {
                    let _ = reply.send(ToolReply::Refused(
                        "Unknown history step. Call get_history for valid IDs.".into(),
                    ));
                    return;
                };
                if project.video(video_id) == Some(video) {
                    let _ = reply.send(ToolReply::Refused(
                        "The video is already in that state: go on.".into(),
                    ));
                    return;
                }
                let operation = Operation::RestoreVideo {
                    video: Box::new(video.clone()),
                };
                if self.removes_unasked(&project, video_id, &operation) {
                    let _ = reply.send(ToolReply::Refused(KEEPS_MATERIAL.into()));
                    return;
                }
                let applied = session.update(cx, |session, cx| {
                    session.return_to(Author::Agent(message_id), video_id, step_id, window, cx)
                });
                if let Err(error) = applied {
                    let _ = reply.send(ToolReply::Refused(error.to_string()));
                    return;
                }
                self.edited(&project, &operation, None, reply, cx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert(
        &mut self,
        turn: TurnId,
        video_id: VideoId,
        prepared: Result<(Operation, Option<String>)>,
        reply: Sender<ToolReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(refusal) = self.barred(turn, Some(video_id), cx) {
            let _ = reply.send(ToolReply::Refused(refusal.into()));
            return;
        }
        let message_id = turn.message_id;
        let plans_first = cx.global::<Settings>().plans_first;
        let gate = self
            .exchanges
            .last()
            .filter(|exchange| !exchange.is_agreed && plans_first)
            .map(|exchange| exchange.changes.of(video_id));
        let project = self.session.read(cx).project().clone();
        let added_clips = prepared
            .as_ref()
            .map_or(0, |(operation, _)| u32::from(inserts_clip(operation)));
        let applied = prepared.and_then(|(operation, note)| {
            if self.removes_unasked(&project, video_id, &operation) {
                bail!(KEEPS_MATERIAL);
            }
            if let Some(changes) = gate
                && is_big_edit(
                    &project,
                    video_id,
                    &operation,
                    changes,
                    self.session
                        .read(cx)
                        .editor()
                        .length_before_reply(video_id, message_id),
                    added_clips > 0,
                    false,
                )
            {
                bail!(BIG_EDIT);
            }
            self.session.update(cx, |session, cx| {
                session.apply_agent_edit(message_id, operation.clone(), window, cx)
            })?;
            Ok((operation, note))
        });

        match applied {
            Ok((operation, note)) => {
                if let Some(exchange) = self.exchanges.last_mut() {
                    exchange.changes.add_clips(video_id, added_clips);
                }
                self.edited(&project, &operation, note, reply, cx)
            }
            Err(error) => {
                tracing::info!("the agent could not add from the library");
                let _ = reply.send(ToolReply::Refused(format!("{error:#}")));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn evened(
        &mut self,
        turn: TurnId,
        video_id: VideoId,
        project: Arc<Project>,
        evened: Result<Evened>,
        reply: Sender<ToolReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(refusal) = self.barred(turn, Some(video_id), cx) {
            let _ = reply.send(ToolReply::Refused(refusal.into()));
            return;
        }
        let message_id = turn.message_id;
        let evened = match evened {
            Ok(evened) => evened,
            Err(error) => {
                let _ = reply.send(ToolReply::Refused(format!("{error:#}")));
                return;
            }
        };
        let short: Vec<String> = evened
            .short
            .iter()
            .map(|(clip_id, decibels)| {
                format!("clip {clip_id} is still {decibels:.0} dB quieter at 200 percent")
            })
            .collect();
        let Some(operation) = evened.operation else {
            let _ = reply.send(ToolReply::Done {
                text: format!("Nothing to change. {}", short.join("; ")),
                frames_png: Vec::new(),
            });
            return;
        };
        let applied = self.session.update(cx, |session, cx| {
            session.apply_agent_edit(message_id, operation.clone(), window, cx)
        });
        if let Err(error) = applied {
            let _ = reply.send(ToolReply::Refused(error.to_string()));
            return;
        }
        let note = (!short.is_empty()).then(|| short.join("; "));
        self.edited(&project, &operation, note, reply, cx);
    }

    fn edited(
        &mut self,
        project: &Arc<Project>,
        operation: &Operation,
        note: Option<String>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let edited = self.session.read(cx).project().clone();
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        let video_id = exchange.video_id;
        // A rename may touch a video that is not the open one.
        let touched = operation.video_id().ok().flatten().unwrap_or(video_id);
        let is_changed = project.video(touched) != edited.video(touched);
        if is_changed && !exchange.edited.contains(&touched) {
            exchange.edited.push(touched);
        }

        let note = note.map(|note| format!(" {note}.")).unwrap_or_default();
        let text = format!("{}.{note}", sentence(operation));
        let kind = StepKind::Edit(edit_kind(operation));
        self.report_changes(kind, text, project.clone(), touched, reply, cx);
    }

    /// The reply to an edit says what the agent needs for the next one, so it reads no project again.
    fn report_changes(
        &mut self,
        kind: StepKind,
        text: String,
        before: Arc<Project>,
        video_id: VideoId,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let step = self.step(kind, cx);
        let Some(open_video_id) = self.exchanges.last().map(|exchange| exchange.video_id) else {
            return;
        };
        let after = self.session.read(cx).project().clone();
        let videos = (before.video(video_id), after.video(video_id));
        if let (Some((exchange_index, step_index)), (Some(old), Some(new))) = (step, videos) {
            let changes = new.changes_since(old, &after.media).into_iter();
            let places = &mut self.exchanges[exchange_index].steps[step_index].places;
            let (_, items) = places.get_or_insert_with(|| (video_id, Arc::default()));
            Arc::make_mut(items).extend(changes.map(|change| change.item));
        }
        let folder = self.session.read(cx).folder().to_owned();
        cx.background_spawn(async move {
            let length = length_text(&after, video_id);
            let speech = stored_voice_words(&folder, &before, video_id);
            let changes = describe_changes(&before, &after, video_id, &speech);
            let text = format!("{text} {length}. Changes: {changes}");
            let is_changed = before.video(video_id) != after.video(video_id);
            let _ = reply.send(if is_changed {
                ToolReply::Changed {
                    text,
                    video_id: open_video_id,
                }
            } else {
                ToolReply::Done {
                    text,
                    frames_png: Vec::new(),
                }
            });
        })
        .detach();
    }

    fn step(&mut self, kind: StepKind, cx: &mut Context<Self>) -> Option<(usize, usize)> {
        let exchange_index = self.exchanges.len().checked_sub(1)?;
        let exchange = &mut self.exchanges[exchange_index];
        let reply_len = exchange.reply.len();
        let steps = &mut exchange.steps;
        if steps.last().is_none_or(|step| {
            step.kind != kind || step.is_cut || step.is_failed || step.reply_len != reply_len
        }) {
            steps.push(Step {
                kind,
                running: 0,
                percent: None,
                is_cut: false,
                is_failed: false,
                reply_len,
                places: None,
            });
        }
        cx.notify();

        Some((exchange_index, steps.len() - 1))
    }

    /// The call of this step failed: the row says so.
    fn fail_step(&mut self, exchange_index: usize, step_index: usize, cx: &mut Context<Self>) {
        let exchange = &mut self.exchanges[exchange_index];
        exchange.steps[step_index].is_failed = true;
        exchange.shown_failures += 1;
        cx.notify();
    }

    fn tool_failed(&mut self, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchange_in(TurnState::Running) else {
            return;
        };
        if exchange.shown_failures > 0 {
            exchange.shown_failures -= 1;
            return;
        }
        exchange.steps.push(Step {
            kind: StepKind::Action,
            running: 0,
            percent: None,
            is_cut: false,
            is_failed: true,
            reply_len: exchange.reply.len(),
            places: None,
        });
        cx.notify();
    }

    /// Runs a look at the source files in the background. When it finds files that nobody has
    /// described, they are watched and the reply waits for that.
    fn look(
        &mut self,
        kind: StepKind,
        project: Arc<Project>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
        run: impl Fn() -> Result<(String, Vec<Vec<u8>>, Vec<MediaId>)> + Send + Sync + 'static,
    ) {
        let Some((exchange_index, step_index)) = self.step(kind, cx) else {
            return;
        };
        self.exchanges[exchange_index].steps[step_index].running += 1;
        let turn = self.exchanges[exchange_index].turn();
        let folder = self.session.read(cx).folder().to_owned();
        let chosen = cx.global::<Settings>().models.clone();
        let deadline = Instant::now() + CREATION_TIMEOUT - REPORT_MARGIN;
        let run = Arc::new(run);

        cx.spawn(async move |assistant, cx| {
            let first_run = Arc::clone(&run);
            let mut found = cx.background_spawn(async move { first_run() }).await;
            // The step runs until the last look, so a stop during the watch cuts it.
            let release = |assistant: &mut Self, cx: &mut Context<Self>| {
                assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                cx.notify();
            };

            let mut has_watched = false;
            let mut has_waited = false;
            let missing = loop {
                let undescribed = match &found {
                    Ok((_, _, undescribed)) if !undescribed.is_empty() => undescribed.clone(),
                    _ => break None,
                };
                let next = assistant.update(cx, |assistant, cx| {
                    assistant.next_watch(exchange_index, turn, has_watched, has_waited, cx)
                });
                match next.unwrap_or(NextWatch::Stopped) {
                    NextWatch::Stopped => {
                        let _ = assistant.update(cx, release);
                        let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        return;
                    }
                    NextWatch::Wait if Instant::now() >= deadline => {
                        break Some("they were not ready in time");
                    }
                    NextWatch::Wait => {
                        has_waited = true;
                        cx.background_executor().timer(CREATION_POLL).await;
                    }
                    NextWatch::LookAgain => {
                        has_waited = false;
                        let run = Arc::clone(&run);
                        found = cx.background_spawn(async move { run() }).await;
                    }
                    NextWatch::Start => {
                        has_watched = true;
                        let (folder, project) = (folder.clone(), Arc::clone(&project));
                        let chosen = chosen.clone();
                        let offer = cx
                            .background_spawn(async move {
                                see::offer(&folder, &project, &undescribed, &chosen)
                            })
                            .await;
                        let _ = assistant.update(cx, |assistant, cx| {
                            assistant.watch_prepared(exchange_index, turn, offer, cx);
                        });
                    }
                    NextWatch::Watched => break None,
                    NextWatch::Missing(why) => break Some(why),
                }
            };

            let _ = assistant.update(cx, |assistant, cx| {
                release(assistant, cx);
                if found.is_err() {
                    assistant.fail_step(exchange_index, step_index, cx);
                }
            });
            let _ = reply.send(match found {
                Ok((mut text, frames_png, _)) => {
                    if let Some(why) = missing {
                        text.push_str(&format!(
                            "\nScene descriptions are missing because {why}; go on with the frames \
                             and measurements."
                        ));
                    }
                    ToolReply::Done { text, frames_png }
                }
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot look for the agent");
                    ToolReply::Refused(format!("{error:#}"))
                }
            });
        })
        .detach();
    }

    /// One watch at a time for a message: a second call that needs one waits for it.
    fn next_watch(
        &mut self,
        exchange_index: usize,
        turn: TurnId,
        has_watched: bool,
        has_waited: bool,
        cx: &mut Context<Self>,
    ) -> NextWatch {
        if !self.is_running(turn) {
            return NextWatch::Stopped;
        }
        let exchange = &mut self.exchanges[exchange_index];
        let watching = &mut exchange.watching;
        let is_under_way = matches!(
            watching,
            Some(
                Watching::Preparing
                    | Watching::Offered(_)
                    | Watching::Looking(_)
                    | Watching::Short { .. }
            )
        );
        if has_waited && !is_under_way {
            return NextWatch::LookAgain;
        }
        match watching {
            None | Some(Watching::Seen) if !has_watched => {
                *watching = Some(Watching::Preparing);
                exchange.watch_reply_len = exchange.reply.len();
                cx.notify();
                NextWatch::Start
            }
            Some(Watching::Seen) => NextWatch::Watched,
            None => NextWatch::Missing("the app cannot make them now"),
            Some(
                Watching::Preparing
                | Watching::Offered(_)
                | Watching::Looking(_)
                | Watching::Short { .. },
            ) => NextWatch::Wait,
            Some(Watching::Declined) => NextWatch::Missing("the person said no"),
            Some(Watching::Failed(problem)) => NextWatch::Missing(match problem {
                Problem::NoKey | Problem::NoKeychain | Problem::KeyRefused => {
                    "there is no working OpenRouter key"
                }
                Problem::NoMoney => "there is no money on the OpenRouter key",
                Problem::NoBudget | Problem::UnconfirmedPayment => {
                    "the budget could not be checked or spending is paused"
                }
                _ => "the model that watches them did not answer",
            }),
        }
    }

    fn watch_prepared(
        &mut self,
        exchange_index: usize,
        turn: TurnId,
        offer: Option<Offer>,
        cx: &mut Context<Self>,
    ) {
        // The files of an older run were read: the card there now is not its own.
        if self.exchanges[exchange_index].turn() != turn {
            return;
        }
        let is_running = self.is_running(turn);
        let watching = &mut self.exchanges[exchange_index].watching;
        // Stop or a new message can come while the files are read.
        if !matches!(watching, Some(Watching::Preparing)) {
            return;
        }
        match offer.filter(|_| is_running) {
            Some(offer) => self.start_watching(exchange_index, Arc::new(offer), None, cx),
            None => {
                *watching = None;
                cx.notify();
            }
        }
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
        if self.shown_plan(cx) != Some(index) {
            return;
        }
        let Some(plan) = self.exchanges.get_mut(index).and_then(|e| e.plan.as_mut()) else {
            return;
        };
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
            Thoroughness::Fast => "\nDo only these steps and do not look over the result.",
            Thoroughness::Normal => "",
        };
        let text = format!(
            "The person agreed to your plan. Do it now:\n{}{check}",
            steps.join("\n")
        );
        self.send_as(
            question,
            text,
            Consent::Plan(thoroughness),
            Some(index),
            window,
            cx,
        );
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
        self.watch_offered(exchange_index, settings::advice().yes(), cx);
    }

    // `yes` is from the moment of the press: "advice only" turned on since holds it back.
    fn watch_offered(&mut self, exchange_index: usize, yes: Yes, cx: &mut Context<Self>) {
        // A turn that ended has no call left to get the descriptions.
        let is_over = self
            .exchanges
            .get(exchange_index)
            .is_none_or(|exchange| exchange.state != TurnState::Running);
        if is_over {
            return;
        }

        let watching = self
            .exchanges
            .get(exchange_index)
            .and_then(|exchange| exchange.watching.as_ref());
        let Some(Watching::Offered(offer) | Watching::Short { offer, .. }) = watching else {
            return;
        };
        let offer = offer.clone();
        self.start_watching(exchange_index, offer, Some(yes), cx);
    }

    /// Without the person's yes the limits and "advice only" decide whether it asks first.
    fn start_watching(
        &mut self,
        exchange_index: usize,
        offer: Arc<Offer>,
        pressed: Option<Yes>,
        cx: &mut Context<Self>,
    ) {
        let project_id = self.session.read(cx).project().project_id.to_string();
        let folder = self.session.read(cx).folder().to_owned();
        let exchange = &mut self.exchanges[exchange_index];
        let task_id = exchange.task_id();
        let consent = WatchConsent {
            is_confirmed: pressed.is_some(),
            yes: pressed.or(exchange.yes),
            questions_off: exchange.skips_questions,
        };
        let turn = exchange.turn();
        let submission = Submission::default();
        exchange.watching = Some(Watching::Looking(submission.clone()));
        cx.notify();

        cx.spawn(async move |assistant, cx| {
            let looked = see::watch(
                offer.clone(),
                folder,
                project_id,
                task_id,
                submission,
                consent,
            )
            .await;
            let _ = assistant.update(cx, |assistant, cx| {
                if let Some(exchange) = assistant.exchanges.get_mut(exchange_index) {
                    // The line under the input counts the whole task, so the look too.
                    let task_id = exchange.task_id();
                    assistant.read_task_spent(&task_id, cx);
                    let exchange = &mut assistant.exchanges[exchange_index];
                    if exchange.turn() != turn
                        || !matches!(exchange.watching, Some(Watching::Looking(_)))
                    {
                        cx.notify();
                        return;
                    }
                    exchange.watching = Some(match looked {
                        Ok(()) => Watching::Seen,
                        Err(Problem::Ask {
                            estimate_micro_dollars,
                            ..
                        }) => {
                            // The card names what is left, not what was first offered.
                            let mut left = Offer::clone(&offer);
                            left.estimate_micro_dollars = estimate_micro_dollars;
                            Watching::Offered(Arc::new(left))
                        }
                        Err(
                            problem @ (Problem::OverLimit { .. } | Problem::CostIncreased { .. }),
                        ) => Watching::Short { offer, problem },
                        Err(problem) => Watching::Failed(problem),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn raise_for_watching(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        let yes = settings::advice().yes();
        let Some(exchange) = self.exchanges.get(exchange_index) else {
            return;
        };
        let Some(Watching::Short { offer, problem }) = &exchange.watching else {
            return;
        };
        let (turn, offered) = (exchange.turn(), offer.clone());
        let accept = match problem {
            Problem::OverLimit { offer, .. } => Ok(offer.clone()),
            Problem::CostIncreased { call_id, cost, .. } => Err((call_id.clone(), *cost)),
            _ => return,
        };
        let accepted_call = accept.as_ref().err().map(|(call_id, _)| call_id.clone());
        let task_id = self.exchanges[exchange_index].task_id();

        cx.spawn(async move |assistant, cx| {
            let raised = cx
                .background_spawn(async move {
                    let ledger = account::ledger()?;
                    anyhow::Ok(match accept {
                        Ok(offer) => raise(&ledger, &offer)?,
                        Err((call_id, cost)) => {
                            ledger.accept_cost_chosen_by_the_person(&call_id, cost)?;
                            ledger.task_limit(&task_id)?
                        }
                    })
                })
                .await;
            let _ = assistant.update(cx, |assistant, cx| {
                // The yes was for this offer of this run, not for what is on the card since.
                let is_asked = assistant
                    .exchanges
                    .get(exchange_index)
                    .is_some_and(|exchange| {
                        exchange.turn() == turn
                            && matches!(
                                &exchange.watching,
                                Some(Watching::Short { offer, .. } | Watching::Offered(offer))
                                    if Arc::ptr_eq(offer, &offered)
                            )
                    });
                match raised {
                    Ok(task_limit) => {
                        let asked = &assistant.exchanges[exchange_index].task_id;
                        let last = assistant.exchanges.last();
                        if last.is_some_and(|last| last.task_id == *asked) {
                            assistant.task_limit = task_limit;
                        }
                        if let Some(call_id) = accepted_call {
                            creation::jobs(cx)
                                .update(cx, |jobs, cx| jobs.cost_accepted(&call_id, cx));
                        }
                        if is_asked {
                            assistant.watch_offered(exchange_index, yes, cx);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot raise the limit");
                        if is_asked {
                            assistant.exchanges[exchange_index].watching =
                                Some(Watching::Failed(Problem::NoBudget));
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub fn watch_cheaper(&mut self, exchange_index: usize, cx: &mut Context<Self>) {
        let yes = settings::advice().yes();
        let Some(exchange) = self.exchanges.get_mut(exchange_index) else {
            return;
        };
        let Some(Watching::Short { offer, .. }) = &exchange.watching else {
            return;
        };
        if let Some(cheaper) = offer.with_cheaper() {
            exchange.watching = Some(Watching::Offered(Arc::new(cheaper)));
            self.watch_offered(exchange_index, yes, cx);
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
        turn: TurnId,
        describe: impl Fn(Option<i64>) -> String + 'static,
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
                    let text = describe(jobs.read(cx).order_price(job_id));
                    if !assistant.is_running(turn) {
                        let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        return true;
                    }
                    if let Some(why) = jobs.read(cx).stopped_unasked(job_id) {
                        let text = format!(
                            "Not made: {why}. Go on without it and do not start it again. The \
                             person sees the card."
                        );
                        let _ = reply.send(ToolReply::Refused(text));
                        return true;
                    }
                    let text = match outcome {
                        Some(Ok(failed)) => format!("{text}{failed}"),
                        Some(Err(why)) => {
                            let _ = reply.send(ToolReply::Refused(why));
                            return true;
                        }
                        None if Instant::now() < deadline => return false,
                        None => format!("Job {job_id} is still pending. Do not start it again."),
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
        let layer = session.agent_layer.clone();
        if video_id == session.video_id() {
            layer.update(cx, |layer, cx| layer.look(frames.clone(), cx));
        }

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
            let answer = match drawn {
                Ok(frames_png) => ToolReply::Done { text, frames_png },
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot draw for the agent");
                    ToolReply::Refused(format!(
                        "{text}. The frames could not be drawn: call view_frames again"
                    ))
                }
            };

            let _ = assistant.update(cx, |assistant, cx| {
                assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                if matches!(answer, ToolReply::Refused(_)) {
                    assistant.fail_step(exchange_index, step_index, cx);
                }
                layer.update(cx, |layer, cx| layer.looked(cx));
                cx.notify();
            });
            let _ = reply.send(answer);
        })
        .detach();
    }
}

/// The start of a turn that has already worked this long.
fn started_before(worked_seconds: u64) -> Instant {
    let now = Instant::now();
    now.checked_sub(Duration::from_secs(worked_seconds))
        .unwrap_or(now)
}

fn screen_of(session: &Session, cx: &App) -> Screen {
    let selected = match (session.range(), session.selected_captions()) {
        (Some((start, end)), _) => Selected::Range(start, end),
        (None, Some(CaptionSelection::Track)) => Selected::CaptionTrack,
        _ => Selected::Items(session.picked()),
    };
    let panel = session.panel().map(|panel| match panel {
        Panel::Media => "media",
        Panel::Text => "text",
        Panel::Captions => "captions",
        Panel::Sound => "sound",
        Panel::Effects => "effects",
        Panel::Transitions => "transitions",
        Panel::Color => "color",
    });
    let left_panel = panel.or(session.left().has_properties().then_some("properties"));
    let open = if is_cropping(session, cx) {
        Some("cropping the selected clip")
    } else if session.source_picture.is_some() {
        Some("previewing a source file")
    } else {
        None
    };
    let previewed = session
        .source_moment
        .filter(|_| session.source_picture.is_some())
        .and_then(|(media_id, ticks)| {
            let media = session.project().media(media_id)?;
            let at_ms = media.time_base.ticks_to_micros(ticks) / MICROS_PER_MILLISECOND;
            Some((media_id, at_ms))
        });
    // The card is marked only while the Media panel shows.
    let chosen_media_id = session
        .chosen_media_id
        .filter(|_| matches!(session.panel(), Some(Panel::Media)));

    Screen {
        selected,
        playhead: session.playback.read(cx).frame(),
        left_panel,
        chosen_media_id,
        previewed,
        open,
    }
}

fn recent_edits(session: &Session, video_id: VideoId) -> Vec<Arc<HistoryEntry>> {
    let editor = session.editor();
    editor.entries(video_id)[..editor.applied(video_id)]
        .iter()
        .rev()
        .take(MAX_RECENT_EDITS)
        .cloned()
        .collect()
}

/// A whole turn of an agent is one step: name what is in it, each kind once with its count.
fn edit_label(operation: &Operation) -> String {
    let Operation::Batch { operations } = operation else {
        return sentence(operation);
    };
    let mut kinds: Vec<(String, usize)> = Vec::new();
    for label in operations.iter().map(sentence) {
        match kinds.iter_mut().find(|(known, _)| *known == label) {
            Some((_, count)) => *count += 1,
            None => kinds.push((label, 1)),
        }
    }

    let parts: Vec<String> = kinds
        .into_iter()
        .map(|(label, count)| format!("{label} x{count}"))
        .collect();
    parts.join("; ")
}

fn view_with_budget(
    project: &Project,
    video_id: VideoId,
    screen: &Screen,
    creation_task: Option<&str>,
    history: &[Arc<HistoryEntry>],
    platforms: &PlatformTable,
) -> String {
    let mut view = describe_view(project, video_id, screen, platforms);
    if let Some(video) = project.video(video_id)
        && !history.is_empty()
    {
        view.push_str("\nRecent edits on this video, newest first:");
        for entry in history {
            let author = match entry.author {
                Author::Person => "Person",
                Author::Agent(_) => "Agent",
            };
            let at = video
                .frame_rate
                .frames_to_micros(entry.first_changed_frame())
                / MICROS_PER_MILLISECOND;
            let what: String = edit_label(&entry.operation)
                .chars()
                .take(MAX_EDIT_LABEL_CHARS)
                .collect();
            view.push_str(&format!(
                "\n{author}, {}, at {at} ms: {what:?}",
                age_text(entry.at)
            ));
        }
    }
    if let Some(task_id) = creation_task
        && let Ok(ledger) = account::ledger()
        && let Ok(left) = ledger.left(task_id, &project.project_id.to_string())
    {
        let left = left.map_or_else(
            || "no limit".to_owned(),
            |(_, amount)| editor_agent::dollars(amount),
        );
        view.push_str(&format!("\nCreation budget left: {left}."));
    }

    view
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
            LedgerError::CostIncreased {
                call_id,
                cost,
                estimate,
                is_sum,
            },
            _,
        ) => Problem::CostIncreased {
            call_id,
            cost,
            estimate,
            is_sum,
        },
        Halt::Budget(
            LedgerError::OverLimit {
                scope,
                left_micro_dollars,
                estimate_micro_dollars,
                offer,
            },
            cheaper_micro_dollars,
        ) => Problem::OverLimit {
            scope,
            offer,
            left_micro_dollars,
            estimate_micro_dollars,
            cheaper_micro_dollars,
        },
        Halt::Budget(
            LedgerError::NeedsConfirmation {
                task_id,
                estimate_micro_dollars,
                ..
            },
            _,
        ) => Problem::Ask {
            task_id,
            estimate_micro_dollars,
        },
        Halt::Budget(LedgerError::UnconfirmedPayment, _) => Problem::UnconfirmedPayment,
        Halt::Budget(LedgerError::UnsettledStep, _) => Problem::Timeout,
        Halt::Budget(..) => Problem::NoBudget,
        Halt::Api(ApiError::KeyRefused) => Problem::KeyRefused,
        Halt::Api(ApiError::PriceExpired) => Problem::NoModels,
        Halt::Api(ApiError::NoMoney) => Problem::NoMoney,
        Halt::Api(ApiError::Network) => Problem::Network,
        Halt::Api(ApiError::Timeout) => Problem::Timeout,
        Halt::Api(ApiError::RateLimit) => Problem::RateLimit,
        Halt::Api(ApiError::NoProvider) => Problem::NoProvider,
        Halt::Api(ApiError::Receipt) => Problem::NoBudget,
        Halt::Api(ApiError::ModelRefused(404)) => Problem::ModelGone,
        Halt::Api(ApiError::ModelRefused(403)) => Problem::Blocked,
        Halt::Api(ApiError::ModelRefused(413)) => Problem::TooLarge,
        Halt::Api(ApiError::ModelRefused(400 | 422)) => Problem::BadRequest,
        Halt::Api(ApiError::Server(500..)) => Problem::ServerError,
        Halt::Api(ApiError::BrokenStream) => Problem::BrokenStream,
        Halt::Api(_) => Problem::Model,
        Halt::TooManySteps => Problem::TooManySteps,
        Halt::Unfinished(shortfall) => Problem::Unfinished(shortfall),
    }
}

fn confirms_plan(text: &str) -> bool {
    let text = text.trim();
    let phrase = text
        .strip_suffix(['.', '!'])
        .unwrap_or(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    matches!(
        phrase.as_str(),
        "да" | "давай"
            | "делай"
            | "да делай"
            | "да, делай"
            | "да,делай"
            | "ок"
            | "окей"
            | "хорошо"
            | "поехали"
            | "собирай"
            | "согласен"
            | "согласна"
            | "yes"
            | "ok"
            | "okay"
            | "go"
            | "do it"
            | "go ahead"
            | "sounds good"
    )
}

fn is_last_finished_exchange(index: usize, exchange_count: usize, state: TurnState) -> bool {
    index + 1 == exchange_count && state == TurnState::Done
}

fn plan_is_open_for_video(
    state: PlanState,
    plan_video_id: VideoId,
    open_video_id: VideoId,
) -> bool {
    state == PlanState::Shown && plan_video_id == open_video_id
}

// Typed consent applies to the plan in the latest completed exchange.
// GIVEN a shown plan and an explicit yes
// WHEN the plan's exchange is older or failed
// THEN the exchange does not qualify for typed consent
#[test]
fn typed_consent_requires_the_last_finished_exchange() {
    assert!(is_last_finished_exchange(0, 1, TurnState::Done));
    assert!(!is_last_finished_exchange(0, 2, TurnState::Done));
    assert!(!is_last_finished_exchange(0, 1, TurnState::Failed));
}

// Both ways of giving consent require a shown plan in the current video.
// GIVEN a shown plan for the first video
// WHEN the person opens another video or the plan has already been agreed
// THEN the plan cannot receive consent
#[test]
fn plan_consent_requires_a_shown_plan_in_the_open_video() {
    let first_video_id = VideoId::new();
    let second_video_id = VideoId::new();
    assert!(plan_is_open_for_video(
        PlanState::Shown,
        first_video_id,
        first_video_id
    ));
    assert!(!plan_is_open_for_video(
        PlanState::Shown,
        first_video_id,
        second_video_id
    ));
    assert!(!plan_is_open_for_video(
        PlanState::Agreed,
        first_video_id,
        first_video_id
    ));
}

// Typed consent accepts an affirmative phrase as a statement or exclamation.
// GIVEN a shown plan for the open video
// WHEN the person types an affirmative statement, question, or quotation
// THEN only an unqualified statement or exclamation counts as consent
#[test]
fn plan_confirmation_requires_an_unqualified_yes() {
    for text in [
        "  Да, делай! ",
        "да,делай",
        "ДАВАЙ",
        "Go ahead.",
        "Sounds good!",
    ] {
        assert!(confirms_plan(text), "{text}");
    }
    for text in [
        "да, но без музыки",
        "yes, change the start",
        "согласна ли я?",
        "да?",
        "yes?",
        "«Окей»",
        "\"yes\"",
        "Do it later",
        "",
    ] {
        assert!(!confirms_plan(text), "{text}");
    }
}

// A paid result can land in a video that the message did not edit itself.
fn videos_changed<'a>(
    exchange: &'a Exchange,
    session: &'a Session,
) -> impl Iterator<Item = VideoId> + 'a {
    let author = Author::Agent(exchange.message_id);
    let videos = session.project().videos.iter();

    videos.map(|video| video.video_id).filter(move |&video_id| {
        let entries = session.editor().entries(video_id);
        exchange.edited.contains(&video_id) || entries.iter().any(|entry| entry.author == author)
    })
}

fn inserts_clip(operation: &Operation) -> bool {
    match operation {
        Operation::InsertClip { .. } => true,
        Operation::Batch { operations } => operations.iter().any(inserts_clip),
        _ => false,
    }
}

fn is_big_edit(
    project: &Project,
    video_id: VideoId,
    operation: &Operation,
    changes: Changes,
    length_before: i64,
    adds_clip: bool,
    moves_clip: bool,
) -> bool {
    let mut after = project.clone();

    operation.apply(&mut after).is_ok()
        && after.video(video_id).is_some_and(|video| {
            changes.needs_plan(length_before, video.duration(), adds_clip, moves_clip)
        })
}

pub(crate) fn raise(ledger: &Ledger, offer: &AllowanceOffer) -> Result<Option<i64>, LedgerError> {
    ledger.accept_allowance_chosen_by_the_person(offer, RAISE_MICRO_DOLLARS)?;
    ledger.task_limit(&offer.task_id)
}

fn start_agent(config: Config, earlier_chat: Vec<ChatMessage>) -> Result<Running, NotStarted> {
    let (backend, events) = match &config {
        Config::Program(command) => {
            start_program(command.clone(), &earlier_chat).map_err(NotStarted::Program)?
        }
        Config::BuiltIn {
            project_id,
            models,
            thoroughness,
            ..
        } => start_built_in(project_id.clone(), models, *thoroughness, earlier_chat)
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
    earlier_chat: Vec<ChatMessage>,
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
        catalog_fetched_at: catalog.fetched_at,
        client,
        ledger: ledger.clone(),
        cheaper: cheaper.filter(|cheaper| cheaper.model_id != model.model_id),
        model,
        project_id,
        earlier_chat,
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

/// The empty folder an outside agent is started in.
pub fn agent_folder(command: &AgentCommand) -> Option<PathBuf> {
    let name = if matches!(command, AgentCommand::Muse { .. }) {
        MUSE_FOLDER
    } else {
        AGENT_FOLDER
    };
    settings_folder().map(|folder| folder.join(name))
}

fn start_program(
    command: Option<AgentCommand>,
    earlier_chat: &[ChatMessage],
) -> Result<(Backend, Receiver<AgentEvent>), AgentFailure> {
    let command = command.ok_or(AgentFailure::ProgramNotFound)?;
    let folder = agent_folder(&command).ok_or(AgentFailure::Crashed)?;
    let started = std::fs::create_dir_all(&folder)
        .and_then(|()| std::env::current_exe())
        .map_err(anyhow::Error::from)
        .and_then(|editor| Agent::start(command, folder, editor, earlier_chat));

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
