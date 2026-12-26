use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use editor_agent::{
    ApiError, Catalog, Client, Confirmation, CreateRequest, Creation, ImageRequest, Ledger,
    LedgerError, Model, MusicRequest, PaidRequest, Scope, SoundRequest, SourceVideo, Thoroughness,
    VideoRequest, Work, dollars, in_background, read_key,
};
use editor_core::{
    Clip, Media, MediaId, MediaKind, MessageId, Operation, Project, StorageError, VideoId,
    can_replace, swap_clip,
};
use editor_engine::{ExportJob, ExportStatus, clean_video_pictures};
use editor_library::{Library, NewItem, Origin};
use editor_media::{AudioCodec, Content, ExportSettings, VideoCodec, with_sound_of};
use gpui::{AnyWindowHandle, App, AppContext, Context, Entity, Global, Task, WeakEntity, Window};
use serde::{Deserialize, Serialize};

use crate::account;
use crate::assistant::{frames_png, raise};
use crate::files;
use crate::session::Session;
use crate::settings::{Settings, settings_folder};

const DOWNLOADS: &str = "creations";
const RECORDS: &str = "creations.json";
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

static RECORDS_LOCK: Mutex<()> = Mutex::new(());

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
    /// The length of a video; other kinds do not ask for one.
    pub seconds: u32,
    pub aspect_ratio: String,
    #[serde(skip)]
    pub first_frame: Option<Arc<Vec<u8>>>,
    #[serde(skip)]
    pub last_frame: Option<Arc<Vec<u8>>>,
    /// Set when the video changes a range that exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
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
    /// The person's words with what the model must leave alone.
    pub told: String,
    #[serde(skip)]
    pub before: Option<Arc<Project>>,
    /// The cut range; it lives only as long as the job.
    #[serde(skip)]
    source: Option<Arc<Vec<u8>>>,
}

impl Change {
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
            told: format!("{prompt}. Keep faces and speech unchanged."),
            before: Some(project),
            source: None,
        })
    }
}

impl Order {
    pub fn new(kind: Kind, prompt: String, aspect_ratio: &str) -> Self {
        Self {
            kind,
            prompt,
            seconds: 0,
            aspect_ratio: aspect_ratio.to_owned(),
            first_frame: None,
            last_frame: None,
            change: None,
        }
    }

    pub fn work(&self) -> Work {
        match self.change {
            Some(_) => Work::EditVideo,
            None => self.kind.work(),
        }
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
            prompt: self.change.as_ref().map_or(&self.prompt, |c| &c.told),
            seconds,
            resolution,
            aspect_ratio: Some(&self.aspect_ratio),
            task,
            first_frame_png: self.first_frame.as_deref().map(Vec::as_slice),
            last_frame_png: self.last_frame.as_deref().map(Vec::as_slice),
            source,
        }
    }

    /// The price on the button; `None` when the model names no price for this.
    pub fn estimate(&self, model: &Model) -> Option<i64> {
        let prompt = &self.prompt;
        match self.kind {
            Kind::Video => model.estimate(self.video_request(model).usage()),
            Kind::Image => model.estimate(
                ImageRequest {
                    prompt,
                    references_png: &[],
                    aspect_ratio: None,
                }
                .usage(),
            ),
            Kind::Music => model.estimate(MusicRequest { prompt }.usage()),
            Kind::Effect => model.estimate(SoundRequest { prompt }.usage()),
        }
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
    BadFile,
    /// Money went out for a result that cannot be fetched.
    Lost,
}

impl Problem {
    fn told(self) -> String {
        match self {
            Self::NoKey | Self::NoKeychain => "The person has not set up an OpenRouter key".into(),
            Self::Offline => "There is no network".into(),
            Self::Lost => "The paid result is lost".into(),
            _ => "This cannot be done now".into(),
        }
    }
}

impl From<ApiError> for Problem {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::KeyRefused => Self::KeyRefused,
            ApiError::Network => Self::Offline,
            ApiError::Timeout => Self::Timeout,
            ApiError::RateLimit => Self::RateLimit,
            ApiError::NoMoney => Self::NoMoney,
            _ => Self::Refused,
        }
    }
}

pub enum State {
    Running,
    /// Above "ask above": nothing was sent.
    Ask {
        estimate_micro_dollars: i64,
    },
    /// Over a limit: nothing was sent.
    OverLimit {
        scope: Scope,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
    },
    Failed {
        problem: Problem,
        cost_micro_dollars: i64,
        /// What was paid for is still there, so a retry costs nothing.
        is_kept: bool,
    },
    Done {
        media_id: MediaId,
        /// Its clip changed meanwhile, so the result did not take its place.
        is_aside: bool,
    },
}

pub struct Job {
    pub job_id: u64,
    pub order: Order,
    pub folder: PathBuf,
    pub state: State,
    project_id: String,
    pub task_id: String,
    pub thoroughness: Thoroughness,
    /// The call of the newest attempt, once money is reserved for a video.
    call_id: CallId,
    /// Set once money is reserved, so the request is on its way.
    is_sent: Arc<AtomicBool>,
    /// The person stopped the request.
    is_stopped: Arc<AtomicBool>,
    task: Option<Task<()>>,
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

pub struct Jobs {
    pub list: Vec<Job>,
    pub access: Access,
    open: Option<(WeakEntity<Session>, AnyWindowHandle)>,
    next_job_id: u64,
}

pub fn init(cx: &mut App) {
    let jobs = cx.new(|cx| {
        let mut jobs = Jobs {
            list: Vec::new(),
            access: Access::Checking,
            open: None,
            next_job_id: 0,
        };
        jobs.take_up_unfinished(cx);
        jobs
    });
    cx.set_global(Creations(jobs));
}

pub fn jobs(cx: &App) -> Entity<Jobs> {
    cx.global::<Creations>().0.clone()
}

/// The person's choice of the settings, else the automatic one. Not every editor can extend.
pub fn model_for<'a>(
    catalog: &'a Catalog,
    chosen: &BTreeMap<String, String>,
    order: &Order,
    thoroughness: Thoroughness,
) -> Option<&'a Model> {
    let model = account::model_for(catalog, chosen, order.work(), thoroughness)?;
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

/// What an agent asked for, with all it takes to turn it into an order.
pub struct Asked {
    pub folder: PathBuf,
    pub project: Arc<Project>,
    pub video_id: VideoId,
    pub what: Creation,
    pub request: CreateRequest,
    pub chosen: BTreeMap<String, String>,
}

/// The order of an agent and its price. It renders and reads the disk: not for the UI thread.
pub fn order_of(asked: Asked) -> Result<(Order, i64), String> {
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
            // The range of a clip of the video is that clip, with its place and color.
            let clip = video
                .clips
                .iter()
                .find(|clip| {
                    clip.media_id == media_id
                        && clip.source_start.abs_diff(ticks) <= slack
                        && (clip.duration * i64::from(clip.speed_percent) / 100).abs_diff(frames)
                            <= 1
                })
                .cloned();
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
            .map_err(|_| "Could not take the frame")?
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
        order.prompt = format!(
            "{}. About {} seconds long.",
            order.prompt,
            seconds_of(duration_ms)
        );
    }

    let catalog = prepare().map_err(|problem| problem.told())?.catalog;
    let model = model_for(&catalog, &chosen, &order, Thoroughness::Normal)
        .ok_or("No model can make this")?;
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
    let estimate = order
        .estimate(model)
        .ok_or("No price is known for this, or the clip is too long for the model")?;

    Ok((order, estimate))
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
pub fn started(job_id: u64, estimate_micro_dollars: i64) -> String {
    format!(
        "Job {job_id} started, estimated {}. It runs in the background and the app asks the person \
         first when the price is high. get_project shows its state.",
        dollars(estimate_micro_dollars)
    )
}

/// The project with nothing over the picture: what a model may see.
fn clean(project: &Project, video_id: VideoId) -> Project {
    let mut project = project.clone();
    for video in &mut project.videos {
        if video.video_id == video_id {
            video.captions.clear();
            video.titles.clear();
            video.overlays.clear();
            video.music.clear();
        }
    }

    project
}

// Only this range leaves the computer, with its place and color. It waits for the render.
fn cut(folder: &Path, change: &Change, to: &Path) -> Result<Vec<u8>> {
    let before = change.before.as_deref().context("the clip is gone")?;
    let mut project = clean(before, change.video_id);
    let video = project
        .videos
        .iter_mut()
        .find(|video| video.video_id == change.video_id)
        .context("the video is gone")?;
    video.clips = vec![Clip {
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        transition: None,
        ..change.clip.clone()
    }];
    let longest = video.width.max(video.height).max(SOURCE_EDGE);
    let side = |length: u32| length * SOURCE_EDGE / longest / 2 * 2;
    let settings = ExportSettings {
        content: Content::VideoWithSound,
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

    let export = ExportJob::start(
        folder.to_owned(),
        Arc::new(project),
        change.video_id,
        settings,
        to.to_owned(),
    )?;
    let status = loop {
        match export.status() {
            ExportStatus::Running { .. } => std::thread::sleep(CUT_POLL),
            status => break status,
        }
    };
    let cut = match status {
        ExportStatus::Finished => std::fs::read(to).map_err(anyhow::Error::from),
        _ => Err(anyhow::anyhow!("cannot cut the range")),
    };
    let _ = std::fs::remove_file(to);

    cut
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
            fade_in: change.clip.fade_in,
            fade_out: change.clip.fade_out,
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

/// What a finished file does to the project: it is added, and a change takes its place.
pub fn arrival(project: &Project, change: Option<&Change>, media: Media) -> Operation {
    let added = Operation::AddMedia {
        media: media.clone(),
    };
    // A newer trim or a lock of the person wins: the result is only added.
    let may_replace =
        |change: &&Change| change.is_placed && can_replace(project, change.video_id, &change.clip);
    let Some(change) = change.filter(may_replace) else {
        return added;
    };

    let mut after = project.clone();
    let placed = added.apply(&mut after).ok().and_then(|()| {
        let new = version_clip(&after, change, &media)?;
        if !change.is_extension {
            return swap_clip(&after, change.video_id, change.clip.clip_id, new);
        }
        let clips = &after.video(change.video_id)?.clips;
        let index = clips
            .iter()
            .position(|clip| clip.clip_id == change.clip.clip_id)?;
        // What ends the clip now ends the new part, so the join stays a plain cut.
        let original = Clip {
            fade_out: 0,
            transition: None,
            ..clips[index].clone()
        };
        let mut steps = swap_clip(&after, change.video_id, change.clip.clip_id, original)?;
        steps.push(Operation::InsertClip {
            video_id: change.video_id,
            index: index + 1,
            clip: new,
        });

        Some(steps)
    });

    match placed {
        Some(steps) => Operation::Batch {
            operations: [added].into_iter().chain(steps).collect(),
        },
        None => added,
    }
}

struct Prepared {
    client: Client,
    ledger: Ledger,
    catalog: Arc<Catalog>,
}

// It reads the keychain and the disk and may fetch the model list: never on the UI thread.
fn prepare() -> Result<Prepared, Problem> {
    let key = read_key()
        .map_err(|_| Problem::NoKeychain)?
        .ok_or(Problem::NoKey)?;
    let client = account::client(Some(key)).map_err(|_| Problem::Offline)?;
    let ledger = account::ledger().map_err(|_| Problem::NoBudget)?;
    let catalog = Arc::new(account::catalog(&client).ok_or(Problem::Offline)?);

    Ok(Prepared {
        client,
        ledger,
        catalog,
    })
}

impl Jobs {
    /// Looks up the key and the model list again, for the prices on the buttons.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |jobs, cx| {
            let prepared = cx.background_spawn(async { prepare() }).await;
            let _ = jobs.update(cx, |jobs, cx| {
                jobs.access = match prepared {
                    Ok(prepared) => Access::Ready(prepared.catalog),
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
                    State::Ask { .. } => "waits for the person's yes to the price".to_owned(),
                    State::OverLimit { .. } => "stopped: over the budget".to_owned(),
                    State::Failed { .. } => "failed".to_owned(),
                    State::Done {
                        media_id,
                        is_aside: false,
                    } => format!("done, media_id {media_id}"),
                    State::Done { media_id, .. } => format!(
                        "done, media_id {media_id}. The clip changed or its track is locked, so \
                         it was not replaced"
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

    /// What became of the request of a job; none while it waits for the person or the send.
    pub fn outcome(&self, job_id: u64) -> Option<Result<(), String>> {
        let Some(job) = self.list.iter().find(|job| job.job_id == job_id) else {
            return Some(Err("The person said no. Nothing was made".into()));
        };
        match &job.state {
            State::Ask { .. } | State::OverLimit { .. } => None,
            State::Running => job.is_sent.load(Ordering::Relaxed).then_some(Ok(())),
            State::Done { .. } => Some(Ok(())),
            State::Failed { problem, .. } => Some(Err(problem.told())),
        }
    }

    /// The editor on the screen: its project takes finished files through its history.
    pub fn opened(&mut self, session: &Entity<Session>, window: &Window) {
        self.open = Some((session.downgrade(), window.window_handle()));
    }

    pub fn start(
        &mut self,
        order: Order,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let session = session.read(cx);
        let task_id = MessageId::new().to_string();
        let project_id = session.project().project_id.to_string();
        let folder = session.folder().to_owned();
        self.start_for_task(order, folder, project_id, task_id, cx)
    }

    /// `task_id` is what the per-task limit counts: one request of the person.
    pub fn start_for_task(
        &mut self,
        order: Order,
        folder: PathBuf,
        project_id: String,
        task_id: String,
        cx: &mut Context<Self>,
    ) -> u64 {
        let job_id = self.add(order, folder, project_id, task_id);
        self.run(job_id, None, cx);

        job_id
    }

    fn add(&mut self, order: Order, folder: PathBuf, project_id: String, task_id: String) -> u64 {
        self.next_job_id += 1;
        self.list.push(Job {
            job_id: self.next_job_id,
            order,
            folder,
            state: State::Running,
            project_id,
            task_id,
            thoroughness: Thoroughness::Normal,
            call_id: Arc::default(),
            is_sent: Arc::default(),
            is_stopped: Arc::default(),
            task: None,
        });

        self.next_job_id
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
        let call = Call {
            chosen,
            job_id,
            order: job.order.clone(),
            folder: job.folder.clone(),
            project_id: job.project_id.clone(),
            task_id: job.task_id.clone(),
            thoroughness: job.thoroughness,
            call_id: job.call_id.clone(),
            is_sent: job.is_sent.clone(),
            is_stopped: job.is_stopped.clone(),
            confirmation,
        };

        let call_id = job.call_id.clone();
        job.task = Some(cx.spawn(async move |jobs, cx| {
            let prepared = cx
                .background_spawn(async move {
                    let prepared = prepare()?;
                    let mut call = call;
                    call.cut_source()?;
                    Ok((prepared, call))
                })
                .await;
            let finished = match prepared {
                Ok((prepared, call)) => in_background(call.make(prepared))
                    .await
                    .unwrap_or(Err(Stop::Failed(Problem::Refused, 0))),
                Err(problem) => Err(Stop::Failed(problem, 0)),
            };
            let finished = match finished {
                Ok(made) => cx.background_spawn(async move { keep(made) }).await,
                Err(stop) => Err(stop),
            };

            match finished {
                Ok((folder, media)) => {
                    let _ = jobs.update(cx, |jobs, cx| jobs.finish(job_id, folder, media, cx));
                }
                Err(stop) => {
                    // A record stays only while there is something to fetch or to import.
                    let is_kept = cx
                        .background_spawn(async move {
                            called(&call_id).is_some_and(|call_id| record_of(&call_id).is_some())
                        })
                        .await;
                    let _ = jobs.update(cx, |jobs, cx| jobs.stop(job_id, stop, is_kept, cx));
                }
            }
        }));
        cx.notify();
    }

    fn stop(&mut self, job_id: u64, stop: Stop, is_kept: bool, cx: &mut Context<Self>) {
        if matches!(stop, Stop::Gone) {
            self.list.retain(|job| job.job_id != job_id);
        } else if let Some(job) = self.job_mut(job_id) {
            job.state = match stop {
                Stop::Ask(estimate_micro_dollars) => State::Ask {
                    estimate_micro_dollars,
                },
                Stop::OverLimit {
                    scope,
                    left_micro_dollars,
                    estimate_micro_dollars,
                } => State::OverLimit {
                    scope,
                    left_micro_dollars,
                    estimate_micro_dollars,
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

    fn finish(&mut self, job_id: u64, folder: PathBuf, media: Media, cx: &mut Context<Self>) {
        let open = self.open.clone().and_then(|(session, window)| {
            let session = session.upgrade()?;
            (session.read(cx).folder() == folder).then_some((session, window))
        });
        let mut change = None;
        let mut project_id = None;
        if let Some(job) = self.job_mut(job_id) {
            project_id = Some(job.project_id.clone());
            change = job.order.change.clone();
            let is_aside = open
                .as_ref()
                .zip(change.as_ref().filter(|change| change.is_placed))
                .is_some_and(|((session, _), change)| {
                    let project = session.read(cx).editor().project();
                    !can_replace(project, change.video_id, &change.clip)
                });
            job.state = State::Done {
                media_id: media.media_id,
                is_aside,
            };
        }
        cx.notify();
        match open {
            Some((session, window)) => cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    session.update(cx, |session, cx| {
                        session.add_created(media, change.as_ref(), window, cx);
                    });
                });
            }),
            None => {
                let Some(project_id) = project_id else {
                    return;
                };
                cx.spawn(async move |jobs, cx| {
                    let (to, added) = (folder.clone(), media.clone());
                    let result = cx
                        .background_spawn(async move {
                            crate::session::add_to_closed(&to, &project_id, added)
                        })
                        .await;
                    match result {
                        Ok(()) => {}
                        // It is being opened here, or is open in another copy of the app.
                        Err(StorageError::AlreadyOpen) => {
                            cx.background_executor().timer(BUSY_RETRY).await;
                            let _ = jobs.update(cx, |jobs, cx| {
                                jobs.finish(job_id, folder, media, cx);
                            });
                        }
                        Err(error) => {
                            tracing::warn!(%error, "cannot add a created file to its project");
                        }
                    }
                })
                .detach();
            }
        }
    }

    /// The person's yes to the price the job stopped on.
    pub fn allow(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        if let State::Ask {
            estimate_micro_dollars,
        } = job.state
        {
            let yes = Confirmation::given_by_the_person(&job.task_id, estimate_micro_dollars);
            self.run(job_id, Some(yes), cx);
        }
    }

    pub fn raise_limit(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        let State::OverLimit { scope, .. } = job.state else {
            return;
        };
        let (task_id, project_id) = (job.task_id.clone(), job.project_id.clone());
        job.state = State::Running;
        cx.notify();

        cx.spawn(async move |jobs, cx| {
            let raised = cx
                .background_spawn(async move {
                    let ledger = account::ledger()?;
                    raise(&ledger, scope, &task_id, &project_id)?;
                    anyhow::Ok(())
                })
                .await;
            let _ = jobs.update(cx, |jobs, cx| match raised {
                Ok(()) => jobs.run(job_id, None, cx),
                Err(error) => {
                    tracing::warn!(%error, "cannot raise the limit");
                    jobs.stop(job_id, Stop::Failed(Problem::NoBudget, 0), false, cx);
                }
            });
        })
        .detach();
    }

    pub fn use_cheaper_model(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.job_mut(job_id) {
            job.thoroughness = Thoroughness::Fast;
            self.run(job_id, None, cx);
        }
    }

    /// What was paid for is only fetched and imported. With nothing kept this is a new
    /// purchase, which the button says with its price.
    pub fn retry(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        if let State::Failed { is_kept: false, .. } = job.state {
            job.call_id = Arc::default();
            job.is_sent = Arc::default();
        }
        self.run(job_id, None, cx);
    }

    /// The person stopped a request: what is not sent yet is not bought, and what is on its way
    /// does not change the video.
    pub fn stop_request(&mut self, task_id: &str, cx: &mut Context<Self>) {
        self.list.retain_mut(|job| {
            let is_over = matches!(job.state, State::Done { .. } | State::Failed { .. });
            if job.task_id != task_id || is_over {
                return true;
            }
            let is_sent = job.is_sent.load(Ordering::Relaxed);
            if !is_sent {
                job.is_stopped.store(true, Ordering::Relaxed);
            } else if let Some(change) = &mut job.order.change {
                change.is_placed = false;
            }
            is_sent
        });
        cx.notify();
    }

    /// Ends a job for good. A paid video is given up: the app asks before this.
    pub fn discard(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.list.iter().position(|job| job.job_id == job_id) else {
            return;
        };
        let job = self.list.remove(index);
        // Dropping the task stops the call, and with it the claim on a video job.
        drop(job.task);
        cx.notify();

        let Some(call_id) = called(&job.call_id) else {
            return;
        };
        cx.background_spawn(async move { give_up(&call_id) })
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
            let _ = jobs.update(cx, |jobs, cx| {
                for record in records {
                    let job_id = jobs.add(
                        record.order,
                        record.folder,
                        record.project_id,
                        record.task_id,
                    );
                    if let Some(job) = jobs.job_mut(job_id) {
                        set_called(&job.call_id, &record.call_id);
                    }
                    jobs.run(job_id, None, cx);
                }
            });
        })
        .detach();
    }
}

enum Stop {
    Ask(i64),
    OverLimit {
        scope: Scope,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
    },
    Failed(Problem, i64),
    /// There is nothing left of the job.
    Gone,
}

impl From<LedgerError> for Stop {
    fn from(error: LedgerError) -> Self {
        match error {
            LedgerError::NeedsConfirmation {
                estimate_micro_dollars,
                ..
            } => Self::Ask(estimate_micro_dollars),
            LedgerError::OverLimit {
                scope,
                left_micro_dollars,
                estimate_micro_dollars,
            } => Self::OverLimit {
                scope,
                left_micro_dollars,
                estimate_micro_dollars,
            },
            LedgerError::NoPrice => Self::Failed(Problem::NoPrice, 0),
            _ => Self::Failed(Problem::NoBudget, 0),
        }
    }
}

/// One attempt of a job, with all it needs off the UI thread.
struct Call {
    chosen: BTreeMap<String, String>,
    job_id: u64,
    order: Order,
    folder: PathBuf,
    project_id: String,
    task_id: String,
    thoroughness: Thoroughness,
    call_id: CallId,
    is_sent: Arc<AtomicBool>,
    is_stopped: Arc<AtomicBool>,
    confirmation: Option<Confirmation>,
}

/// A paid file that is downloaded and not yet checked.
struct Made {
    download: PathBuf,
    order: Order,
    folder: PathBuf,
    model_id: String,
    cost_micro_dollars: i64,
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
        let source = cut(&self.folder, change, &to).map_err(|error| {
            tracing::warn!(error = format!("{error:#}"), "cannot cut the range");
            Problem::BadFile
        })?;
        change.source = Some(Arc::new(source));

        Ok(())
    }

    async fn make(mut self, prepared: Prepared) -> Result<Made, Stop> {
        let downloads = downloads_folder().ok_or(Stop::Failed(Problem::BadFile, 0))?;
        std::fs::create_dir_all(&downloads).map_err(|_| Stop::Failed(Problem::BadFile, 0))?;

        // A job that made a call is never bought again from here: it fetches, or it stops.
        if let Some(call_id) = called(&self.call_id) {
            let Some(record) = record_of(&call_id) else {
                let cost = prepared.ledger.cost_of(&call_id).unwrap_or_default();
                return Err(Stop::Failed(Problem::Lost, cost));
            };
            return resume(record, prepared, &downloads).await;
        }

        let Prepared {
            client,
            ledger,
            catalog,
        } = prepared;
        let model = model_for(&catalog, &self.chosen, &self.order, self.thoroughness)
            .ok_or(Stop::Failed(Problem::NoPrice, 0))?;
        if self.is_stopped.load(Ordering::Relaxed) {
            return Err(Stop::Gone);
        }
        let (task_id, project_id) = (&self.task_id, &self.project_id);
        let confirmation = self.confirmation.as_mut();
        let prompt = &self.order.prompt;
        let call_id;
        let download;

        let sent = match self.order.kind {
            Kind::Video => {
                let request = self.order.video_request(model);
                let reserved =
                    ledger.reserve_for(task_id, project_id, model, request, confirmation)?;
                call_id = reserved.call_id().to_owned();
                self.note(&call_id, &model.model_id);
                download = downloads.join(&call_id);
                // The original sound goes into the result, also after a restart.
                if let Some(change) = self.order.change.as_ref().filter(|c| !c.is_extension) {
                    let source = change.source.as_deref().map_or(&[][..], Vec::as_slice);
                    write_private(&source_of(&downloads, &call_id), source)
                        .map_err(|_| Stop::Failed(Problem::BadFile, 0))?;
                }
                client.video(reserved, &download).await
            }
            Kind::Image => {
                let first = self.order.first_frame.as_deref().map(Vec::as_slice);
                let references: Vec<&[u8]> = first.into_iter().collect();
                let request = ImageRequest {
                    prompt,
                    references_png: &references,
                    aspect_ratio: Some(&self.order.aspect_ratio),
                };
                let reserved =
                    ledger.reserve_for(task_id, project_id, model, request, confirmation)?;
                call_id = reserved.call_id().to_owned();
                self.note(&call_id, &model.model_id);
                download = downloads.join(&call_id);
                client.image(reserved, &download).await
            }
            Kind::Music => {
                let request = MusicRequest { prompt };
                let reserved =
                    ledger.reserve_for(task_id, project_id, model, request, confirmation)?;
                call_id = reserved.call_id().to_owned();
                self.note(&call_id, &model.model_id);
                download = downloads.join(&call_id);
                client.music(reserved, &download).await
            }
            Kind::Effect => {
                let request = SoundRequest { prompt };
                let reserved =
                    ledger.reserve_for(task_id, project_id, model, request, confirmation)?;
                call_id = reserved.call_id().to_owned();
                self.note(&call_id, &model.model_id);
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

    // Written before the request leaves, so a restart knows what was paid for.
    fn note(&self, call_id: &str, model_id: &str) {
        self.is_sent.store(true, Ordering::Relaxed);
        set_called(&self.call_id, call_id);
        write_record(Record {
            call_id: call_id.to_owned(),
            order: self.order.clone(),
            folder: self.folder.clone(),
            project_id: self.project_id.clone(),
            task_id: self.task_id.clone(),
            model_id: model_id.to_owned(),
        });
    }
}

async fn resume(record: Record, prepared: Prepared, downloads: &Path) -> Result<Made, Stop> {
    let call_id = record.call_id;
    let download = downloads.join(&call_id);

    // The file of an earlier run that stopped before it was checked.
    let sent = if download.is_file() {
        Ok(())
    } else {
        let video = prepared
            .ledger
            .unfinished_videos()?
            .into_iter()
            .find(|video| video.call_id() == call_id);
        let Some(video) = video else {
            let cost = prepared.ledger.cost_of(&call_id).unwrap_or_default();
            remove_record(&call_id);
            return Err(Stop::Failed(Problem::Lost, cost));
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
    ledger.unfinished_videos().map_or(true, |videos| {
        videos.iter().any(|video| video.call_id() == call_id)
    })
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
    let cost_micro_dollars = ledger.cost_of(&call_id).unwrap_or_default();
    // A job that ended leaves no prompt behind.
    let may_fetch = order.kind == Kind::Video && is_unfinished(ledger, &call_id);
    if sent.is_err() && !may_fetch {
        remove_record(&call_id);
    }
    sent.map_err(|error| Stop::Failed(error.into(), cost_micro_dollars))?;

    Ok(Made {
        download,
        order,
        folder,
        model_id,
        cost_micro_dollars,
        call_id,
    })
}

// The file came from the network: it is probed before it enters the project or the library.
fn keep(made: Made) -> Result<(PathBuf, Media), Stop> {
    let cost = made.cost_micro_dollars;
    // The paid file and its record stay until the import works: a retry only imports.
    match keep_sound(&made).and_then(|()| import(&made)) {
        Ok(media) => {
            remove_record(&made.call_id);
            Ok((made.folder, media))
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

fn import(made: &Made) -> Result<Media> {
    let mut start = [0; 12];
    let mut file = std::fs::File::open(&made.download)?;
    std::io::Read::read(&mut file, &mut start)?;
    let extension = extension_of(made.order.kind, &start);
    let named = made.download.with_extension(extension);
    std::fs::copy(&made.download, &named)?;

    let name: String = made.order.prompt.chars().take(MAX_NAME_CHARS).collect();
    let imported = files::import_media_as(&made.folder, &named, name.clone(), |_| {});
    let kept = imported.and_then(|media| {
        if media.kind != made.order.kind.media_kind() {
            let _ = std::fs::remove_file(made.folder.join(&media.file));
            bail!("the model returned another kind of file");
        }
        if let Err(error) = add_to_library(&named, &media, made) {
            tracing::warn!(error = format!("{error:#}"), "cannot save to the library");
        }
        Ok(media)
    });
    let _ = std::fs::remove_file(&named);

    kept.context("the created file cannot be used")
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
            cost_micro_dollars: made.cost_micro_dollars,
        },
    };
    Library::open(&files::library_folder())?.add(file, item)?;

    Ok(())
}

// The claim of the stopped call ends a moment after the task is dropped.
fn give_up(call_id: &str) {
    remove_record(call_id);
    let Ok(ledger) = account::ledger() else {
        return;
    };
    for _ in 0..RELEASE_ATTEMPTS {
        let video = ledger
            .unfinished_videos()
            .ok()
            .and_then(|videos| videos.into_iter().find(|video| video.call_id() == call_id));
        if let Some(video) = video {
            video.discard();
            return;
        }
        std::thread::sleep(RELEASE_DELAY);
    }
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

    std::io::Write::write_all(&mut options.open(path)?, content)
}

fn record_of(call_id: &str) -> Option<Record> {
    read_records()
        .into_iter()
        .find(|record| record.call_id == call_id)
}

fn read_records() -> Vec<Record> {
    settings_folder()
        .and_then(|folder| std::fs::read(folder.join(RECORDS)).ok())
        .and_then(|content| serde_json::from_slice(&content).ok())
        .unwrap_or_default()
}

fn write_record(record: Record) {
    change_records(|records| records.push(record));
}

fn remove_record(call_id: &str) {
    if let Some(downloads) = downloads_folder() {
        let _ = std::fs::remove_file(source_of(&downloads, call_id));
        let _ = std::fs::remove_file(downloads.join(call_id));
    }
    change_records(|records| records.retain(|record| record.call_id != call_id));
}

fn change_records(change: impl FnOnce(&mut Vec<Record>)) {
    let _one_writer = RECORDS_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(folder) = settings_folder() else {
        return;
    };
    let mut records = read_records();
    change(&mut records);

    let written = serde_json::to_vec(&records)
        .map_err(std::io::Error::from)
        .and_then(|content| {
            let new = folder.join(format!("{RECORDS}.new"));
            std::fs::create_dir_all(&folder)?;
            write_private(&new, &content)?;
            std::fs::rename(new, folder.join(RECORDS))
        });
    if let Err(error) = written {
        tracing::warn!(%error, "cannot note a running video");
    }
}
