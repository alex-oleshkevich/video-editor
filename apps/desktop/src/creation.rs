use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use editor_agent::{
    AllowanceOffer, ApiError, Catalog, Checked, Client, Confirmation, CreateRequest, Creation,
    Hold, ImageRequest, Ledger, LedgerError, MAX_SOUND_SECONDS, Model, MusicRequest, PaidRequest,
    Reserved, Scope, SoundRequest, SourceVideo, Submission, Thoroughness, VideoRequest, Work, Yes,
    dollars, in_background, off_runtime, read_key, reads_higher,
};
use editor_core::{
    Clip, GeneratedVariant, Media, MediaId, MediaKind, MessageId, MusicClip, MusicId, Operation,
    OperationError, Project, StorageError, TrackKind, VideoId, is_as_sent, load_project,
    place_result, sent_range,
};
use editor_engine::{ExportJob, ExportStatus, clean_video_pictures};
use editor_library::{Library, NewItem, Origin};
use editor_media::{AudioCodec, Content, ExportSettings, VideoCodec, with_sound_of};
use gpui::{
    AnyWindowHandle, App, AppContext, Context, Entity, EventEmitter, Global, Task, WeakEntity,
    Window,
};
use serde::{Deserialize, Serialize};

use crate::account;
use crate::assistant::{frames_png, raise};
use crate::editor::chat::Making;
use crate::files;
use crate::session::Session;
use crate::settings::{self, Settings, settings_folder};

mod waiting;

pub use waiting::flush as flush_waiting;

const DOWNLOADS: &str = "creations";
const RECORDS: &str = "creations.json";
const CALL_ID_LENGTH: usize = 26;
const FULL_VOLUME_PERCENT: u32 = 100;
const DEFAULT_RESOLUTION: &str = "720p";
const MAX_NAME_CHARS: usize = 40;
const STALE_PART_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const BUSY_RETRY: Duration = Duration::from_secs(2);
const RELEASE_ATTEMPTS: u32 = 50;
const RELEASE_DELAY: Duration = Duration::from_millis(100);
// The longest side and the look of the range that is sent to a model.
pub const SOURCE_EDGE: u32 = 1280;
const SOURCE_QUALITY: u32 = 70;
const SOURCE_AUDIO_BIT_RATE: u64 = 128_000;
const CUT_POLL: Duration = Duration::from_millis(50);
const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_MS: i64 = 1_000;
const DEFAULT_VIDEO_SECONDS: u32 = 5;
// A range this close to a clip's own is that clip.
const SAME_CLIP_MS: i64 = 40;
// A range longer than the clip by this much asks for a longer clip, not for a changed one.
const EXTENSION_FROM_MS: i64 = 500;
#[cfg(unix)]
const OWNER_ONLY: u32 = 0o600;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Video,
    Image,
    Music,
    Effect,
}

impl Kind {
    pub fn work(self) -> Work {
        match self {
            Self::Video => Work::CreateVideo,
            Self::Image => Work::Image,
            Self::Music => Work::Music,
            Self::Effect => Work::Sound,
        }
    }

    pub fn media_kind(self) -> MediaKind {
        match self {
            Self::Video => MediaKind::Video,
            Self::Image => MediaKind::Image,
            Self::Music | Self::Effect => MediaKind::Audio,
        }
    }
}

/// What the person or the agent asked for.
#[derive(Clone, Serialize, Deserialize)]
pub struct Order {
    pub kind: Kind,
    pub prompt: String,
    /// The request with what the app adds for the model, when it adds something. The person
    /// reads `prompt`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
    /// The length of a video, or the stated length of a sound; 0 when none is stated.
    pub seconds: u32,
    pub aspect_ratio: String,
    #[serde(skip)]
    pub first_frame: Option<Arc<Vec<u8>>>,
    #[serde(skip)]
    pub last_frame: Option<Arc<Vec<u8>>>,
    /// Set when the video changes a range that exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
    /// Where a sound effect goes: the playhead when it was ordered. A job that outlives the app
    /// only adds its sound to the media.
    #[serde(skip)]
    pub place: Option<Place>,
}

#[derive(Clone, Copy)]
pub struct Place {
    pub video_id: VideoId,
    pub frame: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Change {
    pub video_id: VideoId,
    /// The range that is sent, as the clip was.
    pub clip: Clip,
    pub source_seconds: u32,
    pub is_extension: bool,
    /// The result takes its place on the timeline; otherwise it is only added to the project.
    pub is_placed: bool,
    /// The person or the agent stopped the order: its file joins the media alone.
    #[serde(default)]
    pub is_stopped: bool,
    /// The person's words with what the model must leave alone.
    pub told: String,
    #[serde(skip)]
    pub before: Option<Arc<Project>>,
    /// The cut range; it lives only as long as the job.
    #[serde(skip)]
    source: Option<Arc<Vec<u8>>>,
    /// The sound of a range that went without it, for the result on this computer.
    #[serde(skip)]
    kept_sound: Option<Arc<Vec<u8>>>,
}

impl Change {
    /// Only after the person said yes to it: nothing an agent or a model writes gets here.
    pub fn allow_face_change(&mut self, prompt: &str) {
        self.told = format!("{prompt}. Keep speech unchanged.");
    }

    pub fn from_variant(video_id: VideoId, variant: &GeneratedVariant) -> Self {
        Self {
            video_id,
            clip: variant.original.clone(),
            source_seconds: 0,
            is_extension: variant.is_extension,
            is_placed: true,
            is_stopped: false,
            told: String::new(),
            before: None,
            source: None,
            kept_sound: None,
        }
    }

    pub fn new(
        project: Arc<Project>,
        video_id: VideoId,
        clip: Clip,
        is_extension: bool,
        is_placed: bool,
        prompt: &str,
    ) -> Option<Self> {
        let micros = project
            .video(video_id)?
            .frame_rate
            .frames_to_micros(clip.duration);

        Some(Self {
            video_id,
            clip,
            source_seconds: ((micros + MICROS_PER_SECOND - 1) / MICROS_PER_SECOND)
                .try_into()
                .ok()?,
            is_extension,
            is_placed,
            is_stopped: false,
            told: format!("{prompt}. Keep faces and speech unchanged."),
            before: Some(project),
            source: None,
            kept_sound: None,
        })
    }
}

impl Order {
    pub fn new(kind: Kind, prompt: String, aspect_ratio: &str) -> Self {
        Self {
            kind,
            prompt,
            told: None,
            seconds: 0,
            aspect_ratio: aspect_ratio.to_owned(),
            first_frame: None,
            last_frame: None,
            change: None,
            place: None,
        }
    }

    pub fn work(&self) -> Work {
        match self.change {
            Some(_) => Work::EditVideo,
            None => self.kind.work(),
        }
    }

    fn told(&self) -> &str {
        self.told.as_deref().unwrap_or(&self.prompt)
    }

    fn video_request<'a>(&'a self, model: &'a Model) -> VideoRequest<'a> {
        let resolution = model
            .resolutions
            .iter()
            .find(|resolution| *resolution == DEFAULT_RESOLUTION)
            .or_else(|| model.resolutions.first())
            .map_or(DEFAULT_RESOLUTION, String::as_str);

        let (seconds, task, source) = match &self.change {
            Some(change) => {
                // An edit keeps the length, so it asks for the shortest listed one that holds it.
                let seconds = if change.is_extension {
                    self.seconds
                } else if model.durations.is_empty() {
                    change.source_seconds
                } else {
                    let holds = model
                        .durations
                        .iter()
                        .copied()
                        .filter(|seconds| *seconds >= change.source_seconds);
                    holds.min().unwrap_or(change.source_seconds)
                };
                let task = if change.is_extension {
                    "extend"
                } else {
                    "edit"
                };
                let source = SourceVideo {
                    mp4: change.source.as_deref().map_or(&[], Vec::as_slice),
                    seconds: change.source_seconds,
                };
                (seconds, Some(task), Some(source))
            }
            None => (self.seconds, None, None),
        };

        VideoRequest {
            prompt: self
                .change
                .as_ref()
                .map_or_else(|| self.told(), |c| c.told.as_str()),
            seconds,
            resolution,
            aspect_ratio: Some(&self.aspect_ratio),
            task,
            first_frame_png: self.first_frame.as_deref().map(Vec::as_slice),
            last_frame_png: self.last_frame.as_deref().map(Vec::as_slice),
            source,
        }
    }

    fn sound_request(&self) -> SoundRequest<'_> {
        SoundRequest {
            prompt: self.told(),
            seconds: (self.seconds > 0).then_some(self.seconds),
        }
    }

    pub fn is_voiceover(&self) -> bool {
        self.kind == Kind::Effect && self.sound_request().is_voiceover()
    }

    fn image_reference(&self) -> Option<&[u8]> {
        self.first_frame.as_deref().map(Vec::as_slice)
    }

    fn image_request<'a>(&'a self, references_png: &'a [&'a [u8]]) -> ImageRequest<'a> {
        ImageRequest {
            prompt: self.told(),
            references_png,
            aspect_ratio: Some(&self.aspect_ratio),
        }
    }

    /// The price on the button; `None` when the model names no price for this.
    pub fn estimate(&self, model: &Model) -> Option<i64> {
        match self.kind {
            Kind::Video => model.estimate(self.video_request(model).usage()),
            Kind::Image => model.estimate(
                self.image_request(self.image_reference().as_slice())
                    .usage(),
            ),
            Kind::Music => model.estimate(
                MusicRequest {
                    prompt: self.told(),
                }
                .usage(),
            ),
            Kind::Effect => model.estimate(self.sound_request().usage()),
        }
    }

    pub fn fits_frames(&self, model: &Model) -> bool {
        // A picture request starts from a reference, not from the frames of a video.
        self.kind != Kind::Video
            || model.accepts_frames(self.first_frame.is_some(), self.last_frame.is_some())
    }

    pub fn quote(&self, model: &Model) -> Option<Quote> {
        Some(Quote {
            estimate: self.estimate(model)?,
            model_id: model.model_id.clone(),
            model_name: model.name.clone(),
            variants: 1,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    NoKey,
    NoKeychain,
    KeyRefused,
    Offline,
    Timeout,
    RateLimit,
    NoMoney,
    Refused,
    NoPrice,
    NoBudget,
    UnconfirmedPayment,
    BadFile,
    Busy,
    RecoveryUnreadable,
    SaveFailed,
    RemoveFailed,
    /// The person switched to advice only before the money was held.
    AdviceOnly,
    /// The model cannot be given the frames the request starts from.
    NoFrames,
    /// A result that cannot be fetched and may have been charged.
    Lost,
}

impl Problem {
    fn told(self) -> String {
        let told = match self {
            Self::NoKey | Self::NoKeychain => {
                "The person has not set up an OpenRouter key: ask them to, in Settings"
            }
            Self::KeyRefused => "OpenRouter refused the key: ask the person to check it",
            Self::Offline => "There is no network: tell the person",
            Self::Timeout => "The provider took too long and may charge: tell the person",
            Self::RateLimit => "OpenRouter asks to wait: try again later",
            Self::NoMoney => "There is no money on the OpenRouter key: tell the person",
            Self::Refused => "The model or the provider refused: tell the person",
            Self::NoPrice => "No price is known for this, so it is not bought: tell the person",
            Self::NoBudget => "The budget could not be checked: tell the person",
            Self::UnconfirmedPayment => {
                "A previous payment is unconfirmed, so spending is paused: tell the person"
            }
            Self::BadFile => "A file could not be read or written: tell the person",
            Self::Busy => "This job is already under way: do not order it again",
            Self::RecoveryUnreadable | Self::SaveFailed | Self::RemoveFailed => {
                "The app could not keep the record of this job: tell the person"
            }
            Self::AdviceOnly => {
                "The person wants advice only: nothing was bought. Do not try another way, offer \
                 it with suggest"
            }
            Self::Lost => {
                "The result is unavailable and may have been charged: tell the person, do not \
                 order it again"
            }
            Self::NoFrames => {
                "The video model does not take these frames: nothing was bought. Tell the person"
            }
        };

        told.into()
    }
}

impl From<ApiError> for Problem {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::KeyRefused => Self::KeyRefused,
            ApiError::Network | ApiError::BrokenStream => Self::Offline,
            ApiError::Timeout => Self::Timeout,
            ApiError::RateLimit => Self::RateLimit,
            ApiError::NoMoney => Self::NoMoney,
            ApiError::PriceExpired => Self::NoPrice,
            ApiError::Receipt => Self::NoBudget,
            ApiError::Barred => Self::AdviceOnly,
            _ => Self::Refused,
        }
    }
}

pub enum State {
    Running,
    CostIncreased {
        call_id: String,
        cost: i64,
        estimate: i64,
        is_sum: bool,
    },
    /// Waiting for the person's approval before sending.
    Ask {
        estimate_micro_dollars: i64,
        new_model: Option<String>,
    },
    /// Over a limit: nothing was sent.
    OverLimit {
        scope: Scope,
        offer: Box<AllowanceOffer>,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
        cheaper: Option<Quote>,
    },
    Failed {
        problem: Problem,
        cost_micro_dollars: i64,
        /// What was paid for is still there, so a retry costs nothing.
        is_kept: bool,
    },
    Done {
        media_id: MediaId,
        library_failed: bool,
        price_increased: Option<i64>,
        /// Why the result did not take its place and is only kept with the media.
        aside: Option<Aside>,
    },
    /// Waited on a card before a restart: nothing is bought until a press on the price.
    Restored {
        needs_files: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aside {
    ClipChanged,
    /// The clip holds another variant of the same change.
    OtherVariant,
    Locked(TrackKind, u32),
    /// The video was closed or deleted when the result arrived.
    NotOpen,
    AdviceOnly,
    /// The sound is longer than the video has left from its place.
    NoRoom,
}

impl Aside {
    /// The lock that refused a placement, if a lock did.
    pub fn locked(error: &OperationError) -> Option<Self> {
        match error {
            OperationError::LockedTrack(kind, index) => Some(Self::Locked(*kind, *index)),
            _ => None,
        }
    }
}

/// Whether "advice only" keeps what the agent asked for off the timeline and out of the budget.
fn is_held_by_advice(asked_by: Option<AskedBy>) -> bool {
    asked_by.is_some_and(|asked| settings::advice().refuses(asked.yes))
}

/// The message of the agent that a job is for.
#[derive(Clone, Copy)]
pub struct AskedBy {
    pub message_id: MessageId,
    /// The person's last yes to what this job does, for advice only.
    pub yes: Option<Yes>,
    pub skips_questions: Option<u64>,
}

impl Job {
    pub fn is_asked_by_agent(&self) -> bool {
        self.asked_by.is_some()
    }

    /// A restored card outlives its project: a new one in the same folder is not the same.
    pub fn belongs_to(&self, project_id: &str) -> bool {
        !matches!(self.state, State::Restored { .. }) || self.project_id == project_id
    }
}

pub struct Job {
    /// None for what the person started.
    asked_by: Option<AskedBy>,
    pub job_id: u64,
    pub order: Order,
    pub folder: PathBuf,
    pub state: State,
    project_id: String,
    pub task_id: String,
    pub thoroughness: Thoroughness,
    /// The call of the newest attempt, once money is reserved for a video.
    call_id: CallId,
    submission: Submission,
    task: Option<Task<()>>,
    quote: Option<Quote>,
    /// Videos this job is still to buy; above one, their money is held as a whole first.
    pub variants: u32,
    held: Option<Hold>,
    /// The first job of the order this one is a variant of; its own id otherwise.
    group: u64,
}

#[derive(Clone)]
pub struct Quote {
    pub model_id: String,
    pub model_name: String,
    pub estimate: i64,
    /// How many videos at this price were named to the person or the agent.
    pub variants: u32,
}

impl Job {
    /// What the whole job costs with the model of "Cheaper model", when that helps.
    pub fn cheaper_micro_dollars(&self) -> Option<i64> {
        let State::OverLimit { cheaper, .. } = &self.state else {
            return None;
        };
        let quote = cheaper.as_ref()?;

        Some(quote.estimate.saturating_mul(self.variants.into()))
    }

    /// The person pressed a button of this job, which is their yes to what it does.
    fn say_yes(&mut self) {
        if let Some(asked) = &mut self.asked_by {
            asked.yes = Some(settings::advice().yes());
        }
    }
}

impl Job {
    /// A press on a price: only that pays, and the switch says nothing more about this job.
    fn agree_to(&mut self, price_micro_dollars: Option<i64>) -> Option<Confirmation> {
        self.say_yes();
        if let Some(asked) = &mut self.asked_by {
            asked.skips_questions = None;
        }

        price_micro_dollars.map(|price| Confirmation::given_by_the_person(&self.task_id, price))
    }

    pub fn asks(&self) -> bool {
        matches!(
            self.state,
            State::Ask { .. }
                | State::OverLimit { .. }
                | State::CostIncreased { .. }
                | State::Restored { .. }
        )
    }

    /// The name of the model a new purchase would go to, when it is not the one agreed to.
    pub fn other_model<'a>(&self, quote: &'a Quote) -> Option<&'a str> {
        let agreed = self.quote.as_ref()?;
        (agreed.model_id != quote.model_id).then_some(quote.model_name.as_str())
    }

    fn is_over(&self) -> bool {
        matches!(self.state, State::Done { .. } | State::Failed { .. })
    }

    /// A paid file whose import failed: Retry or the next start brings it.
    fn is_kept(&self) -> bool {
        matches!(self.state, State::Failed { is_kept: true, .. })
    }

    /// What was agreed to for all the videos the job is still to buy.
    pub fn agreed_price(&self) -> Option<i64> {
        let quote = self.quote.as_ref()?;
        Some(total_price(quote.estimate, self.variants))
    }

    fn outcome(&self) -> Option<Result<(), String>> {
        match &self.state {
            State::Ask { .. }
            | State::OverLimit { .. }
            | State::CostIncreased { .. }
            | State::Restored { .. } => None,
            State::Running => self.submission.has_started().then_some(Ok(())),
            State::Done { .. } => Some(Ok(())),
            State::Failed { problem, .. } => Some(Err(problem.told())),
        }
    }
}

/// The sum that is held for `videos` videos at one price.
pub fn total_price(each_micro_dollars: i64, videos: u32) -> i64 {
    each_micro_dollars.saturating_mul(i64::from(videos))
}

impl Quote {
    /// Neither one video nor all of them may cost more than was named.
    fn covers(&self, model_id: &str, estimate: i64, variants: u32) -> bool {
        self.model_id == model_id
            && estimate <= self.estimate
            && total_price(estimate, variants) <= total_price(self.estimate, self.variants)
    }

    fn ask(&self, previous: Option<&Self>, variants: u32) -> State {
        State::Ask {
            estimate_micro_dollars: total_price(self.estimate, variants),
            new_model: previous
                .filter(|previous| previous.model_id != self.model_id)
                .map(|_| self.model_name.clone()),
        }
    }
}

type CallId = Arc<Mutex<Option<String>>>;

fn called(call_id: &CallId) -> Option<String> {
    call_id
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn set_called(call_id: &CallId, value: &str) {
    *call_id.lock().unwrap_or_else(PoisonError::into_inner) = Some(value.to_owned());
}

/// A paid call that must survive a restart, until its result is in the project.
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    call_id: String,
    order: Order,
    folder: PathBuf,
    project_id: String,
    task_id: String,
    model_id: String,
    #[serde(default)]
    imported: Option<Imported>,
    #[serde(default)]
    dismissed: bool,
    /// The message of the agent that ordered the job; none for what the person ordered.
    #[serde(default)]
    asked_by: Option<MessageId>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Imported {
    media: Media,
    cost: i64,
    library_failed: bool,
    #[serde(default)]
    price_increased: Option<i64>,
}

/// Whether a paid call can be made at all.
pub enum Access {
    Checking,
    NoKey,
    Offline,
    Ready(Arc<Catalog>),
}

struct Creations(Entity<Jobs>);

impl Global for Creations {}

type Stopping = Option<Task<std::io::Result<()>>>;

/// What a finished file of a job may do to the video now.
#[derive(Default)]
struct Placing {
    change: Option<Change>,
    place: Option<Place>,
    is_held: bool,
}

pub struct Jobs {
    pub list: Vec<Job>,
    pub access: Access,
    open: Option<(WeakEntity<Session>, AnyWindowHandle)>,
    next_job_id: u64,
    pub unanswered: Option<(String, i64)>,
    pub unanswered_failed: bool,
    pub payment_claimed: bool,
    checking_payment: bool,
    is_payment_stale: bool,
    /// What the file of waiting requests holds; none until it is read.
    saved_waiting: Option<Vec<waiting::Waiting>>,
}

pub fn init(cx: &mut App) {
    let jobs = cx.new(|cx| {
        let mut jobs = Jobs {
            list: Vec::new(),
            access: Access::Checking,
            open: None,
            next_job_id: 0,
            unanswered: None,
            unanswered_failed: false,
            payment_claimed: false,
            checking_payment: false,
            is_payment_stale: false,
            saved_waiting: None,
        };
        jobs.restore_waiting(cx);
        jobs.take_up_unfinished(cx);
        jobs.follow_later_prices(cx);
        jobs.refresh_payment(cx);
        jobs
    });
    cx.set_global(Creations(jobs));
}

pub fn jobs(cx: &App) -> Entity<Jobs> {
    cx.global::<Creations>().0.clone()
}

/// The person's choice of the settings, else the automatic one. A job is `Fast` only after "Cheaper
/// model", which passes the choice by. Not every editor can extend.
pub fn model_for<'a>(
    catalog: &'a Catalog,
    chosen: &BTreeMap<String, String>,
    order: &Order,
    thoroughness: Thoroughness,
) -> Option<&'a Model> {
    let model = if thoroughness == Thoroughness::Fast {
        catalog.automatic(order.work(), thoroughness)
    } else {
        account::model_for(catalog, chosen, order.work(), thoroughness)
    }?;
    let is_extension = order.change.as_ref().is_some_and(|c| c.is_extension);
    let extends = |model: &Model| model.tasks.iter().any(|task| task == "extend");
    if !is_extension || extends(model) {
        return Some(model);
    }

    catalog
        .for_work(Work::EditVideo)
        .filter(|model| extends(model))
        .min_by_key(|model| order.estimate(model).unwrap_or(i64::MAX))
}

/// The offer of the model of "Cheaper model"; none for a job that is on it already.
fn cheaper_quote(
    catalog: &Catalog,
    chosen: &BTreeMap<String, String>,
    order: &Order,
    thoroughness: Thoroughness,
) -> Option<Quote> {
    if thoroughness == Thoroughness::Fast {
        return None;
    }
    let model = model_for(catalog, chosen, order, Thoroughness::Fast)
        .filter(|model| order.fits_frames(model))?;

    order.quote(model)
}

fn is_cheaper_and_fits(total: i64, stopped_micro_dollars: i64, left_micro_dollars: i64) -> bool {
    total < stopped_micro_dollars && total <= left_micro_dollars
}

/// What an agent asked for, with all it takes to turn it into an order.
pub struct Asked {
    pub folder: PathBuf,
    pub project: Arc<Project>,
    pub video_id: VideoId,
    pub what: Creation,
    pub request: CreateRequest,
    pub chosen: BTreeMap<String, String>,
}

/// What the card of a suggested shot can say about buying it.
#[derive(Clone)]
pub enum Price {
    Loading,
    NoKey,
    Unknown,
    Known(Quote),
}

/// Not for the UI thread.
pub fn price_of(asked: Asked) -> Price {
    if let Err(Problem::NoKey | Problem::NoKeychain) = prepare() {
        return Price::NoKey;
    }

    order_of(asked).map_or(Price::Unknown, |(_, quote)| Price::Known(quote))
}

/// The order of an agent and its price. It renders and reads the disk: not for the UI thread.
pub fn order_of(asked: Asked) -> Result<(Order, Quote), String> {
    let Asked {
        folder,
        project,
        video_id,
        what,
        request,
        chosen,
    } = asked;
    let video = project.video(video_id).ok_or("The video is gone")?;
    let kind = match what {
        Creation::Video | Creation::VideoEdit => Kind::Video,
        Creation::Image => Kind::Image,
        Creation::Music => Kind::Music,
        Creation::Sound => Kind::Effect,
    };
    let aspect_ratio = aspect_ratio(video.width, video.height);
    let mut order = Order::new(kind, request.prompt.trim().to_owned(), aspect_ratio);
    let duration_ms = request.duration_ms;

    let source = request
        .source(what, &project)
        .map_err(|error| format!("{error:#}"))?
        .map(|(media, from_ms, to_ms)| {
            let ticks = media.time_base.micros_to_ticks(from_ms * MICROS_PER_MS);
            let rate = video.frame_rate;
            let frames = rate
                .micros_to_frames((to_ms - from_ms) * MICROS_PER_MS)
                .max(1);
            (
                media.media_id,
                media.time_base,
                ticks,
                frames,
                to_ms - from_ms,
            )
        });

    let change = match (what, source) {
        (Creation::VideoEdit, Some((media_id, time_base, ticks, frames, range_ms))) => {
            let slack = time_base
                .micros_to_ticks(SAME_CLIP_MS * MICROS_PER_MS)
                .unsigned_abs();
            let is_range = |clip: &&Clip| {
                clip.media_id == media_id
                    && clip.source_start.abs_diff(ticks) <= slack
                    && (clip.duration * i64::from(clip.speed_percent) / 100).abs_diff(frames) <= 1
            };
            // A variant of this range may fill its clip by now; the clip is still the one meant.
            let replaced = || {
                video
                    .generated_variants
                    .iter()
                    .filter(|saved| !saved.is_extension)
                    .map(|saved| &saved.original)
                    .find(|original| {
                        is_range(original)
                            && video
                                .clips
                                .iter()
                                .any(|clip| clip.clip_id == original.clip_id)
                    })
            };
            // The range of a clip of the video is that clip, with its place and color.
            let clip = video.clips.iter().find(is_range).or_else(replaced).cloned();
            let is_placed = clip.is_some();
            let clip = clip.unwrap_or_else(|| Clip::new(media_id, ticks, frames));
            let longer_ms = duration_ms.map_or(0, |duration_ms| duration_ms - range_ms);
            let is_extension = longer_ms > EXTENSION_FROM_MS;
            if is_extension {
                order.seconds = seconds_of(longer_ms);
            }
            Change::new(
                project.clone(),
                video_id,
                clip,
                is_extension,
                is_placed,
                &order.prompt,
            )
        }
        (Creation::Video | Creation::Image, Some((media_id, _, ticks, frames, _))) => {
            let mut shown = (*project).clone();
            for video in &mut shown.videos {
                if video.video_id == video_id {
                    video.clips = vec![Clip::new(media_id, ticks, frames)];
                }
            }
            let last = (what == Creation::Video && request.to_ms.is_some()).then_some(frames - 1);
            let at: Vec<i64> = [Some(0), last].into_iter().flatten().collect();
            let shown = Arc::new(shown);
            let mut pictures = frames_png(
                folder,
                shown,
                video_id,
                &at,
                SOURCE_EDGE,
                clean_video_pictures,
            )
            .map_err(|_| "Could not take the frame of from_media_id: check from_ms and to_ms")?
            .into_iter()
            .map(Arc::new);
            order.first_frame = pictures.next();
            order.last_frame = pictures.next();
            None
        }
        _ => None,
    };
    order.change = change;

    if kind == Kind::Video && order.change.is_none() {
        order.seconds = duration_ms.map_or(DEFAULT_VIDEO_SECONDS, seconds_of);
    } else if let Some(duration_ms) = duration_ms.filter(|_| kind != Kind::Video) {
        order.told = Some(format!(
            "{}. About {} seconds long.",
            order.prompt,
            seconds_of(duration_ms)
        ));
        if kind == Kind::Effect {
            order.seconds = seconds_of(duration_ms).min(MAX_SOUND_SECONDS);
        }
    }

    let catalog = prepare_catalog().map_err(|problem| problem.told())?;
    let model = model_for(&catalog, &chosen, &order, Thoroughness::Normal)
        .ok_or("No model can make this: tell the person")?;
    let is_listed_length = order.change.as_ref().is_none_or(|c| c.is_extension);
    if kind == Kind::Video && is_listed_length {
        let wanted = order.seconds;
        let nearest = model
            .durations
            .iter()
            .copied()
            .min_by_key(|seconds| seconds.abs_diff(wanted));
        order.seconds = nearest.unwrap_or(wanted);
    }
    if !order.fits_frames(model) {
        return Err(Problem::NoFrames.told());
    }
    let quote = order
        .quote(model)
        .ok_or("No price is known for this, or the clip is too long for the model: shorten it")?;

    Ok((order, quote))
}

fn seconds_of(duration_ms: i64) -> u32 {
    (duration_ms.max(0) as u64).div_ceil(1000) as u32
}

pub fn aspect_ratio(width: u32, height: u32) -> &'static str {
    match (width, height) {
        (width, height) if width == height => "1:1",
        (width, height) if width > height => "16:9",
        (width, height) if width * 5 == height * 4 => "4:5",
        _ => "9:16",
    }
}

/// What the agent is told about a job it started.
pub fn started(job_id: u64, total_micro_dollars: i64, variants: u32) -> String {
    let mut text = format!(
        "Job {job_id} started, estimated {}. It runs in the background and the app asks the person \
         first when the price is high. get_project shows its state.",
        dollars(total_micro_dollars)
    );
    if variants > 1 {
        text.push_str(&format!(
            " It makes {variants} variants, each a job of its own, paid for together."
        ));
    }
    text
}

// Only this range leaves the computer, with its place and color, and with its sound only if the
// timeline plays it. The second result is the sound of a silent range: it never leaves.
fn cut(folder: &Path, change: &Change, to: &Path) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    let before = change.before.as_deref().context("the clip is gone")?;
    let range = sent_range(before, change.video_id, &change.clip).context("the video is gone")?;
    let video = range
        .project
        .video(change.video_id)
        .context("the video is gone")?;
    let longest = video.width.max(video.height).max(SOURCE_EDGE);
    let side = |length: u32| length * SOURCE_EDGE / longest / 2 * 2;
    let settings = ExportSettings {
        content: if range.is_heard {
            Content::VideoWithSound
        } else {
            Content::VideoOnly
        },
        width: side(video.width),
        height: side(video.height),
        frame_rate: video.frame_rate,
        video_codec: VideoCodec::H264,
        audio_codec: AudioCodec::Aac,
        quality_percent: SOURCE_QUALITY,
        video_bit_rate: None,
        audio_bit_rate: SOURCE_AUDIO_BIT_RATE,
        is_hdr: false,
        is_loudness_even: false,
        still_frame: 0,
    };

    let project = Arc::new(range.project);
    let sent = render(folder, &project, change.video_id, settings.clone(), to)?;
    let kept = (!range.is_heard && !change.is_extension).then(|| {
        let settings = ExportSettings {
            content: Content::SoundOnly,
            ..settings
        };
        render(folder, &project, change.video_id, settings, to)
    });

    Ok((sent, kept.transpose()?))
}

fn render(
    folder: &Path,
    project: &Arc<Project>,
    video_id: VideoId,
    settings: ExportSettings,
    to: &Path,
) -> Result<Vec<u8>> {
    let export = ExportJob::start(
        folder.to_owned(),
        project.clone(),
        video_id,
        settings,
        to.to_owned(),
    )?;
    let status = loop {
        match export.status() {
            ExportStatus::Running { .. } => std::thread::sleep(CUT_POLL),
            status => break status,
        }
    };
    let rendered = match status {
        ExportStatus::Finished => std::fs::read(to).map_err(anyhow::Error::from),
        _ => Err(anyhow::anyhow!("cannot cut the range")),
    };
    let _ = std::fs::remove_file(to);

    rendered
}

/// The clip that shows the result of a change, in the place of the one that was sent.
pub fn version_clip(project: &Project, change: &Change, media: &Media) -> Option<Clip> {
    let rate = project.video(change.video_id)?.frame_rate;
    let length = media.time_base.ticks_to_micros(media.duration);
    let frames = rate.micros_to_frames(length).max(1);

    if !change.is_extension {
        // The picture's look is baked into the sent file; how it sounds stays with the clip.
        let duration = change.clip.duration.min(frames);
        return Some(Clip {
            clip_id: change.clip.clip_id,
            volume_percent: change.clip.volume_percent,
            is_muted: change.clip.is_muted,
            fade_in: change.clip.fade_in.min(duration),
            fade_out: change.clip.fade_out.min(duration),
            transition: change.clip.transition,
            ..Clip::new(media.media_id, 0, duration)
        });
    }

    // Some models return the source with the new part, some only the new part.
    let sent = i64::from(change.source_seconds) * MICROS_PER_SECOND;
    let skip = if length > sent + MICROS_PER_SECOND / 2 {
        rate.frames_to_micros(change.clip.duration)
    } else {
        0
    };
    let mut clip = Clip::new(
        media.media_id,
        0,
        (frames - rate.micros_to_frames(skip)).max(1),
    );
    clip.source_start = media.time_base.micros_to_ticks(skip);
    clip.volume_percent = change.clip.volume_percent;
    clip.is_muted = change.clip.is_muted;
    clip.fade_out = change.clip.fade_out.min(clip.duration);
    clip.transition = change.clip.transition;

    Some(clip)
}

/// Whether the clip is as another variant of this change left it, untouched since.
fn holds_variant(project: &Project, change: &Change) -> bool {
    let Some(video) = project.video(change.video_id) else {
        return false;
    };
    // An extension leaves the clip without its end and puts the new part after it.
    let before = Clip {
        fade_out: 0,
        transition: None,
        ..change.clip.clone()
    };

    video
        .generated_variants
        .iter()
        .filter(|saved| {
            saved.is_extension == change.is_extension
                && saved.original.clip_id == change.clip.clip_id
        })
        .filter_map(|saved| project.media(saved.media_id))
        .filter_map(|media| version_clip(project, change, media))
        .any(|left| {
            if !change.is_extension {
                return video.clips.contains(&left);
            }
            video.clips.windows(2).any(|pair| {
                // The new part got an id of its own when it was put there.
                let part = Clip {
                    clip_id: pair[1].clip_id,
                    ..left.clone()
                };
                pair[0] == before && pair[1] == part
            })
        })
}

/// A generated sound is speech: it goes on the timeline as voice, whole or not at all.
fn sound_at(project: &Project, place: Place, media: &Media) -> Option<Operation> {
    let video = project.video(place.video_id)?;
    let length = media
        .time_base
        .frames_covering(media.duration, video.frame_rate)
        .max(1);
    let (start, duration, track) = video.place_for_music(place.frame, length);
    // Speech cut at the end of the video would lose its last words.
    if duration < length {
        return None;
    }

    Some(Operation::AddMusic {
        video_id: place.video_id,
        music: MusicClip {
            music_id: MusicId::new(),
            media_id: media.media_id,
            start,
            duration,
            source_start: 0,
            volume_percent: FULL_VOLUME_PERCENT,
            fade_in: 0,
            fade_out: 0,
            track,
            keyframes: Vec::new(),
            anchor_clip_id: None,
            is_ducked: false,
            is_voice: true,
            is_denoised: false,
        },
    })
}

/// What a finished file does to the project: it is added, a change takes its place and a sound
/// goes to the timeline. With it, why the file did not take its place.
pub fn arrival(
    project: &Project,
    change: Option<&Change>,
    place: Option<Place>,
    media: Media,
) -> (Operation, Option<Aside>) {
    let added = Operation::AddMedia {
        media: media.clone(),
    };
    // A variant of a stopped order would be a step of the history after the stop.
    let change = change.filter(|change| !change.is_stopped);
    let Some(change) = change.filter(|change| project.video(change.video_id).is_some()) else {
        let sound = place.and_then(|place| sound_at(project, place, &media));
        let is_left_out = place.is_some() && sound.is_none();
        let operation = match sound {
            Some(sound) => Operation::Batch {
                operations: vec![added, sound],
            },
            None => added,
        };
        let is_placed = change.is_some_and(|change| change.is_placed);
        let aside = is_placed
            .then_some(Aside::NotOpen)
            .or(is_left_out.then_some(Aside::NoRoom));
        return (operation, aside);
    };
    let added = Operation::Batch {
        operations: vec![
            added,
            Operation::RememberVariant {
                video_id: change.video_id,
                variant: Box::new(GeneratedVariant {
                    media_id: media.media_id,
                    original: change.clip.clone(),
                    is_extension: change.is_extension,
                    layers: Default::default(),
                }),
            },
        ],
    };
    if !change.is_placed {
        return (added, None);
    }
    // A newer trim of the person wins: the result is only added.
    let is_changed = !is_as_sent(project, change.video_id, &change.clip);
    // A second extension would go in front of the first, also after a clip still as sent.
    if (is_changed || change.is_extension) && holds_variant(project, change) {
        return (added, Some(Aside::OtherVariant));
    }
    if is_changed {
        return (added, Some(Aside::ClipChanged));
    }

    let mut after = project.clone();
    let placed = added.apply(&mut after).and_then(|()| {
        let new = version_clip(&after, change, &media).ok_or(OperationError::NotFound("video"))?;
        if !change.is_extension {
            return place_result(&after, change.video_id, change.clip.clip_id, new);
        }
        let clips = &after
            .video(change.video_id)
            .ok_or(OperationError::NotFound("video"))?
            .clips;
        let index = clips
            .iter()
            .position(|clip| clip.clip_id == change.clip.clip_id)
            .ok_or(OperationError::NotFound("clip"))?;
        // What ends the clip now ends the new part, so the join stays a plain cut.
        let original = Clip {
            fade_out: 0,
            transition: None,
            ..clips[index].clone()
        };
        let mut steps = place_result(&after, change.video_id, change.clip.clip_id, original)?;
        steps.push(Operation::InsertClip {
            video_id: change.video_id,
            index: index + 1,
            clip: new,
        });

        Ok(steps)
    });

    match placed {
        Ok(steps) => {
            let operations = [added].into_iter().chain(steps).collect();
            (Operation::Batch { operations }, None)
        }
        Err(error) => (added, Aside::locked(&error)),
    }
}

pub struct Prepared {
    pub client: Client,
    pub ledger: Ledger,
}

// It reads the keychain and the disk: never on the UI thread.
pub fn prepare() -> Result<Prepared, Problem> {
    let key = read_key()
        .map_err(|_| Problem::NoKeychain)?
        .ok_or(Problem::NoKey)?;
    let client = account::client(Some(key)).map_err(|_| Problem::Offline)?;
    let ledger = account::ledger().map_err(|_| Problem::NoBudget)?;
    Ok(Prepared { client, ledger })
}

fn prepare_catalog() -> Result<Arc<Catalog>, Problem> {
    let prepared = prepare()?;
    account::catalog(&prepared.client)
        .map(Arc::new)
        .ok_or(Problem::Offline)
}

/// The money of a request moved, or with `None` a limit or a payment of any request.
pub struct SpendingChanged(pub Option<String>);

impl EventEmitter<SpendingChanged> for Jobs {}

/// The person accepted the charge of this call, on whichever card asked about it.
pub struct CostAccepted(pub String);

impl EventEmitter<CostAccepted> for Jobs {}

impl Jobs {
    pub fn refresh_payment(&mut self, cx: &mut Context<Self>) {
        // A check that runs now may have read the state of before.
        self.is_payment_stale = self.checking_payment;
        self.check_payment(None, cx);
    }

    fn follow_later_prices(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |jobs, cx| {
            let opened = cx.background_spawn(async { account::ledger() }).await;
            let Ok(ledger) = opened else {
                return;
            };
            loop {
                ledger.price_asked().await;
                if jobs.update(cx, Jobs::refresh_payment).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn count_payment(&mut self, call_id: String, cx: &mut Context<Self>) {
        if self
            .unanswered
            .as_ref()
            .is_some_and(|(id, _)| id == &call_id)
        {
            self.check_payment(Some(call_id), cx);
        }
    }

    fn check_payment(&mut self, count: Option<String>, cx: &mut Context<Self>) {
        if self.checking_payment {
            return;
        }
        self.checking_payment = true;
        cx.spawn(async move |jobs, cx| {
            let result = in_background(async move {
                let ledger = off_runtime(account::ledger)?;
                if let Some(call_id) = count {
                    ledger.count_unanswered_at_estimate(&call_id)?;
                }
                let mut next = ledger.unanswered_payment()?;
                if next.is_some()
                    && let Ok(Prepared { client, .. }) = off_runtime(prepare)
                {
                    while let Some((id, _)) = &next {
                        ledger.recover_payment(&client, id).await?;
                        let updated = ledger.unanswered_payment()?;
                        if updated == next {
                            break;
                        }
                        next = updated;
                    }
                }
                Ok::<_, anyhow::Error>(next)
            })
            .await;
            let _ = jobs.update(cx, |jobs, cx| {
                jobs.checking_payment = false;
                jobs.payment_claimed = matches!(&result, Some(Err(error))
                    if matches!(error.downcast_ref::<LedgerError>(), Some(LedgerError::PaymentLookup)));
                jobs.unanswered_failed = !jobs.payment_claimed && !matches!(result, Some(Ok(_)));
                if let Some(Ok(next)) = result {
                    jobs.unanswered = next;
                    cx.emit(SpendingChanged(None));
                }
                cx.notify();
                if std::mem::take(&mut jobs.is_payment_stale) {
                    jobs.check_payment(None, cx);
                }
            });
        })
        .detach();
    }

    pub fn submission(&self, job_id: u64) -> Option<Submission> {
        self.list
            .iter()
            .find(|job| job.job_id == job_id)
            .map(|job| job.submission.clone())
    }

    /// Looks up the key and the model list again, for the prices on the buttons.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |jobs, cx| {
            let prepared = cx.background_spawn(async { prepare_catalog() }).await;
            let _ = jobs.update(cx, |jobs, cx| {
                jobs.access = match prepared {
                    Ok(catalog) => Access::Ready(catalog),
                    Err(Problem::NoKey | Problem::NoKeychain) => Access::NoKey,
                    Err(_) => Access::Offline,
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// The jobs of a project, as `get_project` tells them.
    pub fn report(&self, folder: &Path) -> String {
        let lines: Vec<String> = self
            .list
            .iter()
            .filter(|job| job.folder == folder)
            .map(|job| {
                let state = match &job.state {
                    State::Running => "running".to_owned(),
                    State::Restored { needs_files: true } => {
                        "the person must choose its frames or clip and create it anew".to_owned()
                    }
                    State::Ask { .. } | State::Restored { .. } => {
                        "waits for the person's yes to the price".to_owned()
                    }
                    State::OverLimit { .. } => "stopped: over the budget".to_owned(),
                    State::CostIncreased { .. } => {
                        "stopped: a provider charge exceeded the estimate".to_owned()
                    }
                    State::Failed { .. } => "failed".to_owned(),
                    State::Done {
                        media_id,
                        aside: None,
                        ..
                    } => format!("done, media_id {media_id}"),
                    State::Done {
                        media_id,
                        aside: Some(Aside::AdviceOnly),
                        ..
                    } => format!(
                        "done, media_id {media_id}. The person wants advice only, so it is only \
                         in the media"
                    ),
                    State::Done {
                        media_id,
                        aside: Some(Aside::OtherVariant),
                        ..
                    } => format!(
                        "done, media_id {media_id}. The clip holds another variant of this \
                         change, so this one is only in the media"
                    ),
                    State::Done {
                        media_id,
                        aside: Some(Aside::Locked(kind, index)),
                        ..
                    } => format!(
                        "done, media_id {media_id}. It was not replaced: {}",
                        OperationError::LockedTrack(*kind, *index)
                    ),
                    State::Done {
                        media_id,
                        aside: Some(Aside::NotOpen),
                        ..
                    } => format!(
                        "done, media_id {media_id}. The video was not open, so the clip was not \
                         replaced"
                    ),
                    State::Done {
                        media_id,
                        aside: Some(Aside::ClipChanged),
                        ..
                    } => format!(
                        "done, media_id {media_id}. The clip changed, so it was not replaced"
                    ),
                    State::Done {
                        media_id,
                        aside: Some(Aside::NoRoom),
                        ..
                    } => format!(
                        "done, media_id {media_id}. It is longer than the video has left from the \
                         playhead, so it was not cut and is only in the media. Tell the person. \
                         add_sound places it, then set_audio with is_voice marks it as voice"
                    ),
                };
                format!("job {}: {state}", job.job_id)
            })
            .collect();
        if lines.is_empty() {
            return String::new();
        }

        format!("\nCreation jobs:\n{}", lines.join("\n"))
    }

    /// What became of an order; none while a job of it waits for the person or the send. The
    /// text of a success names the variants that failed.
    pub fn outcome(&self, job_id: u64) -> Option<Result<String, String>> {
        let jobs = self.list.iter().filter(|job| job.group == job_id);
        let results = jobs.map(Job::outcome).collect::<Option<Vec<_>>>()?;
        let count = results.len();
        let failed: Vec<_> = results.into_iter().filter_map(Result::err).collect();
        match failed.first() {
            None if count == 0 => Some(Err(
                "The person said no or the job was stopped. Nothing was made: do not order it \
                 again"
                    .into(),
            )),
            None => Some(Ok(String::new())),
            Some(why) if failed.len() == count => Some(Err(why.clone())),
            Some(why) => Some(Ok(format!(
                " {} of {count} variants were not made: {why}. The others were sent: do not \
                 order them again.",
                failed.len()
            ))),
        }
    }

    /// The jobs of one request.
    pub fn of_task<'a>(
        &'a self,
        folder: &'a Path,
        task_id: &'a str,
    ) -> impl Iterator<Item = &'a Job> {
        self.list
            .iter()
            .filter(move |job| job.folder == folder && job.task_id == task_id)
    }

    /// What was agreed to for all the variants of one order, which a new model can change.
    pub fn order_price(&self, job_id: u64) -> Option<i64> {
        let jobs = self.list.iter().filter(|job| job.group == job_id);
        jobs.map(Job::agreed_price).sum()
    }

    /// The editor on the screen: its project takes finished files through its history.
    pub fn opened(&mut self, session: &Entity<Session>, window: &Window) {
        self.open = Some((session.downgrade(), window.window_handle()));
    }

    pub fn start(
        &mut self,
        order: Order,
        quote: Quote,
        variants: u32,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let session = session.read(cx);
        let task_id = MessageId::new().to_string();
        let project_id = session.project().project_id.to_string();
        let folder = session.folder().to_owned();
        let order = Order {
            place: (order.kind == Kind::Effect).then(|| Place {
                video_id: session.video_id(),
                frame: session.playback.read(cx).frame(),
            }),
            ..order
        };
        self.start_for_task(
            (order, quote),
            None,
            folder,
            project_id,
            task_id,
            variants,
            None,
            Submission::default(),
            cx,
        )
    }

    /// `task_id` is what the per-task limit counts: one request of the person.
    #[allow(clippy::too_many_arguments)]
    pub fn start_for_task(
        &mut self,
        (order, quote): (Order, Quote),
        previous: Option<&Quote>,
        folder: PathBuf,
        project_id: String,
        task_id: String,
        variants: u32,
        asked_by: Option<AskedBy>,
        submission: Submission,
        cx: &mut Context<Self>,
    ) -> u64 {
        let job_id = self.add(order, folder, project_id, task_id);
        let is_unasked = asked_by.is_some_and(|asked| settings::is_unasked(asked.skips_questions));
        let needs_approval = !is_unasked
            && previous.is_some_and(|previous| {
                !previous.covers(&quote.model_id, quote.estimate, variants)
            });
        if let Some(job) = self.job_mut(job_id) {
            job.asked_by = asked_by;
            job.submission = submission;
            job.variants = variants;
            if needs_approval {
                job.state = quote.ask(previous, variants);
            }
            job.quote = Some(quote);
        }
        if needs_approval {
            cx.notify();
        } else {
            self.run(job_id, None, cx);
        }

        job_id
    }

    fn add(&mut self, order: Order, folder: PathBuf, project_id: String, task_id: String) -> u64 {
        self.next_job_id += 1;
        self.list.push(Job {
            asked_by: None,
            job_id: self.next_job_id,
            order,
            folder,
            state: State::Running,
            project_id,
            task_id,
            thoroughness: Thoroughness::Normal,
            call_id: Arc::default(),
            submission: Submission::default(),
            task: None,
            quote: None,
            variants: 1,
            held: None,
            group: self.next_job_id,
        });

        self.next_job_id
    }

    /// Why a job that asks the person nothing cannot go on without them.
    pub fn stopped_unasked(&self, job_id: u64) -> Option<&'static str> {
        let job = self.list.iter().find(|job| job.job_id == job_id)?;
        let asked = job.asked_by?;
        if !settings::is_unasked(asked.skips_questions) {
            return None;
        }
        match job.state {
            State::OverLimit { .. } => Some("the budget limit is reached"),
            State::CostIncreased { .. } => Some("the provider charged more than estimated"),
            _ => None,
        }
    }

    /// The new files of one request that were ordered as variants of each other.
    pub fn new_variants(&self, folder: &Path, task_id: &str) -> Vec<MediaId> {
        let is_one_of_several =
            |group: u64| self.list.iter().filter(|job| job.group == group).count() > 1;

        self.list
            .iter()
            .filter(|job| job.folder == folder && job.task_id == task_id)
            .filter(|job| job.order.change.is_none() && is_one_of_several(job.group))
            .filter_map(|job| match job.state {
                State::Done { media_id, .. } => Some(media_id),
                _ => None,
            })
            .collect()
    }

    fn job_mut(&mut self, job_id: u64) -> Option<&mut Job> {
        self.list.iter_mut().find(|job| job.job_id == job_id)
    }

    fn run(&mut self, job_id: u64, confirmation: Option<Confirmation>, cx: &mut Context<Self>) {
        let chosen = cx.global::<Settings>().models.clone();
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        job.state = State::Running;
        if job.variants > 1 {
            self.hold_variants(job_id, confirmation, chosen, cx);
            return;
        }
        let ownership = Ownership::default();
        let call = Call {
            asked_by: job.asked_by,
            ownership: ownership.clone(),
            chosen,
            job_id,
            order: job.order.clone(),
            folder: job.folder.clone(),
            project_id: job.project_id.clone(),
            task_id: job.task_id.clone(),
            thoroughness: job.thoroughness,
            call_id: job.call_id.clone(),
            submission: job.submission.clone(),
            confirmation,
            quote: job.quote.clone(),
            held: job.held.take(),
        };

        let call_id = job.call_id.clone();
        let folder = job.folder.clone();
        job.task = Some(cx.spawn(async move |jobs, cx| {
            let recovery_id = call_id.clone();
            let recovery_ownership = ownership.clone();
            let recovered = cx
                .background_spawn(async move {
                    let Some(call_id) = called(&recovery_id) else {
                        return Ok(None);
                    };
                    let downloads = downloads_folder().ok_or(Problem::BadFile)?;
                    let lock = claim_creation(&downloads, &call_id).ok_or(Problem::Busy)?;
                    let _ = recovery_ownership.set(lock);
                    record_of(&call_id).map_err(|_| Problem::RecoveryUnreadable)
                })
                .await;
            match recovered {
                Ok(Some(record)) => {
                    if record.dismissed {
                        let _ =
                            jobs.update(cx, |jobs, cx| jobs.stop(job_id, Stop::Gone, false, cx));
                        return;
                    }
                    let (is_placed, is_stopped) =
                        record.order.change.map_or((false, false), |change| {
                            (change.is_placed, change.is_stopped)
                        });
                    let _ = jobs.update(cx, |jobs, _| {
                        if let Some(change) = jobs
                            .job_mut(job_id)
                            .and_then(|job| job.order.change.as_mut())
                        {
                            change.is_placed &= is_placed;
                            change.is_stopped |= is_stopped;
                        }
                    });
                    if let Some(imported) = record.imported {
                        let _ = jobs.update(cx, |jobs, cx| {
                            jobs.finish(job_id, folder, imported, ownership, cx)
                        });
                        return;
                    }
                }
                Err(problem) => {
                    let _ = jobs.update(cx, |jobs, cx| {
                        jobs.stop(job_id, Stop::Failed(problem, 0), true, cx)
                    });
                    return;
                }
                Ok(None) => {}
            }
            let prepared = cx
                .background_spawn(async move {
                    let prepared = prepare()?;
                    let mut call = call;
                    let catalog = if called(&call.call_id).is_none() {
                        Some(account::catalog(&prepared.client).ok_or(Problem::Offline)?)
                    } else {
                        None
                    };
                    call.cut_source()?;
                    Ok((prepared, catalog, call))
                })
                .await;
            let finished = match prepared {
                Ok((prepared, catalog, call)) => {
                    let cheaper = catalog.as_ref().and_then(|catalog| {
                        cheaper_quote(catalog, &call.chosen, &call.order, call.thoroughness)
                    });
                    in_background(call.make(prepared, catalog))
                        .await
                        .unwrap_or(Err(Stop::Failed(Problem::Refused, 0)))
                        .map_err(|stop| stop.with_cheaper(cheaper, 1))
                }
                Err(problem) => Err(Stop::Failed(problem, 0)),
            };
            let finished = match finished {
                Ok(made) => {
                    let ownership = ownership.clone();
                    cx.background_spawn(async move {
                        let _ownership = ownership;
                        keep(made)
                    })
                    .await
                }
                Err(stop) => Err(stop),
            };

            match finished {
                Ok((folder, imported)) => {
                    let _ = jobs.update(cx, |jobs, cx| {
                        jobs.finish(job_id, folder, imported, ownership, cx)
                    });
                }
                Err(stop) => {
                    let is_kept = cx
                        .background_spawn(async move {
                            called(&call_id).is_some_and(|call_id| {
                                !matches!(record_of(&call_id), Ok(None))
                                    || !account::ledger()
                                        .ok()
                                        .and_then(|ledger| ledger.was_free(&call_id).ok())
                                        .unwrap_or(false)
                            })
                        })
                        .await;
                    let _ = jobs.update(cx, |jobs, cx| jobs.stop(job_id, stop, is_kept, cx));
                }
            }
        }));
        cx.notify();
    }

    fn hold_variants(
        &mut self,
        job_id: u64,
        confirmation: Option<Confirmation>,
        chosen: BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        let count = job.variants;
        let call = Call {
            asked_by: job.asked_by,
            ownership: Ownership::default(),
            chosen,
            job_id,
            order: job.order.clone(),
            folder: job.folder.clone(),
            project_id: job.project_id.clone(),
            task_id: job.task_id.clone(),
            thoroughness: job.thoroughness,
            call_id: job.call_id.clone(),
            submission: job.submission.clone(),
            confirmation,
            quote: job.quote.clone(),
            held: None,
        };
        job.task = Some(cx.spawn(async move |jobs, cx| {
            let holds = in_background(call.hold(count))
                .await
                .unwrap_or(Err(Stop::Failed(Problem::Refused, 0)));
            let _ = jobs.update(cx, |jobs, cx| match holds {
                Ok(holds) => jobs.start_variants(job_id, holds, cx),
                Err(stop) => jobs.stop(job_id, stop, false, cx),
            });
        }));
        cx.notify();
    }

    // Each variant is a job of its own from here: it stops, fails and resumes alone.
    fn start_variants(&mut self, job_id: u64, holds: Vec<Hold>, cx: &mut Context<Self>) {
        let mut holds = holds.into_iter();
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        job.variants = 1;
        job.held = holds.next();
        let order = job.order.clone();
        let folder = job.folder.clone();
        let project_id = job.project_id.clone();
        let task_id = job.task_id.clone();
        let asked_by = job.asked_by;
        let quote = job.quote.clone();
        let thoroughness = job.thoroughness;

        let mut job_ids = vec![job_id];
        for hold in holds {
            let sibling = self.add(
                order.clone(),
                folder.clone(),
                project_id.clone(),
                task_id.clone(),
            );
            if let Some(job) = self.job_mut(sibling) {
                job.group = job_id;
                job.asked_by = asked_by;
                job.quote = quote.clone();
                job.thoroughness = thoroughness;
                job.held = Some(hold);
            }
            job_ids.push(sibling);
        }
        for job_id in job_ids {
            self.run(job_id, None, cx);
        }
    }

    fn stop(&mut self, job_id: u64, stop: Stop, is_kept: bool, cx: &mut Context<Self>) {
        if matches!(stop, Stop::Failed(..)) {
            self.refresh_payment(cx);
        }
        if let Some(job) = self.job_mut(job_id) {
            cx.emit(SpendingChanged(Some(job.task_id.clone())));
        }
        if matches!(stop, Stop::Gone) {
            self.list.retain(|job| job.job_id != job_id);
        } else if let Some(job) = self.job_mut(job_id) {
            // Nothing was sent: a job that remembers its call is never bought again.
            if matches!(
                stop,
                Stop::CostIncreased { .. } | Stop::OverLimit { .. } | Stop::Ask(_)
            ) {
                job.call_id = Arc::default();
            }
            job.state = match stop {
                Stop::CostIncreased {
                    call_id,
                    cost,
                    estimate,
                    is_sum,
                } => State::CostIncreased {
                    call_id,
                    cost,
                    estimate,
                    is_sum,
                },
                Stop::Ask(estimate_micro_dollars) => State::Ask {
                    estimate_micro_dollars,
                    new_model: None,
                },
                Stop::QuoteChanged(quote) => {
                    let state = quote.ask(job.quote.as_ref(), job.variants);
                    job.quote = Some(quote);
                    state
                }
                Stop::OverLimit {
                    scope,
                    offer,
                    left_micro_dollars,
                    estimate_micro_dollars,
                    cheaper,
                } => State::OverLimit {
                    scope,
                    offer,
                    left_micro_dollars,
                    estimate_micro_dollars,
                    cheaper,
                },
                Stop::Failed(problem, cost_micro_dollars) => State::Failed {
                    problem,
                    cost_micro_dollars,
                    is_kept,
                },
                Stop::Gone => return,
            };
        }
        cx.notify();
    }

    fn finish(
        &mut self,
        job_id: u64,
        folder: PathBuf,
        mut imported: Imported,
        ownership: Ownership,
        cx: &mut Context<Self>,
    ) {
        imported.media.is_generated = true;
        let open = self.open.clone().and_then(|(session, window)| {
            let session = session.upgrade()?;
            (session.read(cx).folder() == folder).then_some((session, window))
        });
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        cx.emit(SpendingChanged(Some(job.task_id.clone())));
        let project_id = job.project_id.clone();
        let asked_by = job.asked_by.map(|asked| asked.message_id);
        let submission = job.submission.clone();
        let is_video = job.order.kind == Kind::Video;
        let call_id = called(&job.call_id);
        let media_id = imported.media.media_id;
        cx.spawn(async move |jobs, cx| {
            let was_open = open.is_some();
            let mut aside = None;
            if let Some((session, window)) = open {
                let media = imported.media.clone();
                let not_placed = window.update(cx, |_, window, cx| {
                    // Asked here and not earlier: a stop may have come since.
                    let placing = jobs
                        .upgrade()
                        .map(|jobs| jobs.read(cx).placing(job_id))
                        .unwrap_or_default();
                    let not_placed = session.update(cx, |session, cx| {
                        if session.project().media(media_id).is_some() {
                            return None;
                        }
                        let change = placing.change.as_ref();
                        session.add_created(media, change, placing.place, asked_by, window, cx)
                    });
                    placing.is_held.then_some(Aside::AdviceOnly).or(not_placed)
                });
                aside = not_placed.ok().flatten();
            }
            let closed = if was_open {
                Placing::default()
            } else {
                jobs.update(cx, |jobs, _| jobs.placing(job_id))
                    .unwrap_or_default()
            };
            if closed.is_held {
                aside = Some(Aside::AdviceOnly);
            }
            let is_missed = !was_open && closed.change.as_ref().is_some_and(|c| c.is_placed);
            let stopped = submission.clone();
            let to = folder.clone();
            let media = imported.media.clone();
            let save_ownership = ownership.clone();
            let result = cx
                .background_spawn(async move {
                    let _ownership = save_ownership;
                    let is_added_now = if was_open {
                        crate::session::write_waiting();
                        false
                    } else {
                        crate::session::add_to_closed(
                            &to,
                            &project_id,
                            media,
                            closed.change.as_ref(),
                            asked_by,
                            &stopped,
                        )?
                    };
                    if load_project(&to)?.media(media_id).is_none() {
                        return Err(StorageError::Io(std::io::Error::other(
                            "created media was not saved",
                        )));
                    }
                    #[cfg(unix)]
                    std::fs::File::open(&to)?.sync_all()?;
                    if let Some(call_id) = call_id {
                        if is_video {
                            account::ledger()
                                .and_then(|ledger| {
                                    ledger.complete_video(&call_id).map_err(Into::into)
                                })
                                .map_err(|_| {
                                    std::io::Error::other("cannot complete the video receipt")
                                })?;
                        }
                        remove_record(&call_id)?;
                    }
                    Ok(is_added_now)
                })
                .await;
            if matches!(result, Err(StorageError::AlreadyOpen)) {
                cx.background_executor().timer(BUSY_RETRY).await;
                let _ = jobs.update(cx, |jobs, cx| {
                    jobs.finish(job_id, folder, imported, ownership, cx)
                });
                return;
            }
            let _ = jobs.update(cx, |jobs, cx| {
                if let Some(job) = jobs.job_mut(job_id) {
                    job.state = if let Ok(is_added_now) = result {
                        State::Done {
                            media_id,
                            aside: aside
                                .or((is_missed && is_added_now && !submission.is_stopped())
                                    .then_some(Aside::NotOpen)),
                            library_failed: imported.library_failed,
                            price_increased: imported.price_increased,
                        }
                    } else {
                        State::Failed {
                            problem: Problem::SaveFailed,
                            cost_micro_dollars: imported.cost,
                            is_kept: true,
                        }
                    };
                }
                jobs.refresh_payment(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn placing(&self, job_id: u64) -> Placing {
        let Some(job) = self.list.iter().find(|job| job.job_id == job_id) else {
            return Placing::default();
        };
        let mut change = job.order.change.clone();
        let mut place = job.order.place;
        let is_held = is_held_by_advice(job.asked_by)
            && (place.is_some() || change.as_ref().is_some_and(|change| change.is_placed));
        if is_held {
            place = None;
            if let Some(change) = &mut change {
                change.is_placed = false;
            }
        }

        Placing {
            change,
            place,
            is_held,
        }
    }

    /// The person's yes to the price the job stopped on.
    pub fn allow(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        if let State::Ask {
            estimate_micro_dollars,
            ..
        } = job.state
        {
            let yes = job.agree_to(Some(estimate_micro_dollars));
            self.run(job_id, yes, cx);
        }
    }

    pub fn raise_limit(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        let accept = match &job.state {
            State::OverLimit { offer, .. } => Ok(offer.clone()),
            State::CostIncreased { call_id, cost, .. } => Err((call_id.clone(), *cost)),
            _ => return,
        };
        let accepted_call = accept.as_ref().err().map(|(call_id, _)| call_id.clone());
        // The card named a price: another model or price asks again.
        let yes = job.agree_to(job.agreed_price());
        job.state = State::Running;
        cx.notify();

        cx.spawn(async move |jobs, cx| {
            let raised = cx
                .background_spawn(async move {
                    let ledger = account::ledger()?;
                    match accept {
                        Ok(offer) => {
                            raise(&ledger, &offer)?;
                        }
                        Err((call_id, cost)) => {
                            ledger.accept_cost_chosen_by_the_person(&call_id, cost)?
                        }
                    }
                    anyhow::Ok(())
                })
                .await;
            let _ = jobs.update(cx, |jobs, cx| match raised {
                Ok(()) => {
                    // The line under the chat shows the new limit at once.
                    if let Some(job) = jobs.job_mut(job_id) {
                        cx.emit(SpendingChanged(Some(job.task_id.clone())));
                    }
                    jobs.run(job_id, yes, cx);
                    if let Some(call_id) = accepted_call {
                        jobs.cost_accepted(&call_id, cx);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot raise the limit");
                    jobs.stop(job_id, Stop::Failed(Problem::NoBudget, 0), false, cx);
                }
            });
        })
        .detach();
    }

    /// The other jobs that charge stopped now ask for their own price: nothing is bought for
    /// them without a press.
    pub fn cost_accepted(&mut self, accepted_call_id: &str, cx: &mut Context<Self>) {
        for job in &mut self.list {
            if matches!(&job.state, State::CostIncreased { call_id, .. } if call_id == accepted_call_id)
                && let Some(quote) = &job.quote
            {
                job.state = quote.ask(None, job.variants);
            }
        }
        cx.emit(CostAccepted(accepted_call_id.to_owned()));
        cx.notify();
    }

    pub fn close_price_note(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if let Some(Job {
            state: State::Done {
                price_increased, ..
            },
            ..
        }) = self.job_mut(job_id)
        {
            *price_increased = None;
            cx.notify();
        }
    }

    pub fn use_cheaper_model(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.job_mut(job_id)
            && let State::OverLimit {
                cheaper: Some(quote),
                ..
            } = &job.state
        {
            // The button showed this price, so it is what the person agreed to.
            job.quote = Some(quote.clone());
            job.thoroughness = Thoroughness::Fast;
            let yes = job.agree_to(job.agreed_price());
            self.run(job_id, yes, cx);
        }
    }

    /// What was paid for is only fetched and imported. With nothing kept this is a new
    /// purchase, which the button says with its price.
    pub fn retry(&mut self, job_id: u64, quote: Option<Quote>, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        let State::Failed {
            is_kept, problem, ..
        } = job.state
        else {
            return;
        };
        if matches!(problem, Problem::Lost) {
            return;
        }
        // Fetching what was paid for buys nothing; buying again is a press on the shown price.
        let yes = if is_kept {
            job.say_yes();
            None
        } else {
            job.quote = quote;
            job.call_id = Arc::default();
            if job.submission.has_started() {
                job.submission = Submission::default();
            }
            job.agree_to(job.agreed_price())
        };
        self.run(job_id, yes, cx);
    }

    /// The person stopped a request: what is not sent yet is not bought, and what is on its way
    /// does not change the video.
    pub fn stop_request(&mut self, task_id: &str, cx: &mut Context<Self>) -> Stopping {
        self.stop_jobs(|job| job.task_id == task_id, cx)
    }

    /// Stops one job of this project by the same rule. The first value says that it was sent
    /// already, so it is still on its way.
    pub fn cancel(
        &mut self,
        job_id: u64,
        folder: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(bool, Stopping), &'static str> {
        let job = self
            .list
            .iter()
            .find(|job| job.job_id == job_id && job.folder == folder)
            .ok_or("This project has no such job; get_project lists them")?;
        if job.is_over() && !job.is_kept() {
            return Err("The job is over already, so there is nothing to stop");
        }
        let saved = self.stop_jobs(|job| job.job_id == job_id, cx);
        let is_sent = self.list.iter().any(|job| job.job_id == job_id);

        Ok((is_sent, saved))
    }

    fn stop_jobs(&mut self, is_chosen: impl Fn(&Job) -> bool, cx: &mut Context<Self>) -> Stopping {
        let mut placements = Vec::new();
        self.list.retain_mut(|job| {
            if !is_chosen(job) || job.is_over() && !job.is_kept() {
                return true;
            }
            job.submission.stop();
            let is_sent = job.is_kept() || job.submission.has_started();
            if is_sent {
                job.order.place = None;
            }
            if is_sent && let Some(change) = &mut job.order.change {
                change.is_placed = false;
                change.is_stopped = true;
                if let Some(call_id) = called(&job.call_id) {
                    placements.push(call_id);
                }
            }
            if !is_sent {
                cx.emit(SpendingChanged(Some(job.task_id.clone())));
            }
            is_sent
        });
        cx.notify();
        if placements.is_empty() {
            return None;
        }
        Some(cx.background_spawn(async move {
            change_records(|records| {
                for record in records
                    .iter_mut()
                    .filter(|record| placements.contains(&record.call_id))
                {
                    if let Some(change) = &mut record.order.change {
                        change.is_placed = false;
                        change.is_stopped = true;
                    }
                }
            })
        }))
    }

    /// Ends a job for good. A paid video is given up: the app asks before this.
    pub fn discard(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.list.iter().position(|job| job.job_id == job_id) else {
            return;
        };
        let job = &mut self.list[index];
        job.submission.stop();
        drop(job.task.take());

        let Some(call_id) = called(&job.call_id) else {
            self.list.remove(index);
            cx.notify();
            return;
        };
        cx.spawn(async move |jobs, cx| {
            let dismissed = cx.background_spawn(async move { give_up(&call_id) }).await;
            let _ = jobs.update(cx, |jobs, cx| {
                if dismissed {
                    jobs.stop(job_id, Stop::Gone, false, cx);
                } else {
                    jobs.stop(job_id, Stop::Failed(Problem::RemoveFailed, 0), true, cx);
                }
            });
        })
        .detach();
    }

    fn take_up_unfinished(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |jobs, cx| {
            let records = cx
                .background_spawn(async {
                    sweep_parts();
                    read_records()
                })
                .await;
            let Ok(records) = records else {
                tracing::warn!("cannot read creation records");
                return;
            };
            let _ = jobs.update(cx, |jobs, cx| {
                for record in records.into_iter().filter(|record| !record.dismissed) {
                    let job_id = jobs.add(
                        record.order,
                        record.folder,
                        record.project_id,
                        record.task_id,
                    );
                    if let Some(job) = jobs.job_mut(job_id) {
                        // A yes of the last run does not outlive it.
                        job.asked_by = record.asked_by.map(|message_id| AskedBy {
                            message_id,
                            yes: None,
                            skips_questions: None,
                        });
                        set_called(&job.call_id, &record.call_id);
                        job.submission.start();
                    }
                    jobs.run(job_id, None, cx);
                }
            });
        })
        .detach();
    }
}

enum Stop {
    CostIncreased {
        call_id: String,
        cost: i64,
        estimate: i64,
        is_sum: bool,
    },
    Ask(i64),
    QuoteChanged(Quote),
    OverLimit {
        scope: Scope,
        offer: Box<AllowanceOffer>,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
        cheaper: Option<Quote>,
    },
    Failed(Problem, i64),
    /// There is nothing left of the job.
    Gone,
}

impl From<LedgerError> for Stop {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::CostIncreased {
                call_id,
                cost,
                estimate,
                is_sum,
            } => Self::CostIncreased {
                call_id,
                cost,
                estimate,
                is_sum,
            },
            LedgerError::NeedsConfirmation {
                estimate_micro_dollars,
                ..
            } => Self::Ask(estimate_micro_dollars),
            LedgerError::OverLimit {
                scope,
                offer,
                left_micro_dollars,
                estimate_micro_dollars,
            } => Self::OverLimit {
                scope,
                offer,
                left_micro_dollars,
                estimate_micro_dollars,
                cheaper: None,
            },
            LedgerError::NoPrice => Self::Failed(Problem::NoPrice, 0),
            LedgerError::UnconfirmedPayment => Self::Failed(Problem::UnconfirmedPayment, 0),
            _ => Self::Failed(Problem::NoBudget, 0),
        }
    }
}

impl Stop {
    fn with_cheaper(mut self, offered: Option<Quote>, variants: u32) -> Self {
        if let Self::OverLimit {
            left_micro_dollars,
            estimate_micro_dollars,
            cheaper,
            ..
        } = &mut self
        {
            *cheaper = offered.filter(|quote| {
                let total = quote.estimate.saturating_mul(variants.into());
                is_cheaper_and_fits(total, *estimate_micro_dollars, *left_micro_dollars)
            });
        }

        self
    }
}

/// One attempt of a job, with all it needs off the UI thread.
type Ownership = Arc<OnceLock<std::fs::File>>;

struct Call {
    asked_by: Option<AskedBy>,
    ownership: Ownership,
    chosen: BTreeMap<String, String>,
    job_id: u64,
    order: Order,
    folder: PathBuf,
    project_id: String,
    task_id: String,
    thoroughness: Thoroughness,
    call_id: CallId,
    submission: Submission,
    confirmation: Option<Confirmation>,
    quote: Option<Quote>,
    /// Money already held for this attempt, as one of several variants.
    held: Option<Hold>,
}

/// A paid file that is downloaded and not yet checked.
struct Made {
    download: PathBuf,
    order: Order,
    folder: PathBuf,
    model_id: String,
    cost_micro_dollars: i64,
    /// `None` while `cost_micro_dollars` is only an estimate.
    confirmed_cost_micro_dollars: Option<i64>,
    price_increased: Option<i64>,
    call_id: String,
}

impl Call {
    // It renders, so it is not for the thread of the paid calls.
    fn cut_source(&mut self) -> Result<(), Problem> {
        if called(&self.call_id).is_some() {
            return Ok(());
        }
        let Some(change) = self.order.change.as_mut().filter(|c| c.source.is_none()) else {
            return Ok(());
        };
        let downloads = downloads_folder().ok_or(Problem::BadFile)?;
        std::fs::create_dir_all(&downloads).map_err(|_| Problem::BadFile)?;
        let to = downloads.join(format!("{}-{}-source.mp4", std::process::id(), self.job_id));
        let (source, kept_sound) = cut(&self.folder, change, &to).map_err(|error| {
            tracing::warn!(error = format!("{error:#}"), "cannot cut the range");
            Problem::BadFile
        })?;
        change.source = Some(Arc::new(source));
        change.kept_sound = kept_sound.map(Arc::new);

        Ok(())
    }

    async fn make(mut self, prepared: Prepared, catalog: Option<Catalog>) -> Result<Made, Stop> {
        let downloads = downloads_folder().ok_or(Stop::Failed(Problem::BadFile, 0))?;
        off_runtime(|| std::fs::create_dir_all(&downloads))
            .map_err(|_| Stop::Failed(Problem::BadFile, 0))?;

        // A job that made a call is never bought again from here: it fetches, or it stops.
        if let Some(call_id) = called(&self.call_id) {
            let record = off_runtime(|| record_of(&call_id))
                .map_err(|_| Stop::Failed(Problem::RecoveryUnreadable, 0))?;
            let Some(record) = record else {
                let cost = prepared.ledger.cost_of(&call_id).unwrap_or_default();
                return Err(Stop::Failed(Problem::Lost, cost));
            };
            return resume(record, prepared, &downloads).await;
        }

        let Prepared { client, ledger } = prepared;
        let catalog = catalog.ok_or(Stop::Failed(Problem::NoPrice, 0))?;
        let model = self.model_to_buy_from(&catalog)?;
        let held = self.held.take();
        let mut unasked = self.unasked();
        let (task_id, project_id) = (&self.task_id, &self.project_id);
        let mut confirmation = unasked.as_mut().or(self.confirmation.as_mut());
        let call_id;
        let download;

        let sent = match self.order.kind {
            Kind::Video => {
                let request = self.order.video_request(model);
                let reserved = match held {
                    Some(held) => held.take(model, request)?,
                    None => {
                        let reserve = || {
                            let yes = confirmation.as_deref_mut();
                            ledger.reserve_for(task_id, project_id, model, request, yes)
                        };
                        ledger.after_sounds(reserve).await?
                    }
                };
                call_id = reserved.call_id().to_owned();
                download = downloads.join(&call_id);
                let reserved = off_runtime(|| {
                    self.note(reserved, catalog.fetched_at, &model.model_id, &downloads)
                })?;
                client.video(reserved, &download).await
            }
            Kind::Image => {
                let reference = self.order.image_reference();
                let request = self.order.image_request(reference.as_slice());
                let reserved = ledger
                    .after_sounds(|| {
                        let yes = confirmation.as_deref_mut();
                        ledger.reserve_for(task_id, project_id, model, request, yes)
                    })
                    .await?;
                call_id = reserved.call_id().to_owned();
                let reserved = off_runtime(|| {
                    self.note(reserved, catalog.fetched_at, &model.model_id, &downloads)
                })?;
                download = downloads.join(&call_id);
                client.image(reserved, &download).await
            }
            Kind::Music => {
                let request = MusicRequest {
                    prompt: self.order.told(),
                };
                let reserved = ledger
                    .after_sounds(|| {
                        let yes = confirmation.as_deref_mut();
                        ledger.reserve_for(task_id, project_id, model, request, yes)
                    })
                    .await?;
                call_id = reserved.call_id().to_owned();
                let reserved = off_runtime(|| {
                    self.note(reserved, catalog.fetched_at, &model.model_id, &downloads)
                })?;
                download = downloads.join(&call_id);
                client.music(reserved, &download).await
            }
            Kind::Effect => {
                let request = self.order.sound_request();
                let reserved = ledger
                    .after_sounds(|| {
                        let yes = confirmation.as_deref_mut();
                        ledger.reserve_for(task_id, project_id, model, request, yes)
                    })
                    .await?;
                call_id = reserved.call_id().to_owned();
                let reserved = off_runtime(|| {
                    self.note(reserved, catalog.fetched_at, &model.model_id, &downloads)
                })?;
                download = downloads.join(&call_id);
                client.sound(reserved, &download).await
            }
        };

        finished(
            sent,
            &ledger,
            self.order,
            self.folder,
            model.model_id.clone(),
            download,
            call_id,
        )
    }

    /// The model to buy from now, if the job may still pay what was quoted.
    fn model_to_buy_from<'a>(&self, catalog: &'a Catalog) -> Result<&'a Model, Stop> {
        let model = model_for(catalog, &self.chosen, &self.order, self.thoroughness)
            .ok_or(Stop::Failed(Problem::NoPrice, 0))?;
        let current = self
            .order
            .quote(model)
            .ok_or(Stop::Failed(Problem::NoPrice, 0))?;
        if self.unasked().is_none()
            && !self
                .quote
                .as_ref()
                .is_some_and(|quote| quote.covers(&current.model_id, current.estimate, 1))
        {
            return Err(Stop::QuoteChanged(current));
        }
        // Another thoroughness can pick a model that was not asked at the start.
        if !self.order.fits_frames(model) {
            return Err(Stop::Failed(Problem::NoFrames, 0));
        }
        // Asked right before the money is held: preparing can take long.
        if is_held_by_advice(self.asked_by) {
            return Err(Stop::Failed(Problem::AdviceOnly, 0));
        }

        Ok(model)
    }

    // Read right before the money is held: the switch works at once.
    fn unasked(&self) -> Option<Confirmation> {
        let sent = self.asked_by?.skips_questions;
        settings::is_unasked(sent).then(|| {
            Confirmation::questions_turned_off(&self.task_id, move || settings::is_unasked(sent))
        })
    }

    /// Whether the switch went on for a job that passed without a question, with nobody's yes.
    fn must_ask_now(&self) -> bool {
        self.confirmation.is_none()
            && self.unasked().is_none()
            && self
                .asked_by
                .is_some_and(|asked| asked.skips_questions.is_some())
    }

    // It reads the disk and the network, so it is not for the UI thread.
    async fn hold(mut self, count: u32) -> Result<Vec<Hold>, Stop> {
        let (ledger, catalog) = off_runtime(|| {
            let Prepared { client, ledger } = prepare()?;
            let catalog = account::catalog(&client).ok_or(Problem::Offline)?;
            Ok::<_, Problem>((ledger, catalog))
        })
        .map_err(|problem| Stop::Failed(problem, 0))?;
        let model = self.model_to_buy_from(&catalog)?;
        let cheaper = cheaper_quote(&catalog, &self.chosen, &self.order, self.thoroughness);
        let mut unasked = self.unasked();
        let request = self.order.video_request(model);

        let (task_id, project_id) = (&self.task_id, &self.project_id);
        let mut confirmation = unasked.as_mut().or(self.confirmation.as_mut());
        ledger
            .after_sounds(|| {
                let yes = confirmation.as_deref_mut();
                ledger.hold(task_id, project_id, model, &request, count, yes)
            })
            .await
            .map_err(|error| Stop::from(error).with_cheaper(cheaper, count))
    }

    // Written before the request leaves, so a restart knows what was paid for.
    fn note<R>(
        &self,
        reserved: Reserved<R>,
        prices_fetched_at: u64,
        model_id: &str,
        downloads: &Path,
    ) -> Result<Checked<R>, Stop> {
        let call_id = reserved.call_id();
        let Some(lock) = claim_creation(downloads, call_id) else {
            reserved.release();
            return Err(Stop::Failed(Problem::SaveFailed, 0));
        };
        let _ = self.ownership.set(lock);
        let source_file = source_of(downloads, call_id);
        let source = self
            .order
            .change
            .as_ref()
            .filter(|change| !change.is_extension);
        let written = source
            .map_or(Ok(()), |change| {
                let sound = change.kept_sound.as_ref().or(change.source.as_ref());
                let source = sound.map_or(&[][..], |bytes| bytes.as_slice());
                write_private(&source_file, source)
            })
            .and_then(|()| {
                write_record(Record {
                    call_id: call_id.to_owned(),
                    order: self.order.clone(),
                    folder: self.folder.clone(),
                    project_id: self.project_id.clone(),
                    task_id: self.task_id.clone(),
                    model_id: model_id.to_owned(),
                    imported: None,
                    dismissed: false,
                    asked_by: self.asked_by.map(|asked| asked.message_id),
                })
            });
        if written.is_err() {
            let _ = std::fs::remove_file(source_file);
            reserved.release();
            return Err(Stop::Failed(Problem::BadFile, 0));
        }
        // The switch can be turned on while the reservation waits for the budget file.
        if is_held_by_advice(self.asked_by) {
            let _ = remove_record(call_id);
            reserved.release();
            return Err(Stop::Failed(Problem::AdviceOnly, 0));
        }
        let estimate = reserved.estimate_micro_dollars();
        if self.must_ask_now() {
            let _ = remove_record(call_id);
            reserved.release();
            return Err(Stop::Ask(estimate));
        }
        set_called(&self.call_id, call_id);
        let asked_by = self.asked_by;
        Ok(reserved
            .checked(self.submission.clone(), prices_fetched_at)
            .only_while(move || !is_held_by_advice(asked_by)))
    }
}

async fn resume(record: Record, prepared: Prepared, downloads: &Path) -> Result<Made, Stop> {
    let call_id = record.call_id;
    let download = downloads.join(&call_id);

    // The file of an earlier run that stopped before it was checked.
    let sent = if download.is_file() {
        Ok(())
    } else {
        let video = prepared.ledger.unfinished_video(&call_id)?;
        let Some(video) = video else {
            let cost = prepared.ledger.cost_of(&call_id).unwrap_or_default();
            let problem = match prepared.ledger.has_video_job(&call_id) {
                Ok(true) => Problem::Busy,
                Ok(false) => Problem::Lost,
                Err(_) => Problem::NoBudget,
            };
            return Err(Stop::Failed(problem, cost));
        };
        prepared.client.resume_video(video, &download).await
    };

    finished(
        sent,
        &prepared.ledger,
        record.order,
        record.folder,
        record.model_id,
        download,
        call_id,
    )
}

fn is_unfinished(ledger: &Ledger, call_id: &str) -> bool {
    // When the ledger cannot say, the record stays.
    ledger.has_video_job(call_id).unwrap_or(true)
}

fn finished(
    sent: Result<(), ApiError>,
    ledger: &Ledger,
    order: Order,
    folder: PathBuf,
    model_id: String,
    download: PathBuf,
    call_id: String,
) -> Result<Made, Stop> {
    if matches!(sent, Err(ApiError::Stopped)) {
        off_runtime(|| remove_record(&call_id))
            .map_err(|_| Stop::Failed(Problem::RemoveFailed, 0))?;
        return Err(Stop::Gone);
    }
    if let Err(ApiError::Budget(error)) = sent {
        off_runtime(|| remove_record(&call_id))
            .map_err(|_| Stop::Failed(Problem::RemoveFailed, 0))?;
        return Err(error.into());
    }
    let cost_micro_dollars = ledger.cost_of(&call_id).unwrap_or_default();
    // A job that ended leaves no prompt behind.
    let may_fetch = order.kind == Kind::Video && is_unfinished(ledger, &call_id);
    if let Err(error) = sent {
        let problem = if may_fetch {
            error.into()
        } else if ledger.was_free(&call_id).unwrap_or(false) {
            off_runtime(|| remove_record(&call_id))
                .map_err(|_| Stop::Failed(Problem::RemoveFailed, 0))?;
            error.into()
        } else {
            Problem::Lost
        };
        return Err(Stop::Failed(problem, cost_micro_dollars));
    }

    Ok(Made {
        download,
        order,
        folder,
        model_id,
        cost_micro_dollars,
        confirmed_cost_micro_dollars: ledger.confirmed_cost_of(&call_id).unwrap_or_default(),
        price_increased: ledger
            .estimate_of(&call_id)
            .ok()
            .filter(|&estimate| reads_higher(cost_micro_dollars, estimate))
            .map(|_| cost_micro_dollars),
        call_id,
    })
}

// The file came from the network: it is probed before it enters the project or the library.
fn keep(made: Made) -> Result<(PathBuf, Imported), Stop> {
    let cost = made.cost_micro_dollars;
    if made.order.kind == Kind::Video
        && !files::probe_media(&made.download).is_ok_and(|media| media.kind == MediaKind::Video)
    {
        std::fs::remove_file(&made.download)
            .map_err(|_| Stop::Failed(Problem::SaveFailed, cost))?;
        return Err(Stop::Failed(Problem::BadFile, cost));
    }

    // The paid file and its record stay until the import works: a retry only imports.
    match keep_sound(&made).and_then(|()| import(&made)) {
        Ok(imported) => {
            update_record(&made.call_id, |record| {
                record.imported = Some(imported.clone())
            })
            .map_err(|_| Stop::Failed(Problem::SaveFailed, cost))?;
            Ok((made.folder, imported))
        }
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "created file refused");
            Err(Stop::Failed(Problem::BadFile, cost))
        }
    }
}

fn source_of(downloads: &Path, call_id: &str) -> PathBuf {
    downloads.join(format!("{call_id}.source.mp4"))
}

// An edit never replaces speech: its result gets the sound of what was sent.
fn keep_sound(made: &Made) -> Result<()> {
    if made.order.change.as_ref().is_none_or(|c| c.is_extension) {
        return Ok(());
    }
    let source = made
        .download
        .with_file_name(format!("{}.source.mp4", made.call_id));
    let mixed = made.download.with_extension("mixed");
    let done = with_sound_of(&made.download, &source, &mixed)
        .and_then(|()| Ok(std::fs::rename(&mixed, &made.download)?));
    let _ = std::fs::remove_file(&mixed);

    done.context("cannot keep the original sound")
}

fn import(made: &Made) -> Result<Imported> {
    let mut start = [0; 12];
    let mut file = std::fs::File::open(&made.download)?;
    std::io::Read::read(&mut file, &mut start)?;
    let extension = extension_of(made.order.kind, &start);
    let named = made.download.with_extension(extension);
    std::fs::copy(&made.download, &named)?;

    // A sound is only its name in Media: it says what the sound is, as the chat does.
    let name = match made.order.kind {
        Kind::Music | Kind::Effect => sound_name(&made.folder, &made.order),
        Kind::Video | Kind::Image => made.order.prompt.chars().take(MAX_NAME_CHARS).collect(),
    };
    let imported = files::import_media_as(&made.folder, &named, name.clone(), |_| {});
    let kept = imported.and_then(|media| {
        if media.kind != made.order.kind.media_kind() {
            let _ = std::fs::remove_file(made.folder.join(&media.file));
            bail!("the model returned another kind of file");
        }
        let library_failed = add_to_library(&named, &media, made).is_err();
        Ok(Imported {
            media,
            cost: made.cost_micro_dollars,
            library_failed,
            price_increased: made.price_increased,
        })
    });
    let _ = std::fs::remove_file(&named);

    kept.context("the created file cannot be used")
}

/// "Voiceover 2": the first number that no file of the project has.
fn sound_name(folder: &Path, order: &Order) -> String {
    let media = load_project(folder).map_or_else(|_| Vec::new(), |project| project.media);
    let kind = Making::name_of(order);
    let mut number = 1;
    loop {
        let name = format!("{kind} {number}");
        if media.iter().all(|media| media.name != name) {
            return name;
        }
        number += 1;
    }
}

fn extension_of(kind: Kind, start: &[u8]) -> &'static str {
    match kind {
        Kind::Video => "mp4",
        Kind::Image if start.starts_with(b"\x89PNG") => "png",
        Kind::Image if start.starts_with(b"RIFF") => "webp",
        Kind::Image => "jpg",
        Kind::Music | Kind::Effect if start.starts_with(b"RIFF") => "wav",
        Kind::Music | Kind::Effect => "mp3",
    }
}

fn add_to_library(file: &Path, media: &Media, made: &Made) -> Result<()> {
    let item = NewItem {
        kind: media.kind,
        name: media.name.clone(),
        description: made.order.prompt.clone(),
        is_meme: false,
        duration_micros: media.time_base.ticks_to_micros(media.duration),
        width: media.width,
        height: media.height,
        has_audio: media.has_audio,
        origin: Origin::Created {
            prompt: made.order.prompt.clone(),
            model: made.model_id.clone(),
            // The library keeps a price for good: an estimate does not go there.
            cost_micro_dollars: made.confirmed_cost_micro_dollars.unwrap_or(0),
        },
    };
    Library::open(&files::library_folder())?.add(file, item)?;

    Ok(())
}

// The claim of the stopped call ends a moment after the task is dropped.
fn give_up(call_id: &str) -> bool {
    let Some(downloads) = downloads_folder() else {
        return false;
    };
    let Ok(ledger) = account::ledger() else {
        return false;
    };
    for _ in 0..RELEASE_ATTEMPTS {
        let Some(_lock) = claim_creation(&downloads, call_id) else {
            std::thread::sleep(RELEASE_DELAY);
            continue;
        };
        let video = ledger.unfinished_video(call_id).ok().flatten();
        if let Some(video) = video {
            video.discard();
            if matches!(ledger.has_video_job(call_id), Ok(false)) {
                return remove_record(call_id).is_ok();
            }
            return false;
        }
        if matches!(ledger.has_video_job(call_id), Ok(false)) {
            if matches!(ledger.was_settled(call_id), Ok(true)) {
                return remove_record(call_id).is_ok();
            }
            return update_record(call_id, |record| record.dismissed = true).is_ok();
        }
        std::thread::sleep(RELEASE_DELAY);
    }
    false
}

fn claim_creation(downloads: &Path, call_id: &str) -> Option<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(downloads.join(call_id).with_extension("import.lock"))
        .ok()?;
    lock.try_lock().ok()?;
    Some(lock)
}

fn downloads_folder() -> Option<PathBuf> {
    Some(settings_folder()?.join(DOWNLOADS))
}

fn sweep_parts() {
    let entries = downloads_folder().and_then(|folder| std::fs::read_dir(folder).ok());
    for entry in entries.into_iter().flatten().flatten() {
        let path = entry.path();
        let is_stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age > STALE_PART_AGE);
        if is_stale
            && path
                .extension()
                .is_some_and(|extension| extension == "part")
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

// The records hold prompts: only the owner reads them.
fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, OWNER_ONLY);

    let mut file = options.open(path)?;
    std::io::Write::write_all(&mut file, content)?;
    file.sync_all()
}

fn record_of(call_id: &str) -> std::io::Result<Option<Record>> {
    Ok(read_records()?
        .into_iter()
        .find(|record| record.call_id == call_id))
}

fn read_records() -> std::io::Result<Vec<Record>> {
    let folder = settings_folder().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    match std::fs::read(folder.join(RECORDS)) {
        Ok(content) => {
            let records: Vec<Record> = serde_json::from_slice(&content)?;
            if records.iter().any(|record| {
                record.call_id.len() != CALL_ID_LENGTH
                    || !record
                        .call_id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric())
            }) {
                return Err(std::io::Error::other(
                    "invalid call id in the recovery file",
                ));
            }
            Ok(records)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

fn write_record(record: Record) -> std::io::Result<()> {
    change_records(|records| records.push(record))
}

fn update_record(call_id: &str, change: impl FnOnce(&mut Record)) -> std::io::Result<()> {
    let mut found = false;
    change_records(|records| {
        if let Some(record) = records.iter_mut().find(|record| record.call_id == call_id) {
            change(record);
            found = true;
        }
    })?;
    if found {
        Ok(())
    } else {
        Err(std::io::ErrorKind::NotFound.into())
    }
}

fn remove_record(call_id: &str) -> std::io::Result<()> {
    if let Some(downloads) = downloads_folder() {
        for path in [source_of(&downloads, call_id), downloads.join(call_id)] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    change_records(|records| records.retain(|record| record.call_id != call_id))
}

fn change_records(change: impl FnOnce(&mut Vec<Record>)) -> std::io::Result<()> {
    let folder = settings_folder().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    std::fs::create_dir_all(&folder)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join(format!("{RECORDS}.lock")))?;
    lock.lock()?;
    let mut records = read_records()?;
    change(&mut records);

    serde_json::to_vec(&records)
        .map_err(std::io::Error::from)
        .and_then(|content| {
            let new = folder.join(format!("{RECORDS}.new"));
            write_private(&new, &content)?;
            std::fs::rename(new, folder.join(RECORDS))?;
            #[cfg(unix)]
            std::fs::File::open(&folder)?.sync_all()?;
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use editor_agent::{Catalog, Model, Price, Thoroughness, Work};
    use editor_core::{
        Clip, Media, MediaId, MediaKind, Operation, Project, TimeBase, Video, VideoId,
    };

    use super::{
        Aside, Kind, Order, Place, Quote, Record, State, arrival, cheaper_quote,
        is_cheaper_and_fits, model_for,
    };

    const CHEAP_PICO_PER_SECOND: u64 = 10_000_000_000;
    const DEAR_PICO_PER_SECOND: u64 = 100_000_000_000;

    fn video_model(model_id: &str, pico_per_second: u64) -> Model {
        Model {
            model_id: model_id.into(),
            name: model_id.into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            parameters: Vec::new(),
            max_output_tokens: 0,
            price: Price::Video(vec![("duration_seconds".into(), pico_per_second)]),
            durations: Vec::new(),
            resolutions: Vec::new(),
            tasks: Vec::new(),
            required_inputs: Vec::new(),
            frame_images: Vec::new(),
        }
    }

    fn a_pick_of_the_dear_model() -> (Catalog, BTreeMap<String, String>, Order) {
        let catalog = Catalog {
            fetched_at: 0,
            models: vec![
                video_model("dear", DEAR_PICO_PER_SECOND),
                video_model("cheap", CHEAP_PICO_PER_SECOND),
            ],
        };
        let chosen = BTreeMap::from([(Work::CreateVideo.name().into(), "dear".into())]);
        let mut order = Order::new(Kind::Video, "sea".into(), "9:16");
        order.seconds = 5;

        (catalog, chosen, order)
    }

    // "Cheaper model" passes the person's pick by.
    // GIVEN two video models and the dear one picked in the settings
    // WHEN a job asks for its model
    // THEN a Fast job gets the cheaper one
    // AND a Normal job gets the pick
    #[test]
    fn a_fast_job_does_not_use_the_picked_model() {
        let (catalog, chosen, order) = a_pick_of_the_dear_model();
        let id = |thoroughness| {
            model_for(&catalog, &chosen, &order, thoroughness).map(|model| model.model_id.as_str())
        };

        assert_eq!(id(Thoroughness::Fast), Some("cheap"));
        assert_eq!(id(Thoroughness::Normal), Some("dear"));
    }

    // "Cheaper model" is offered only when it leads somewhere.
    // GIVEN a job stopped at $0.50 on the dear model
    // WHEN a $0.05 model is listed and $0.10 is left
    // THEN the offer is made
    // AND not when $0.01 is left, no cheaper model is listed or the job is on it already
    #[test]
    fn a_cheaper_model_is_offered_only_when_it_fits() {
        let (mut catalog, chosen, order) = a_pick_of_the_dear_model();
        let offer = |catalog: &Catalog, thoroughness| {
            cheaper_quote(catalog, &chosen, &order, thoroughness).map(|quote| quote.estimate)
        };

        assert_eq!(offer(&catalog, Thoroughness::Normal), Some(50_000));
        assert!(is_cheaper_and_fits(50_000, 500_000, 100_000));
        assert!(!is_cheaper_and_fits(50_000, 500_000, 10_000));
        assert_eq!(offer(&catalog, Thoroughness::Fast), None);
        catalog.models.retain(|model| model.model_id == "dear");
        assert_eq!(offer(&catalog, Thoroughness::Normal), Some(500_000));
        assert!(!is_cheaper_and_fits(500_000, 500_000, 1_000_000));
    }

    #[test]
    fn purchase_must_fit_the_model_and_price_the_person_saw() {
        let quote = Quote {
            model_id: "one".into(),
            model_name: "Model One".into(),
            estimate: 200_000,
            variants: 1,
        };
        assert!(quote.covers("one", 200_000, 1));
        assert!(quote.covers("one", 190_000, 1));
        assert!(!quote.covers("one", 210_000, 1));
        assert!(matches!(
            quote.ask(Some(&quote), 1),
            State::Ask {
                new_model: None,
                ..
            }
        ));
        let previous = Quote {
            model_id: "another".into(),
            ..quote.clone()
        };
        assert!(
            matches!(quote.ask(Some(&previous), 1), State::Ask { new_model: Some(name), .. } if name == "Model One")
        );
        assert!(!quote.covers("two", 190_000, 1));
        assert!(matches!(
            quote.ask(Some(&previous), 3),
            State::Ask {
                estimate_micro_dollars: 600_000,
                new_model: Some(_),
            }
        ));
    }

    #[test]
    fn a_record_opens_across_app_versions() {
        let record: Record = serde_json::from_str(
            r#"{"call_id": "one", "folder": "a", "project_id": "p", "task_id": "t",
                "model_id": "m", "added_later": true,
                "order": {"kind": "Video", "prompt": "sea", "seconds": 4, "aspect_ratio": "9:16"}}"#,
        )
        .expect("a record without who asked, with a field this version does not know");
        assert!(record.asked_by.is_none());
    }

    // A project with a 3 s video, and a generated sound of the given length for its second second.
    fn a_sound_for_a_short_video(micros: i64) -> (Project, VideoId, Place, Media) {
        let sound = Media {
            media_id: MediaId::new(),
            kind: MediaKind::Audio,
            name: "voice".into(),
            file: "voice.mp3".into(),
            time_base: TimeBase::MICROS,
            duration: micros,
            width: 0,
            height: 0,
            has_audio: true,
            is_hdr: false,
            is_generated: true,
            is_removed: false,
        };
        let footage = Media {
            media_id: MediaId::new(),
            kind: MediaKind::Video,
            file: "footage.mp4".into(),
            duration: 3_000_000,
            width: 1080,
            height: 1920,
            ..sound.clone()
        };
        let mut project = Project::new("Voice");
        let video: &mut Video = &mut project.videos[0];
        video.clips.push(Clip::new(footage.media_id, 0, 90));
        let (video_id, frame) = (video.video_id, 30);
        project.media.push(footage);

        (project, video_id, Place { video_id, frame }, sound)
    }

    // A generated sound that fits lands whole, as voice.
    // GIVEN a 3 s video and a 2 s sound ordered at 1 s
    // WHEN the file arrives
    // THEN it is on the sound track from frame 30 for 60 frames, marked as voice
    #[test]
    fn a_generated_sound_that_fits_lands_as_voice() {
        let (mut project, video_id, place, media) = a_sound_for_a_short_video(2_000_000);

        let (operation, aside) = arrival(&project, None, Some(place), media);
        operation.apply(&mut project).expect("the sound is placed");

        let video = project.video(video_id).expect("the video");
        let music = &video.music[0];
        assert_eq!(
            (music.start, music.duration, music.is_voice),
            (30, 60, true)
        );
        assert_eq!(aside, None);
    }

    // A generated sound that does not fit is not cut.
    // GIVEN a 3 s video and a sound 1 µs longer than 2 s ordered at 1 s
    // WHEN the file arrives
    // THEN it only joins the media
    // AND the reason is that there is no room
    #[test]
    fn a_generated_sound_that_does_not_fit_stays_in_the_media() {
        let (project, _, place, media) = a_sound_for_a_short_video(2_000_001);

        let (operation, aside) = arrival(&project, None, Some(place), media.clone());

        assert_eq!(operation, Operation::AddMedia { media });
        assert_eq!(aside, Some(Aside::NoRoom));
    }
}
