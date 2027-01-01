mod builtin;
mod catalog;
mod client;
mod create;
mod cut;
mod describe;
mod earlier;
mod edit;
mod insert;
mod key;
mod ledger;
mod live;
mod login_path;
mod models;
mod openrouter;
mod permission;
mod plan;
mod requests;
mod review;
mod see;
mod sign_in;
mod skills;
mod tools;
mod transcript;

use std::ops::Range;
use std::sync::mpsc::Sender;

use editor_core::{ClipId, MediaId, MusicId, Platform, VideoId};

pub use builtin::{BuiltinAgent, BuiltinSettings, Halt};
pub use catalog::{CatalogKind, describe_catalog};
pub use client::{Agent, MUSE_FOLDER};
pub use create::{CreateRequest, Creation};
pub use cut::{
    AlreadyOnBeat, CUT_MARGIN_MICROS, CutRequest, CutSilence, CutToBeat, CutWords, Heard, beat_cut,
    shake_times, silence_cut, sounded, word_cut, word_id,
};
pub use describe::{
    Screen, Selected, Show, describe_changes, describe_project, describe_transcript, describe_view,
};
pub use edit::{
    AddCaption, AddClip, AddEffectLayer, AddText, Animate, DeleteCaptions, DeleteClips,
    DeleteEffectLayer, DeleteOverlay, DeleteSound, DeleteText, DetachAudio, EditRequest, FormatFit,
    FrameFormat, FreezeFrame, MatchColor, MoveClip, ReplaceCaptions, SetAudio, SetBackground,
    SetCaption, SetCaptions, SetColor, SetEffect, SetEffectLayer, SetFormat, SetLook, SetOverlay,
    SetPlacement, SetProgressBar, SetSpeed, SetText, SetTransition, SplitClip, StyleChoice,
    ToolKeyframe, TrimClip, freeze_frame,
};
pub use edit::{
    AddSticker, AddTrack, CopyClipSettings, DeleteTrack, RenameVideo, ReplaceClipSource, SetBrief,
};
pub use insert::{
    AddMeme, AddOverlay, AddSound, InsertRequest, LibraryKind, SearchLibrary, SearchMemes,
    same_media,
};
pub use key::{ApiKey, KeyError, delete_key, read_key, save_key};
pub use ledger::{
    AllowanceOffer, Charge, Confirmation, Grouping, Hold, Ledger, LedgerError, Limits, Reservation,
    Scope, Total, UnfinishedVideo, off_runtime,
};
pub use live::{
    AudioReceiver, CancelReceiver, CancelSender, Dictated, audio_channel, cancel_channel,
};
pub use login_path::login_path;
pub use models::{Catalog, Model, Price, Thoroughness, Usage, Work, dollars, reads_higher};
pub use openrouter::{ApiError, Client, Reply, ToolUse, in_background};
pub use permission::{
    FOLDED_LINES, FilePlace, MAX_REQUEST_FILES, Naming, PermissionFile, PermissionKind,
    PermissionRequest, Refused,
};
pub use plan::{Advice, Changes, ChangesByVideo, PlanStep, Yes, removes_material, saved_steps};
pub use requests::{
    ChatRequest, Checked, ImageRequest, MAX_SOUND_SECONDS, MusicRequest, PaidRequest, Reserved,
    SoundRequest, SourceVideo, Submission, TranscribeRequest, VideoRequest,
};
pub use review::describe_review;
pub use see::{
    MAX_WATCHED_SCENES, SceneNote, Searchable, correct_note, load_notes, notes_from_reply,
    save_notes, search, watch_messages,
};
pub use sign_in::{Account, SignIn, SignInEvent, SignInState};
pub use skills::OpenSkill;
pub use tools::CREATION_TIMEOUT;
pub use tools::{ReturnToStep, Shot, SpeechLanguage, Suggestion};
pub use tools::{TOOLS_ARGUMENT, run_tools_bridge};
pub use transcript::{
    SaidWord, Spoken, Waste, cut_said, cut_waste, merged, phrase_starts, said_words, waste,
};

/// The program that speaks ACP over its standard input and output.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AgentCommand {
    ClaudeCode {
        program: String,
        arguments: Vec<String>,
    },
    Codex {
        program: String,
    },
    Muse {
        program: String,
    },
    Outside {
        program: String,
        arguments: Vec<String>,
        /// Set by the app for its own entry of an agent whose names of tools are proven.
        naming: Option<Naming>,
    },
}

impl AgentCommand {
    pub fn needs_start_warning(&self) -> bool {
        matches!(
            self,
            Self::Codex { .. } | Self::Muse { .. } | Self::Outside { .. }
        )
    }
}

/// A model an outside agent offers. Both texts come from the agent.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentModel {
    pub model_id: String,
    pub name: String,
}

pub struct Message {
    /// What the budget counts this request of the person under, in chat and in creation.
    pub task_id: String,
    pub text: String,
    /// What the person looks at, from `describe_view`.
    pub view: String,
    /// The frame of `Screen::shown_frame`.
    pub frame: Option<AttachedFrame>,
}

/// An agent that takes no images gets neither the picture nor the line about it.
pub struct AttachedFrame {
    pub png: Vec<u8>,
    pub line: String,
}

pub enum AgentEvent {
    /// The next piece of the reply.
    Text(String),
    /// The agent began a call of one of its tools.
    ToolStarted,
    Tool(Box<ToolCall>),
    /// A call of an editor tool came to nothing.
    ToolFailed,
    /// The agent wants to use a tool of its own.
    Permission(PermissionRequest),
    /// What the agent says it spent since it started.
    Cost {
        micro_dollars: i64,
    },
    /// The ledger has a new sum for this task of the built-in agent.
    TaskSpent {
        task_id: String,
    },
    /// The app said no to a question of the agent by itself.
    Refused(Refused),
    /// The person pays for the agent by the month, so its cost is not money spent.
    OnSubscription,
    /// The models the agent lets the person choose from; empty when it offers none.
    Models(Vec<AgentModel>),
    /// The agent says why it stops, right before `TurnEnded(Failed)`.
    Halted(Halt),
    TurnEnded(TurnEnd),
    /// The process is gone. The app starts a new one for the next message.
    Stopped(AgentFailure),
}

/// Why a turn that ended has no whole answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortfall {
    /// It has no words. The chat may still show what it did.
    Silent,
    /// It reached the length limit.
    CutOff,
    Filtered,
    Refused,
    Failed,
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
    UnsafeConfiguration,
    /// The check of the limits did not end in time, so nothing is known about them.
    SlowConfiguration,
    /// It is not in the mode in which it asks before it acts, or left it.
    NotAsking,
    /// It did not answer while its session was set up.
    SlowStart,
    /// It sent nothing for too long during a turn or a model change.
    Quiet,
    Crashed,
}

/// What the person can change in the export dialog; what is left out stays as the platforms need.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExportOptions {
    pub height: Option<u32>,
    pub frame_rate: Option<u32>,
    pub quality_percent: Option<u32>,
    pub subtitles: Option<SubtitleKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleKind {
    Srt,
    Vtt,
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
    GetView,
    ListVideos,
    SelectVideo {
        video_id: VideoId,
    },
    AddVideo {
        name: String,
    },
    Show(Show),
    AddSticker(AddSticker),
    GetExportStatus,
    ViewFrames {
        at_ms: Vec<i64>,
    },
    GetTranscript {
        media_id: MediaId,
        range: Range<i64>,
    },
    AutoColor {
        clip_id: ClipId,
    },
    GetBeats {
        music_id: MusicId,
    },
    ViewMedia {
        media_id: MediaId,
        at_ms: Vec<i64>,
    },
    SearchMedia {
        query: String,
    },
    SearchMemes(SearchMemes),
    SearchLibrary(SearchLibrary),
    Insert(InsertRequest),
    ProposePlan {
        steps: Vec<PlanStep>,
        /// What the agent says its paid steps would cost.
        estimated_cost_cents: u64,
    },
    Edit(EditRequest),
    MakeCaptions {
        media_ids: Vec<MediaId>,
        /// Left out, the app finds the language itself.
        language: Option<SpeechLanguage>,
    },
    EvenLoudness {
        clip_ids: Vec<ClipId>,
    },
    Review,
    Export {
        platforms: Vec<Platform>,
        /// The file of a wide video: it has no platform limits.
        is_youtube: bool,
        options: ExportOptions,
    },
    CancelExport,
    CancelCreation {
        job_id: u64,
    },
    SaveToLibrary {
        media_id: MediaId,
    },
    Suggest {
        suggestions: Vec<Suggestion>,
    },
    SuggestShots {
        shots: Vec<Shot>,
    },
    MatchColor(MatchColor),
    Undo,
    GetHistory,
    ReturnToStep(ReturnToStep),
    Create {
        what: Creation,
        request: CreateRequest,
        is_estimate: bool,
    },
}

impl ToolAction {
    /// What advice only refuses. Every tool is named, so a new one has to choose.
    pub fn changes_something(&self) -> bool {
        match self {
            Self::Cut(_)
            | Self::AutoColor { .. }
            | Self::Insert(_)
            | Self::Edit(_)
            | Self::AddVideo { .. }
            | Self::AddSticker(_)
            | Self::MakeCaptions { .. }
            | Self::EvenLoudness { .. }
            | Self::Export { .. }
            | Self::CancelExport
            | Self::CancelCreation { .. }
            | Self::SaveToLibrary { .. }
            | Self::MatchColor(_)
            | Self::Undo
            | Self::ReturnToStep(_) => true,
            Self::Create { is_estimate, .. } => !is_estimate,
            Self::GetScenes { .. }
            | Self::ListCatalog { .. }
            | Self::GetProject
            | Self::GetHistory
            | Self::GetView
            | Self::ListVideos
            | Self::SelectVideo { .. }
            | Self::Show(_)
            | Self::GetExportStatus
            | Self::ViewFrames { .. }
            | Self::GetTranscript { .. }
            | Self::GetBeats { .. }
            | Self::ViewMedia { .. }
            | Self::SearchMedia { .. }
            | Self::SearchMemes(_)
            | Self::SearchLibrary(_)
            | Self::ProposePlan { .. }
            | Self::Review
            | Self::Suggest { .. }
            | Self::SuggestShots { .. } => false,
        }
    }
}

pub enum ToolReply {
    Done {
        text: String,
        frames_png: Vec<Vec<u8>>,
    },
    /// An edit is made, and `video_id` is the video the agent works on after it.
    Changed {
        text: String,
        video_id: VideoId,
    },
    Refused(String),
}
