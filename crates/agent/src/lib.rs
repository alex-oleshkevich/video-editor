mod builtin;
mod catalog;
mod client;
mod create;
mod cut;
mod describe;
mod edit;
mod insert;
mod key;
mod ledger;
mod models;
mod openrouter;
mod plan;
mod requests;
mod see;
mod tools;

use std::sync::mpsc::Sender;

use editor_core::MediaId;

pub use builtin::{BuiltinAgent, BuiltinSettings, Halt};
pub use catalog::{CatalogKind, describe_catalog};
pub use client::Agent;
pub use create::{CreateRequest, Creation};
pub use cut::{
    CUT_MARGIN_MICROS, CutRequest, CutSilence, CutToBeat, CutWords, Heard, beat_cut, silence_cut,
    word_cut, word_id,
};
pub use describe::{describe_project, describe_transcript, describe_view};
pub use edit::{
    AddClip, AddText, Animate, DeleteCaptions, DeleteClips, DeleteOverlay, DeleteSound, DeleteText,
    EditRequest, FreezeFrame, MatchColor, MoveClip, SetAudio, SetBackground, SetCaption,
    SetCaptions, SetColor, SetEffect, SetOverlay, SetPlacement, SetSpeed, SetText, SetTransition,
    SplitClip, ToolKeyframe, TrimClip,
};
pub use insert::{AddMeme, AddSound, InsertRequest, SearchMemes, same_media};
pub use key::{ApiKey, KeyError, delete_key, read_key, save_key};
pub use ledger::{
    Charge, Confirmation, Grouping, Ledger, LedgerError, Limits, Reservation, Scope, Total,
    UnfinishedVideo,
};
pub use models::{Catalog, Model, Price, Thoroughness, Usage, Work, dollars};
pub use openrouter::{ApiError, Client, Reply, ToolUse, in_background};
pub use plan::{Changes, PlanStep};
pub use requests::{
    ChatRequest, ImageRequest, MusicRequest, PaidRequest, Reserved, SoundRequest, SourceVideo,
    VideoRequest,
};
pub use see::{
    MAX_WATCHED_SCENES, SceneNote, Searchable, load_notes, notes_from_reply, save_notes, search,
    watch_messages,
};
pub use tools::CREATION_TIMEOUT;
pub use tools::{TOOLS_ARGUMENT, run_tools_bridge};

/// The program that speaks ACP over its standard input and output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: String,
    pub arguments: Vec<String>,
}

pub struct Message {
    /// What the budget counts this request of the person under, in chat and in creation.
    pub task_id: String,
    pub text: String,
    /// What the person looks at, from `describe_view`.
    pub view: String,
    /// The frame under the playhead.
    pub frame_png: Option<Vec<u8>>,
}

pub enum AgentEvent {
    /// The next piece of the reply.
    Text(String),
    Tool(Box<ToolCall>),
    /// The agent wants to use a tool of its own.
    Permission(PermissionRequest),
    /// What the agent says it spent since it started.
    Cost {
        micro_dollars: i64,
    },
    /// All that the built-in agent's current task has cost, by the ledger.
    TaskSpent {
        micro_dollars: i64,
    },
    /// The person pays for the agent by the month, so its cost is not money spent.
    OnSubscription,
    /// The built-in agent says why it stops, right before `TurnEnded(Failed)`.
    Halted(Halt),
    TurnEnded(TurnEnd),
    /// The process is gone. The app starts a new one for the next message.
    Stopped(AgentFailure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentFailure {
    ProgramNotFound,
    SignInNeeded,
    Crashed,
}

pub struct PermissionRequest {
    pub title: String,
    pub reply: Sender<bool>,
}

pub struct ToolCall {
    pub action: ToolAction,
    pub reply: Sender<ToolReply>,
}

/// Checked arguments of a tool, ready for the app.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolAction {
    Cut(CutRequest),
    GetScenes {
        media_id: MediaId,
    },
    ListCatalog {
        kind: CatalogKind,
    },
    GetProject,
    ViewFrames {
        at_ms: Vec<i64>,
    },
    GetTranscript {
        media_id: MediaId,
    },
    ViewMedia {
        media_id: MediaId,
        at_ms: Vec<i64>,
    },
    SearchMedia {
        query: String,
    },
    SearchMemes(SearchMemes),
    Insert(InsertRequest),
    ProposePlan {
        steps: Vec<PlanStep>,
        /// What the agent says its paid steps would cost.
        estimated_cost_cents: u64,
    },
    Edit(EditRequest),
    MatchColor(MatchColor),
    Undo,
    Create {
        what: Creation,
        request: CreateRequest,
        is_estimate: bool,
    },
}

pub enum ToolReply {
    Done {
        text: String,
        frames_png: Vec<Vec<u8>>,
    },
    Refused(String),
}
