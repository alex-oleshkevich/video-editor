use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use editor_agent::{AgentCommand, CopyClipSettings, EditRequest, Submission, same_media};
use editor_core::{
    Author, Caption, CaptionId, ChatMessage, Clip, ClipId, Copied, DEFAULT_PICTURE_MICROS, Dropped,
    Editor, EffectId, EffectLayer, FrameRate, Item, Keyframe, Landing, MAX_TRACKS, Media, MediaId,
    MediaKind, MessageId, MusicClip, MusicId, OpenedProject, Operation, OperationError, Over,
    Overlay, OverlayId, PlacedClip, PlatformTable, Pointed, PreparedEdit, Project, ProjectHold,
    Refused, SaveQueue, StorageError, Target, TimeBase, Title, TitleId, TrackKind, Video, VideoId,
    captions_off_voice, load_project, media_path,
};
use editor_engine::{
    ExportFailure, ExportJob, ExportReadFailure, ExportStatus, free_path, has_green_screen,
    video_parts,
};
use editor_media::{ExportSettings, PEAKS_PER_SECOND, meme_volume};
use gpui::{
    App, AppContext, AsyncWindowContext, Context, Entity, EventEmitter, RenderImage, SharedString,
    Task, WeakEntity, Window,
};
use serde::{Deserialize, Serialize};

use crate::agent_layer::AgentLayer;
use crate::creation::{Aside, Change, Place, arrival};
use crate::echo::{Echo, differ_only_in_looks};
use crate::editor::speech_job::{installed_model, prefetch, stored_voice_words};
use crate::editor::track_name;
use crate::files;
use crate::language::{Language, tr};
use crate::playback::Playback;
use crate::settings::{AgentKind, Settings};

mod left_area;
mod range;
mod selection;
mod sticker;
pub use sticker::write_canvas;

pub use left_area::LeftArea;
pub use range::range_within;
use selection::place_changed;
pub use selection::{
    DEFAULT_STRENGTH, FileDropped, Shown, TITLE_CENTER, new_layer, new_music, new_title,
    phrase_in_style,
};

const THUMBNAIL_HEIGHT: u32 = 144;
const MAX_THUMBNAILS: i64 = 240;
const MIN_THUMBNAIL_MICROS: i64 = 500_000;
const QUIETEST_PEAK: u8 = 12;
const NAMED_REFUSED_FILES: usize = 3;
const EXPORT_POLL_MILLIS: u64 = 100;
const IMPORT_POLL_MILLIS: u64 = 100;
const FREEZE_MICROS: i64 = 1_000_000;
const RECORDING_VOLUME_PERCENT: u32 = 100;
const SPEECH_PREFETCH_POLL: Duration = Duration::from_secs(1);
const SAVE_PAUSE: Duration = Duration::from_millis(300);
const LONGEST_SAVE_WAIT: Duration = Duration::from_secs(2);

static SAVES: SaveQueue = SaveQueue::new();

pub fn open_project(folder: &Path) -> Result<OpenedProject, StorageError> {
    SAVES.open(folder)
}

/// Renames a project that is not open; its folder stays.
pub fn rename_project(folder: &Path, name: String) -> Result<(), StorageError> {
    let project_id = load_project(folder)?.project_id.to_string();
    SAVES.change_editor(folder, &project_id, |editor| {
        editor.rename_project(name);
        Ok(())
    })
}

/// Returns false when the project already has the media.
pub fn add_to_closed(
    folder: &Path,
    project_id: &str,
    media: Media,
    change: Option<&Change>,
    asked_by: Option<MessageId>,
    submission: &Submission,
) -> Result<bool, StorageError> {
    let mut change = change.cloned();
    if let Some(change) = &mut change {
        change.is_placed = false;
    }
    let author = asked_by.map_or(Author::Person, Author::Agent);
    let mut is_new = false;
    SAVES.change_editor(folder, project_id, |editor| {
        if editor.project().media(media.media_id).is_none() {
            is_new = true;
            // A stop can come until the project is written.
            if let Some(change) = &mut change {
                change.is_stopped |= submission.is_stopped();
            }
            let (operation, _) = arrival(editor.project(), change.as_ref(), None, media.clone());
            if editor.apply_arrival(author, operation).is_err() {
                editor
                    .apply_arrival(author, Operation::AddMedia { media })
                    .map_err(|error| StorageError::Damaged(error.to_string()))?;
            }
        }
        Ok(())
    })?;
    Ok(is_new)
}

pub fn write_waiting() -> Vec<(PathBuf, StorageError)> {
    let failed = SAVES.write();
    for (_, error) in &failed {
        tracing::warn!(%error, "cannot save the project");
    }
    failed
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Panel {
    Media,
    Text,
    Captions,
    Sound,
    Effects,
    Transitions,
    Color,
}

/// Evenly spaced small pictures of one source.
pub struct Filmstrip {
    step_micros: i64,
    time_base: TimeBase,
    pictures: Vec<Option<Arc<RenderImage>>>,
    is_loading: bool,
}

impl Filmstrip {
    /// Read to the end without one picture: the file is gone or damaged.
    pub fn is_unreadable(&self) -> bool {
        !self.is_loading && self.pictures.iter().all(Option::is_none)
    }

    pub fn at(&self, ticks: i64) -> Option<&Arc<RenderImage>> {
        let index = self.time_base.ticks_to_micros(ticks) / self.step_micros;
        let index = (index.max(0) as usize).min(self.pictures.len().saturating_sub(1));

        if self.is_loading {
            return self.pictures.get(index)?.as_ref();
        }
        let earlier = self.pictures.iter().take(index + 1).rev().flatten().next();
        earlier.or_else(|| self.pictures.iter().skip(index).flatten().next())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LibrarySave {
    Saving,
    Saved,
}

pub enum ExportFiles {
    Platforms(Vec<(SharedString, Option<Range<i64>>)>),
    Custom(SharedString),
}

pub struct Export {
    pub name: SharedString,
    pub target: Option<PathBuf>,
    is_custom: bool,
    settings: ExportSettings,
    project: Arc<Project>,
    edit: Arc<Project>,
    render_path: Option<PathBuf>,
    pub video_id: VideoId,
    message_id: Option<MessageId>,
    /// One part of the video, for a platform with a length limit.
    frames: Option<Range<i64>>,
    pub state: ExportState,
}

pub struct ExportNotice {
    pub message_id: MessageId,
    pub text: String,
}

impl EventEmitter<ExportNotice> for Session {}

/// A person changed this video by hand, or stepped through its history.
pub struct PersonEdited(pub VideoId);

impl EventEmitter<PersonEdited> for Session {}

/// Another video is open. An event, not a look at the state: a switch there and back counts.
pub struct VideoSwitched;

impl EventEmitter<VideoSwitched> for Session {}

pub enum ExportState {
    /// A video for a platform that takes parts, held until the pauses of these media are known.
    WaitingForSound {
        max_seconds: u32,
        unheard: Vec<MediaId>,
    },
    Queued,
    Preparing(Arc<()>),
    Running(ExportJob),
    /// The video is finished in the project; its copy goes to the chosen folder.
    Copying {
        job: ExportJob,
        rendered: PathBuf,
    },
    CopyFailed {
        rendered: PathBuf,
        reason: Option<std::io::ErrorKind>,
    },
    Done(PathBuf),
    Failed {
        missing_file: Option<String>,
        unreadable_source: Option<ExportReadFailure>,
        cause: Option<ExportFailure>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExportSummary {
    Percent(u32),
    Done,
    Failed,
}

#[derive(Clone, PartialEq)]
pub enum HeldOverVideo {
    /// The block on the timeline, and the words on it.
    Block(Landing, SharedString),
    Phrase(VideoId, CaptionId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CaptionSelection {
    Phrase(CaptionId),
    Track,
}

/// Where added files go besides the media of the project.
#[derive(Clone, Copy)]
pub enum AddTo {
    Media,
    /// The video: after this clip or at its end; a sound starts at the playhead.
    Video(Option<ClipId>),
    /// Media, and the end is told in `request_files`.
    Request,
}

/// What was typed on the first screen.
pub struct StartingRequest {
    pub text: String,
    /// The agent the person saw when they pressed send. `None`: the text only fills the input.
    pub agent: Option<(AgentKind, Option<AgentCommand>)>,
}

/// What became of the files the first request came with.
pub enum RequestFiles {
    Copying,
    Here(Vec<MediaId>),
    /// Stopped, or none of them arrived.
    Lost,
}

/// One open project: the document, the selection and the background work around it.
pub struct Session {
    folder: PathBuf,
    _hold: Arc<ProjectHold>,
    is_unsaved: bool,
    editor: Editor,
    video_id: VideoId,
    selected_clip: Option<ClipId>,
    selected_title: Option<TitleId>,
    selected_overlay: Option<OverlayId>,
    selected_captions: Option<CaptionSelection>,
    /// Selected beside the one the properties show.
    also: Vec<Item>,
    copied: Copied,
    selected_music: Option<MusicId>,
    selected_effect: Option<EffectId>,
    /// Frames of the video, the end left out. Never there together with a selected item.
    range: Option<(i64, i64)>,
    /// The project before an AI change, while the preview shows it beside the current one.
    pub compare: Option<Arc<Project>>,
    left: LeftArea,
    /// What the open speech tab would cut, as frame ranges of the video, for the timeline to show.
    pub hatched: Option<Arc<[(i64, i64)]>>,
    /// Set for a title that was just added: its words wait to be typed over.
    pub is_typing_requested: bool,
    /// What the timeline shows of a style held over the video.
    pub held_over_video: Option<HeldOverVideo>,
    green_screens: HashMap<PathBuf, Option<bool>>,
    /// Set when files have just been added to the media: the panel shows them.
    pub is_media_revealed: bool,
    /// The change being made is typing: what only repeats the words may draw after a pause.
    pub is_typed: bool,
    /// The step of a drag changed nothing the timeline shows.
    pub is_look_only: bool,
    pub echo: Entity<Echo>,
    pub agent_layer: Entity<AgentLayer>,
    pub playback: Entity<Playback>,
    filmstrips: HashMap<MediaId, Filmstrip>,
    peaks: HashMap<MediaId, Arc<Vec<u8>>>,
    speech_queue: VecDeque<(MediaId, PathBuf)>,
    speech_prefetch: Option<Task<()>>,
    analysing: Option<MediaId>,
    pub analysis_revision: usize,
    pub analysis_progress: Option<(i64, i64)>,
    pub has_speech_model: Option<bool>,
    pub source_picture: Option<Arc<RenderImage>>,
    /// The file and the source time of `source_picture`.
    pub source_moment: Option<(MediaId, i64)>,
    pub chosen_media_id: Option<MediaId>,
    /// The files of the project that went to the library since it was opened.
    pub library_saves: HashMap<MediaId, LibrarySave>,
    /// What the person asked for when making the project, for the chat to take.
    pub starting_request: Option<StartingRequest>,
    /// Written only when an `AddTo::Request` import ends.
    pub request_files: RequestFiles,
    /// The chat saved with the project, for the chat to take.
    pub restored_chat: Vec<ChatMessage>,
    /// Whose screen color the next click on the source picture gives.
    pub screen_pick: Option<Target>,
    source_picture_job: Option<Task<()>>,
    /// No video's history holds a removal: undo takes it from here until the project changes.
    removed_media: Option<(MediaId, Arc<Project>)>,
    pub(crate) pending_trim: Option<Arc<()>>,
    pub exports: Vec<Export>,
    pub message: Option<String>,
    /// The wav of a voice take that is not on the timeline yet.
    pub voice_take: Option<PathBuf>,
    /// News of something done. An error in `message` covers it.
    pub done_message: Option<String>,
    /// The file being copied into the project and how much of it is there, in percent.
    importing: Option<(SharedString, u64)>,
    /// The additions of files still under way: one for all the files added together.
    running_imports: usize,
    /// An edit of a group of files runs: the group is checked once, when it is finished.
    is_joining: bool,
    /// Set to end the copies under way, each of which holds it.
    import_stop: Arc<AtomicBool>,
    saving: Option<Task<()>>,
    /// When the oldest edit that is not written must be.
    save_due: Option<Instant>,
    exporting: Option<Task<()>>,
}

impl Session {
    /// `playback` shows `video_id`. The caller makes it away from the UI thread.
    pub fn open(
        folder: PathBuf,
        opened: OpenedProject,
        video_id: VideoId,
        playback: Playback,
        cx: &mut App,
    ) -> Entity<Self> {
        let OpenedProject {
            editor,
            hold,
            is_saved,
            ..
        } = opened;
        let playback = cx.new(|_| playback);

        let swept = folder.clone();
        cx.background_spawn(async move { files::sweep_export_parts(&swept) })
            .detach();

        cx.new(|cx| {
            let mut session = Self {
                folder,
                _hold: hold,
                is_unsaved: !is_saved,
                editor,
                video_id,
                selected_title: None,
                selected_clip: None,
                selected_overlay: None,
                selected_captions: None,
                also: Vec::new(),
                copied: Copied::default(),
                selected_music: None,
                selected_effect: None,
                range: None,
                compare: None,
                left: cx.global::<Settings>().left,
                hatched: None,
                is_typing_requested: false,
                held_over_video: None,
                green_screens: HashMap::new(),
                is_media_revealed: false,
                is_typed: false,
                is_look_only: false,
                echo: {
                    let session = cx.entity();
                    cx.new(|cx| Echo::new(&session, &playback, cx))
                },
                agent_layer: cx.new(|_| AgentLayer::default()),
                playback,
                filmstrips: HashMap::new(),
                peaks: HashMap::new(),
                speech_queue: VecDeque::new(),
                speech_prefetch: None,
                analysing: None,
                analysis_revision: 0,
                analysis_progress: None,
                has_speech_model: None,
                source_picture: None,
                source_moment: None,
                chosen_media_id: None,
                library_saves: HashMap::new(),
                starting_request: None,
                request_files: RequestFiles::Copying,
                restored_chat: Vec::new(),
                screen_pick: None,
                source_picture_job: None,
                removed_media: None,
                pending_trim: None,
                exports: Vec::new(),
                message: None,
                voice_take: None,
                done_message: None,
                importing: None,
                running_imports: 0,
                is_joining: false,
                import_stop: Arc::default(),
                saving: None,
                save_due: None,
                exporting: None,
            };
            for media in &session.project().clone().media {
                session.analyse(media, cx);
            }
            cx.on_release(|_, cx| {
                cx.background_spawn(async { write_waiting() }).detach();
            })
            .detach();
            session
        })
    }

    pub fn project(&self) -> &Arc<Project> {
        self.editor.project()
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub fn video_id(&self) -> VideoId {
        self.video_id
    }

    pub fn video(&self) -> &Video {
        let project = self.editor.project();
        project
            .video(self.video_id)
            .unwrap_or_else(|| &project.videos[0])
    }

    pub fn selected_clip(&self) -> Option<PlacedClip<'_>> {
        self.video().placed_clip(self.selected_clip?)
    }

    pub fn select(&mut self, clip_id: Option<ClipId>, cx: &mut Context<Self>) {
        if self.range.take().is_some() {
            cx.notify();
        }
        if self.chosen_media_id.take().is_some() {
            cx.notify();
        }
        if !self.also.is_empty() {
            self.also.clear();
            cx.notify();
        }
        let has_other = self.selected_title.is_some()
            || self.selected_overlay.is_some()
            || self.selected_captions.is_some()
            || self.selected_music.is_some()
            || self.selected_effect.is_some();
        let left = match clip_id {
            Some(_) => self.left.selected(),
            None if self.has_selection() => self.left.deselected(),
            None => self.left,
        };
        if self.selected_clip != clip_id || self.left != left || has_other {
            self.selected_clip = clip_id;
            self.selected_title = None;
            self.selected_captions = None;
            self.selected_music = None;
            self.selected_effect = None;
            self.selected_overlay = None;
            self.left = left;
            cx.notify();
        }
    }

    pub fn selected_captions(&self) -> Option<CaptionSelection> {
        self.selected_captions
    }

    pub fn selected_phrase(&self) -> Option<&Caption> {
        let Some(CaptionSelection::Phrase(selected)) = self.selected_captions else {
            return None;
        };
        self.video()
            .captions
            .iter()
            .find(|caption| caption.caption_id == selected)
    }

    /// The selected phrase with the next one added, and the id of the one that goes away.
    pub fn joined_phrase(&self) -> Option<(Caption, CaptionId)> {
        let phrase = self.selected_phrase()?;
        let next = self.phrase_after(phrase)?;

        Some((phrase.joined(next)?, next.caption_id))
    }

    pub fn phrase_after(&self, phrase: &Caption) -> Option<&Caption> {
        let mut captions = self.video().captions.iter();
        captions.find(|caption| caption.caption_id == phrase.caption_id)?;

        captions.next()
    }

    pub fn join_phrases(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((caption, caption_id)) = self.joined_phrase() else {
            return;
        };
        let video_id = self.video_id;
        let operations = vec![
            Operation::UpdateCaption { video_id, caption },
            Operation::DeleteCaption {
                video_id,
                caption_id,
            },
        ];
        self.apply(Operation::Batch { operations }, window, cx);
    }

    pub fn selected_music(&self) -> Option<&MusicClip> {
        let music_id = self.selected_music?;
        self.video()
            .music
            .iter()
            .find(|music| music.music_id == music_id)
    }

    pub fn select_music(&mut self, music_id: MusicId, cx: &mut Context<Self>) {
        self.select(None, cx);
        self.selected_music = Some(music_id);
        self.left = self.left.selected();
        cx.notify();
    }

    pub fn selected_effect(&self) -> Option<&EffectLayer> {
        let effect_id = self.selected_effect?;
        self.video()
            .effects
            .iter()
            .find(|layer| layer.effect_id == effect_id)
    }

    pub fn select_effect(&mut self, effect_id: EffectId, cx: &mut Context<Self>) {
        self.select(None, cx);
        self.selected_effect = Some(effect_id);
        // The color panel edits a layer too.
        let panel = match self.panel() {
            Some(Panel::Color) => Panel::Color,
            _ => Panel::Effects,
        };
        self.show_panel(Some(panel), cx);
    }

    pub fn select_captions(&mut self, captions: CaptionSelection, cx: &mut Context<Self>) {
        self.select(None, cx);
        self.selected_captions = Some(captions);
        self.left = self.left.selected();
        cx.notify();
    }

    pub fn selected_overlay(&self) -> Option<&Overlay> {
        let overlay_id = self.selected_overlay?;
        self.video()
            .overlays
            .iter()
            .find(|overlay| overlay.overlay_id == overlay_id)
    }

    pub fn select_overlay(&mut self, overlay_id: OverlayId, cx: &mut Context<Self>) {
        self.also.clear();
        self.range = None;
        self.chosen_media_id = None;
        self.selected_overlay = Some(overlay_id);
        self.selected_clip = None;
        self.selected_title = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.selected_effect = None;
        self.left = self.left.selected();
        cx.notify();
    }

    pub fn selected_title(&self) -> Option<&Title> {
        let title_id = self.selected_title?;
        self.video()
            .titles
            .iter()
            .find(|title| title.title_id == title_id)
    }

    pub fn select_title(&mut self, title_id: TitleId, cx: &mut Context<Self>) {
        self.also.clear();
        self.range = None;
        self.chosen_media_id = None;
        self.selected_title = Some(title_id);
        self.selected_clip = None;
        self.selected_overlay = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.selected_effect = None;
        self.left = self.left.selected();
        cx.notify();
    }

    pub fn left(&self) -> LeftArea {
        self.left
    }

    /// The panel on screen.
    pub fn panel(&self) -> Option<Panel> {
        self.left.panel()
    }

    pub fn show_panel(&mut self, panel: Option<Panel>, cx: &mut Context<Self>) {
        self.arrange_left(LeftArea::with_panel(panel), cx);
    }

    /// The person's own choice, kept for the next start.
    pub fn arrange_left(&mut self, left: LeftArea, cx: &mut Context<Self>) {
        self.left = left;
        Settings::change(|settings| settings.left = left, cx);
        cx.notify();
    }

    /// For what has its controls among the properties.
    pub fn open_properties(&mut self, cx: &mut Context<Self>) {
        if !self.left.has_properties() {
            self.left = self.left.toggled_properties();
            cx.notify();
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Copies a file of the project into the library; the task says whether it is there. `None`
    /// when it is there or on its way already.
    pub fn save_to_library(
        &mut self,
        media: &Media,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<Task<bool>> {
        let media_id = media.media_id;
        let name = media.name.clone();
        let is_generated = media.is_generated;
        if self.library_saves.contains_key(&media_id) {
            return None;
        }
        self.library_saves.insert(media_id, LibrarySave::Saving);
        cx.notify();

        Some(cx.spawn(async move |session, cx| {
            let saved = cx
                .background_spawn(async move {
                    files::save_to_library(&path, name, false, is_generated)
                })
                .await;
            let is_saved = saved.is_ok();
            let _ = session.update(cx, |session, cx| {
                if is_saved {
                    session.library_saves.insert(media_id, LibrarySave::Saved);
                } else {
                    tracing::warn!(%media_id, "cannot save to the library");
                    session.library_saves.remove(&media_id);
                    session.message = Some(
                        tr(
                            "Could not save to the library. Check the free disk space",
                            "Не удалось сохранить в библиотеку. Проверьте место на диске",
                        )
                        .into(),
                    );
                }
                cx.notify();
            });
            is_saved
        }))
    }

    pub fn media_file(&self, media: &Media) -> Option<PathBuf> {
        media_path(&self.folder, &media.file)
    }

    /// Asks once for each file, off the UI thread, whether it has a green screen.
    pub fn read_green_screen(&mut self, file: &Path, cx: &mut Context<Self>) {
        if self.green_screens.contains_key(file) {
            return;
        }
        self.green_screens.insert(file.to_owned(), None);
        let (folder, file) = (self.folder.clone(), file.to_owned());
        cx.spawn(async move |session, cx| {
            let path = file.clone();
            let found = cx
                .background_spawn(async move { read_screen(&folder, &path) })
                .await;
            let _ = session.update(cx, |session, cx| {
                session.green_screens.insert(file, found.ok());
                cx.notify();
            });
        })
        .detach();
    }

    /// `None` until the file is read, and when it cannot be.
    pub fn green_screen(&self, file: &Path) -> Option<bool> {
        self.green_screens.get(file).copied().flatten()
    }

    /// The clips a color, a filter or an effect goes to: the selected ones, or the one on the screen.
    pub fn look_targets(&self, cx: &App) -> Vec<ClipId> {
        let picked = self.picked_clips();
        if !picked.is_empty() {
            return picked;
        }
        let under = self.video().clip_at(self.playback.read(cx).frame());

        under
            .map(|placed| placed.clip.clip_id)
            .into_iter()
            .collect()
    }

    /// The first of them, whose values the panels show.
    pub fn current_clip(&self, cx: &App) -> Option<PlacedClip<'_>> {
        self.video().placed_clip(*self.look_targets(cx).first()?)
    }

    /// `change` made to each of the clips, as one step of the history.
    pub fn for_clips(
        &self,
        clip_ids: &[ClipId],
        change: impl Fn(&Clip) -> Option<Operation>,
    ) -> Option<Operation> {
        let clips = self.video().clips.iter();
        let chosen = clips.filter(|clip| clip_ids.contains(&clip.clip_id));

        one_step(chosen.filter_map(change).collect())
    }

    /// Whether the clips have the same value, so it can show as the current choice.
    pub fn clips_share<T: PartialEq>(
        &self,
        clip_ids: &[ClipId],
        value: impl Fn(&Clip) -> T,
    ) -> bool {
        let clips = self.video().clips.iter();
        let mut values = clips
            .filter(|clip| clip_ids.contains(&clip.clip_id))
            .map(value);
        let first = values.next();

        values.all(|value| Some(value) == first)
    }

    /// The two clips at the cut that is closest to the playhead.
    pub fn nearest_cut(&self, cx: &App) -> Option<(PlacedClip<'_>, PlacedClip<'_>)> {
        let frame = self.playback.read(cx).frame();

        self.video().nearest_cut(frame)
    }

    pub fn filmstrip(&self, media_id: MediaId) -> Option<&Filmstrip> {
        self.filmstrips.get(&media_id)
    }

    pub fn peaks(&self, media_id: MediaId) -> Option<&Arc<Vec<u8>>> {
        self.peaks.get(&media_id)
    }

    /// An edit by hand: a locked track refuses it and says so.
    /// The person left a field or pressed Enter: everything draws now.
    pub fn draw_typed(&mut self, cx: &mut Context<Self>) {
        self.is_typed = false;
        cx.notify();
    }

    pub fn apply(&mut self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        let removed = match operation {
            Operation::SetMediaRemoved {
                media_id,
                is_removed: true,
            } => Some(media_id),
            _ => None,
        };
        let before = self.project().clone();
        let result = self.editor.apply(operation);
        let removed = removed.filter(|_| result.is_ok());
        self.finish_person_edit(before, result, window, cx);
        if let Some(media_id) = removed {
            self.removed_media = Some((media_id, self.project().clone()));
        }
    }

    pub fn commit_trim(&mut self, edit: PreparedEdit, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.project().clone();
        if let Some(result) = self.editor.commit_prepared(edit) {
            self.finish_person_edit(before, result, window, cx);
        }
    }

    fn finish_person_edit(
        &mut self,
        before: Arc<Project>,
        result: Result<(), OperationError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.screen_pick = None;
        self.source_picture = None;
        self.source_picture_job = None;
        self.finish_operation(result, window, cx);
        self.tell_person_edit(&before, cx);
        if !self.is_joining {
            self.warn_captions_off_voice(before, self.video_id, cx);
        }
    }

    pub fn open_render_edit(
        &mut self,
        edit: &Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(video) = edit.videos.first().filter(|video| {
            edit.project_id == self.project().project_id
                && self.project().video(video.video_id).is_some()
        }) else {
            self.message = Some(
                tr(
                    "This edit is unavailable. Open another finished video",
                    "Этот монтаж недоступен. Откройте другое готовое видео",
                )
                .into(),
            );
            cx.notify();
            return false;
        };
        let before = self.project().clone();
        let result = self.editor.restore_video(video.clone());
        let opened = result.is_ok();
        if opened {
            self.compare = None;
            self.source_picture = None;
            self.source_picture_job = None;
            if self.video_id != video.video_id {
                self.open_video(video.video_id, window, cx);
            }
        }
        self.finish_operation(result, window, cx);
        self.tell_person_edit(&before, cx);
        opened
    }

    fn tell_person_edit(&self, before: &Arc<Project>, cx: &mut Context<Self>) {
        let after = self.project();
        if Arc::ptr_eq(before, after) {
            return;
        }
        self.agent_layer.update(cx, |layer, cx| layer.hide(cx));
        // A video that was not there before is not a changed one: the agent adds videos too.
        for video in &before.videos {
            if after.video(video.video_id) != Some(video) {
                cx.emit(PersonEdited(video.video_id));
            }
        }
    }

    /// Says when an edit by hand took captions off the voiceover they were on.
    fn warn_captions_off_voice(
        &self,
        before: Arc<Project>,
        video_id: VideoId,
        cx: &mut Context<Self>,
    ) {
        let after = self.project().clone();
        if Arc::ptr_eq(&before, &after) {
            return;
        }
        let folder = self.folder.clone();
        cx.spawn(async move |session, cx| {
            let edited = after.clone();
            let is_off = cx
                .background_spawn(async move {
                    let speech = stored_voice_words(&folder, &before, video_id);
                    let videos = (before.video(video_id), edited.video(video_id));
                    let (Some(old), Some(new)) = videos else {
                        return false;
                    };
                    !captions_off_voice(&edited, old, new, &speech).is_empty()
                })
                .await;
            let _ = session.update(cx, |session, cx| {
                // A newer edit makes this old news.
                if is_off && Arc::ptr_eq(&after, session.project()) {
                    let warning = tr(
                        "Captions no longer match the voiceover. Undo, or use \
                         Captions from speech again",
                        "Субтитры разошлись с озвучкой. Отмените правку или снова \
                         сделайте субтитры из речи",
                    );
                    match &mut session.message {
                        None => session.message = Some(warning.into()),
                        // A refused file of the same drop keeps its reason.
                        Some(message) if !message.contains(warning) => {
                            *message = format!("{message}. {warning}");
                        }
                        Some(_) => {}
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Tells the person why an operation was refused.
    pub fn finish_operation(
        &mut self,
        result: Result<(), OperationError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Err(OperationError::SourceTooShort) => {
                self.message = Some(source_too_short().to_owned());
                cx.notify();
            }
            Err(OperationError::LockedTrack(kind, index)) => {
                self.message = Some(self.locked_message(kind, index));
                cx.notify();
            }
            Err(OperationError::DetachedSound) => {
                self.message = Some(
                    tr(
                        "The sound of this clip is detached and has no speed. Delete that sound \
                         and turn the clip's sound back on, then change the pace",
                        "Звук этого клипа отделён и не меняет темп. Удалите этот звук, включите \
                         звук клипа и затем меняйте темп",
                    )
                    .to_owned(),
                );
                cx.notify();
            }
            Err(OperationError::InvalidProject(reason)) => {
                tracing::info!(reason, "operation refused");
                self.message = Some(invalid_edit_text(&reason).to_owned());
                cx.notify();
            }
            result => self.finish_edit(result.map_err(|error| error.to_string()), window, cx),
        }
    }

    /// Why nothing can be let go at that place of the timeline.
    pub fn refused_drop(&self, refused: Refused) -> String {
        match refused {
            Refused::NoVideo => tr("Add a video first", "Сначала добавьте видео").to_owned(),
            Refused::Locked(kind, index) => self.locked_message(kind, index),
            Refused::NoPhrase | Refused::NoPhraseInFrame if self.video().captions.is_empty() => {
                tr("There are no captions yet", "Субтитров пока нет").to_owned()
            }
            Refused::NoPhrase => tr(
                "Drop it on a phrase or on the track name",
                "Бросьте на фразу или на название дорожки",
            )
            .to_owned(),
            Refused::NoPhraseInFrame => {
                tr("No phrase in the frame now", "В кадре сейчас нет фразы").to_owned()
            }
            Refused::NoRoom => tr(
                "There is no room left in the video",
                "В видео не осталось места",
            )
            .to_owned(),
            Refused::NoFreeTrack => tr(
                "No free track at this time",
                "В это время нет свободной дорожки",
            )
            .to_owned(),
            Refused::SoundOnVideo => {
                tr("Drop a sound on the timeline", "Звук бросают на таймлайн").to_owned()
            }
            Refused::NoClip => tr(
                "Drop it on a clip or above the clips",
                "Бросьте на клип или над клипами",
            )
            .to_owned(),
            Refused::TooManyLayers => too_many_layers().to_owned(),
            Refused::NoCut => tr(
                "Drop a transition on a cut between two clips",
                "Переход бросают на стык двух клипов",
            )
            .to_owned(),
            Refused::Hidden(kind) => format!(
                "{} «{}» {}",
                tr("The track", "Дорожка"),
                track_name(self.video(), kind, 0),
                tr(
                    "is hidden. Show it to add this",
                    "скрыта. Чтобы добавить, покажите её"
                ),
            ),
        }
    }

    fn locked_message(&self, kind: TrackKind, index: u32) -> String {
        let name = track_name(self.video(), kind, index);
        format!(
            "{} «{name}» {}",
            tr("The track", "Дорожка"),
            tr(
                "is locked. Unlock it to change it",
                "заблокирована. Чтобы изменить, снимите замок"
            )
        )
    }

    /// The selected clip shows this file instead, at the same length and place.
    pub fn replace_source(
        &mut self,
        media_id: MediaId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(placed) = self.selected_clip() {
            let operation = Operation::ReplaceClipSource {
                video_id: self.video_id(),
                clip_id: placed.clip.clip_id,
                media_id,
                source_start: 0,
            };
            self.apply(operation, window, cx);
        }
    }

    /// The selected clips other than the one whose properties are shown.
    pub fn settings_targets(&self) -> Vec<ClipId> {
        let from = self.selected_clip().map(|placed| placed.clip.clip_id);
        let mut targets = self.picked_clips();
        targets.retain(|clip_id| Some(*clip_id) != from);

        targets
    }

    /// Colour, frame and effects of the shown clip go to the other selected clips in one step.
    pub fn copy_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(placed) = self.selected_clip() else {
            return;
        };
        let request = EditRequest::CopyClipSettings(CopyClipSettings {
            from_clip_id: placed.clip.clip_id,
            to_clip_ids: self.settings_targets(),
        });
        // Refused only when there is no clip to copy to: then nothing happens.
        if let Ok(operation) = request.operation(self.project(), self.video_id()) {
            self.apply(operation, window, cx);
        }
    }

    /// The next steps of a drag that started with `apply`.
    pub fn apply_drag(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A refused step keeps the last good one: the edge simply stops under the mouse.
        let before = self.project().clone();
        match self.editor.replace_last(operation) {
            Ok(true) => {
                let video = before.video(self.video_id);
                self.is_look_only =
                    video.is_some_and(|before| differ_only_in_looks(before, self.video()));
                self.finish_operation(Ok(()), window, cx);
                self.tell_person_edit(&before, cx);
            }
            Err(
                error @ (OperationError::LockedTrack(..)
                | OperationError::InvalidProject(_)
                | OperationError::DetachedSound),
            ) => {
                self.finish_operation(Err(error), window, cx);
            }
            _ => {}
        }
    }

    pub fn apply_agent_edit(
        &mut self,
        message_id: MessageId,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let before = self.project().clone();
        let result = self.editor.apply_as(Author::Agent(message_id), operation);
        self.finish_agent_edit(message_id, before, result, window, cx)
    }

    fn finish_agent_edit(
        &mut self,
        message_id: MessageId,
        before: Arc<Project>,
        result: Result<(), OperationError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        result?;
        self.finish_edit(Ok(()), window, cx);
        self.show_agent_edit(message_id, before, cx);

        Ok(())
    }

    fn show_agent_edit(&self, message_id: MessageId, before: Arc<Project>, cx: &mut Context<Self>) {
        let after = self.project();
        let video_id = self.video_id;
        self.agent_layer.update(cx, |layer, cx| {
            layer.edited(message_id, before, after, video_id, cx)
        });
    }

    pub fn applied_steps(&self) -> usize {
        self.editor.applied(self.video_id)
    }

    pub fn can_undo(&self) -> bool {
        self.pending_trim.is_some()
            || self.removed_media.is_some()
            || self.editor.can_undo(self.video_id)
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_trim.take().is_some() {
            let project = self.project().clone();
            let video_id = self.video_id;
            self.playback.update(cx, |playback, cx| {
                playback.set_project(project, video_id, window, cx);
            });
            cx.notify();
            return;
        }
        let Some((media_id, _)) = self.removed_media.take() else {
            let before = self.project().clone();
            self.editor.undo(self.video_id);
            self.finish_edit(Ok(()), window, cx);
            return self.tell_person_edit(&before, cx);
        };
        let brought_back = Operation::SetMediaRemoved {
            media_id,
            is_removed: false,
        };
        self.apply(brought_back, window, cx);
    }

    pub fn undo_agent_step(
        &mut self,
        message_id: MessageId,
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let before = self.project().clone();
        let result = self.editor.undo_as(Author::Agent(message_id), video_id);
        self.finish_agent_edit(message_id, before, result, window, cx)
    }

    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.project().clone();
        self.editor.redo(self.video_id);
        self.finish_edit(Ok(()), window, cx);
        self.tell_person_edit(&before, cx);
    }

    pub fn return_to(
        &mut self,
        author: Author,
        video_id: VideoId,
        step_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let before = self.project().clone();
        let result = self.editor.return_to(author, video_id, step_id);
        if result.is_ok() {
            self.removed_media = None;
        }

        if let Author::Agent(message_id) = author {
            return self.finish_agent_edit(message_id, before, result, window, cx);
        }
        self.finish_operation(result, window, cx);
        self.tell_person_edit(&before, cx);
        Ok(())
    }

    pub fn add_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.project().videos.len() + 1;
        let name = format!("{} {number}", tr("Video", "Видео"));
        self.add_named_video(name, window, cx);
    }

    pub fn add_named_video(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VideoId {
        let video = Video::vertical(name);
        let video_id = video.video_id;

        self.apply(
            Operation::AddVideo {
                video: Box::new(video),
                after: None,
            },
            window,
            cx,
        );
        self.open_video(video_id, window, cx);
        video_id
    }

    pub fn show(
        &mut self,
        items: Vec<Item>,
        frame: Option<i64>,
        is_playing: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_source_preview(cx);
        if !items.is_empty() {
            self.pick(items, cx);
        }
        self.playback.update(cx, |playback, cx| {
            if let Some(frame) = frame {
                playback.seek(frame, window, cx);
            }
            if is_playing.is_some_and(|wanted| wanted != playback.is_playing()) {
                playback.toggle(window, cx);
            }
        });
    }

    /// The copy lands after its original and opens.
    pub fn duplicate_video(
        &mut self,
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(original) = self.project().video(video_id) else {
            return;
        };
        let mut copy = original.clone();
        copy.video_id = VideoId::new();
        copy.name = format!("{} {}", original.name, tr("copy", "копия"));
        let copy_id = copy.video_id;

        self.apply(
            Operation::AddVideo {
                video: Box::new(copy),
                after: Some(video_id),
            },
            window,
            cx,
        );
        self.open_video(copy_id, window, cx);
    }

    /// The last video stays. When the open one goes, its neighbour opens.
    pub fn delete_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        let videos = &self.project().videos;
        let Some(at) = videos.iter().position(|video| video.video_id == video_id) else {
            return;
        };
        let neighbour = videos
            .get(at + 1)
            .or_else(|| videos.get(at.checked_sub(1)?));
        let Some(neighbour_id) = neighbour.map(|video| video.video_id) else {
            return;
        };
        if video_id == self.video_id {
            self.open_video(neighbour_id, window, cx);
        }

        self.apply(Operation::DeleteVideo { video_id }, window, cx);
    }

    pub fn open_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        // Before and after belongs to the video it was started on.
        if self.video_id != video_id {
            self.pending_trim = None;
            self.compare = None;
            self.agent_layer.update(cx, |layer, cx| layer.hide(cx));
            cx.emit(VideoSwitched);
        }
        self.video_id = video_id;
        if self.has_selection() {
            self.left = self.left.deselected();
        }
        Settings::remember_video(self.project().project_id, video_id, cx);
        self.selected_clip = None;
        self.selected_title = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.selected_overlay = None;
        self.selected_effect = None;
        self.also.clear();
        self.range = None;

        let project = self.project().clone();
        self.playback.update(cx, |playback, cx| {
            playback.set_project(project, video_id, window, cx);
            playback.seek(0, window, cx);
        });
        cx.notify();
    }

    pub fn split_at_playhead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.range.is_some() {
            self.split_range(window, cx);
            return;
        }
        let frame = self.playback.read(cx).frame();
        // A selected phrase never falls back to cutting the video.
        if let Some(phrase) = self.selected_phrase() {
            if let Some((first, second)) = phrase.split(frame) {
                let video_id = self.video_id;
                let operations = vec![
                    Operation::UpdateCaption {
                        video_id,
                        caption: first,
                    },
                    Operation::AddCaption {
                        video_id,
                        caption: second,
                    },
                ];
                self.apply(Operation::Batch { operations }, window, cx);
            }
            return;
        }
        if let Some(layer) = self.selected_effect() {
            if layer.start < frame && frame < layer.end() {
                let video_id = self.video_id;
                let left = layer.with_span(layer.start, frame - layer.start, 0);
                let right = EffectLayer {
                    effect_id: EffectId::new(),
                    ..layer.with_span(frame, layer.end() - frame, left.duration)
                };
                self.apply(
                    Operation::Batch {
                        operations: vec![
                            Operation::SetEffectLayer {
                                video_id,
                                layer: left,
                            },
                            Operation::AddEffectLayer {
                                video_id,
                                layer: right,
                            },
                        ],
                    },
                    window,
                    cx,
                );
            }
            return;
        }
        if self.selected_music().is_some() {
            self.split_music(frame, window, cx);
            return;
        }
        let Some(placed) = self.video().clip_at(frame) else {
            return;
        };

        let operation = Operation::SplitClip {
            video_id: self.video_id,
            clip_id: placed.clip.clip_id,
            at: frame - placed.start,
        };
        self.apply(operation, window, cx);
    }

    pub fn keyframes(&self, target: Target) -> Option<(i64, i64, &[Keyframe])> {
        let video = self.video();
        match target {
            Target::ClipId(clip_id) => {
                let placed = video.placed_clip(clip_id)?;
                Some((placed.start, placed.clip.duration, &placed.clip.keyframes))
            }
            Target::OverlayId(overlay_id) => {
                let overlay = video
                    .overlays
                    .iter()
                    .find(|overlay| overlay.overlay_id == overlay_id)?;
                Some((overlay.start, overlay.duration, &overlay.keyframes))
            }
        }
    }

    pub fn freeze_at_playhead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        let Some(placed) = self.selected_clip() else {
            return;
        };
        let duration = self.video().frame_rate.nearest_frame(FREEZE_MICROS).max(1);
        match editor_agent::freeze_frame(
            self.project(),
            self.video(),
            placed.clip.clip_id,
            (frame, duration),
        ) {
            Ok(operation) => self.apply(operation, window, cx),
            Err(_) => {
                self.message = Some(
                    tr(
                        "Move the playhead onto the selected clip",
                        "Поставьте бегунок на выбранный клип",
                    )
                    .into(),
                );
                cx.notify();
            }
        }
    }

    fn split_music(&mut self, frame: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(music) = self.selected_music() else {
            return;
        };
        let head = frame - music.start;
        if head <= 0 || head >= music.duration {
            return;
        }
        let micros = self.video().frame_rate.frames_to_micros(head);
        let ticks = self
            .project()
            .media(music.media_id)
            .map_or(0, |media| media.time_base.micros_to_ticks(micros));
        let video_id = self.video_id;
        let first = MusicClip {
            duration: head,
            fade_out: 0,
            ..music.clone()
        };
        let second = MusicClip {
            music_id: MusicId::new(),
            start: frame,
            duration: music.duration - head,
            source_start: music.source_start + ticks,
            fade_in: 0,
            keyframes: music.keyframes_from(head),
            ..music.clone()
        };
        let is_later = |caption: &&Caption| {
            caption.anchor_music_id == Some(music.music_id)
                && caption.start + caption.duration / 2 >= frame
        };
        let captions = self.video().captions.iter().filter(is_later);
        let retied = captions.map(|caption| Operation::UpdateCaption {
            video_id,
            caption: Caption {
                anchor_music_id: Some(second.music_id),
                ..caption.clone()
            },
        });
        let mut operations: Vec<Operation> = retied.collect();
        operations.extend([
            Operation::UpdateMusic {
                video_id,
                music: first,
            },
            Operation::AddMusic {
                video_id,
                music: second,
            },
        ]);
        self.apply(Operation::Batch { operations }, window, cx);
    }

    pub fn has_selection(&self) -> bool {
        self.selected_clip.is_some()
            || self.selected_title.is_some()
            || self.selected_overlay.is_some()
            || self.selected_captions.is_some()
            || self.selected_music.is_some()
            || self.selected_effect.is_some()
    }

    fn finish_edit(
        &mut self,
        result: Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = result {
            tracing::info!(message, "operation refused");
            return;
        }

        self.done_message = None;
        self.pending_trim = None;
        if let Some((_, project)) = &self.removed_media
            && project != self.project()
        {
            self.removed_media = None;
        }
        // What was refused before this edit is old news.
        self.message = None;

        let had_selection = self.has_selection();
        if !self.also.is_empty() {
            let mut also = std::mem::take(&mut self.also);
            also.retain(|item| self.video().span(*item).is_some());
            self.also = also;
        }
        if self.selected_clip().is_none() {
            self.selected_clip = None;
        }
        if self.selected_title().is_none() {
            self.selected_title = None;
        }
        if self.selected_overlay().is_none() {
            self.selected_overlay = None;
        }
        if self.selected_music().is_none() {
            self.selected_music = None;
        }
        if self.selected_effect().is_none() {
            self.selected_effect = None;
        }
        if let Some(CaptionSelection::Phrase(caption_id)) = self.selected_captions {
            let captions = &self.video().captions;
            if !captions
                .iter()
                .any(|caption| caption.caption_id == caption_id)
            {
                self.selected_captions = None;
            }
        }
        if had_selection && !self.has_selection() {
            self.left = self.left.deselected();
        }
        let duration = self.video().duration();
        self.range = self.range.and_then(|(from, to)| {
            let to = to.min(duration);
            (from < to).then_some((from, to))
        });
        let project = self.project().clone();
        let video_id = self.video_id;
        self.playback.update(cx, |playback, cx| {
            playback.set_project(project, video_id, window, cx);
        });
        self.save_soon(cx);
        cx.notify();
    }

    /// A newer edit replaces the waiting save, so a drag writes the file once. Edits that keep
    /// coming are still written after `LONGEST_SAVE_WAIT`.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        SAVES.put_editor(self.folder.clone(), self.editor.clone());

        let now = Instant::now();
        let due = *self.save_due.get_or_insert(now + LONGEST_SAVE_WAIT);
        // The waiting task is about to fire.
        if due <= now {
            return;
        }
        let wait = SAVE_PAUSE.min(due - now);
        self.saving = Some(cx.spawn(async move |session, cx| {
            cx.background_executor().timer(wait).await;
            // The write is detached: the next edit drops this task.
            let _ = session.update(cx, |session, cx| {
                session.save_due = None;
                session.save_again(cx);
            });
        }));
    }

    /// Whether the newest changes have not reached the disk.
    pub fn is_unsaved(&self) -> bool {
        self.is_unsaved
    }

    pub fn save_again(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |session, cx| {
            let failed = cx.background_spawn(async { write_waiting() }).await;
            let _ = session.update(cx, |session, cx| session.is_written(&failed, cx));
        })
        .detach();
    }

    fn is_written(&mut self, failed: &[(PathBuf, StorageError)], cx: &mut Context<Self>) {
        let is_unsaved = failed.iter().any(|(folder, _)| folder == &self.folder);
        if self.is_unsaved != is_unsaved {
            self.is_unsaved = is_unsaved;
            cx.notify();
        }
    }

    pub fn is_exporting(&self) -> bool {
        self.exporting.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let jobs: Vec<_> = self
            .exports
            .drain(..)
            .filter_map(|export| match export.state {
                ExportState::Running(job) | ExportState::Copying { job, .. } => Some(job),
                _ => None,
            })
            .collect();
        for job in &jobs {
            job.cancel();
        }
        self.exporting = None;
        self.saving = None;
        self.save_due = None;
        self.import_stop.store(true, Ordering::Relaxed);
        // A later addition, if the person stays after all, is not stopped.
        self.import_stop = Arc::default();
        // Held until the copies end: a file that just landed still has to reach the project.
        let held = cx.entity();
        // The person chose to leave without a take that is not on the timeline.
        let take = self.voice_take.take();

        cx.spawn(async move |session, cx| {
            let executor = cx.background_executor().clone();
            if let Some(take) = take {
                let removed = executor
                    .spawn(async move { std::fs::remove_file(take) })
                    .await;
                if removed.is_err() {
                    tracing::warn!("cannot remove a dropped voice take");
                }
            }
            while held.read_with(cx, |session, _| session.is_importing())
                || jobs
                    .iter()
                    .any(|job| matches!(job.status(), ExportStatus::Running { .. }))
            {
                executor
                    .timer(std::time::Duration::from_millis(EXPORT_POLL_MILLIS))
                    .await;
            }
            let failed = executor.spawn(async { write_waiting() }).await;
            let _ = session.update(cx, |session, cx| session.is_written(&failed, cx));
        })
    }

    /// The system picker, then an import.
    pub fn choose_files(&mut self, to: AddTo, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |session, cx| {
            let Some(files) = rfd::AsyncFileDialog::new()
                .set_title(tr("Add files", "Добавить файлы"))
                .pick_files()
                .await
            else {
                return;
            };
            let paths: Vec<PathBuf> = files.iter().map(|file| file.path().to_owned()).collect();
            let _ = session.update_in(cx, |session, window, cx| {
                session.import(paths, to, window, cx)
            });
        })
        .detach();
    }

    pub fn import(
        &mut self,
        paths: Vec<PathBuf>,
        to: AddTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder.clone();
        // What the last import could not do is old news now.
        self.message = None;
        let stop = self.start_import(cx);
        // The person may open another video while the files are copied.
        let video_id = self.video_id;
        let has_paths = !paths.is_empty();

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            let mut has_source_folder_error = false;
            let mut step = None;
            let mut after = match to {
                AddTo::Video(after) => after,
                AddTo::Media | AddTo::Request => None,
            };
            let mut added = Vec::new();
            // Music is cut to the length of the video, so sounds wait for the pictures.
            let mut sounds = Vec::new();
            for path in paths {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let folder = folder.clone();
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let imported =
                    copy_into_project(&session, folder, path, None, stop.clone(), cx).await;

                match imported {
                    Ok(media)
                        if matches!(to, AddTo::Video(_)) && media.kind == MediaKind::Audio =>
                    {
                        sounds.push(media);
                    }
                    Ok(media) => {
                        let _ = session.update_in(cx, |session, window, cx| match to {
                            AddTo::Media | AddTo::Request => {
                                session.add_source(&media, window, cx);
                                added.push(media.media_id);
                            }
                            AddTo::Video(_) => {
                                session.join_step(&mut step, video_id, cx, |session, cx| {
                                    after = session.add_media(video_id, media, after, window, cx);
                                });
                            }
                        });
                    }
                    Err(error) => {
                        if error.is::<StorageError>() {
                            has_source_folder_error = true;
                            break;
                        }
                        tracing::info!("import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update_in(cx, |session, window, cx| {
                for media in sounds {
                    session.join_step(&mut step, video_id, cx, |session, cx| {
                        session.add_media(video_id, media, after, window, cx);
                    });
                }
            });
            let _ = session.update(cx, |session, cx| {
                session.end_import(cx);
                if let Some((_, original)) = step {
                    session.warn_captions_off_voice(original, video_id, cx);
                }
                if !added.is_empty() {
                    session.show_panel(Some(Panel::Media), cx);
                    session.is_media_revealed = true;
                }
                if matches!(to, AddTo::Request) {
                    let is_lost = stop.load(Ordering::Relaxed) || (has_paths && added.is_empty());
                    session.request_files = if is_lost {
                        RequestFiles::Lost
                    } else {
                        RequestFiles::Here(added)
                    };
                }
                if has_source_folder_error {
                    session.message = Some(
                        tr(
                            "Sources folder blocked. Check links and access",
                            "Папка исходников недоступна. Проверьте ссылки и права",
                        )
                        .into(),
                    );
                    cx.notify();
                } else if !refused.is_empty() {
                    session.message = Some(refused_text(&refused));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn is_recording(&self) -> bool {
        self.voice_take.is_some()
    }

    /// Whether files are still being added. Leaving now would lose them.
    pub fn is_importing(&self) -> bool {
        self.running_imports > 0
    }

    /// Returns the flag that stops this addition.
    fn start_import(&mut self, cx: &mut Context<Self>) -> Arc<AtomicBool> {
        self.running_imports += 1;
        cx.notify();
        self.import_stop.clone()
    }

    fn end_import(&mut self, cx: &mut Context<Self>) {
        self.running_imports -= 1;
        self.show_import(None, cx);
        cx.notify();
    }

    /// Runs the edit for one file and joins its history step to `step`, that of the files added
    /// with it before: one undo takes all of them back. `step` also keeps the project as it was
    /// before the first of them.
    fn join_step(
        &mut self,
        step: &mut Option<(SystemTime, Arc<Project>)>,
        video_id: VideoId,
        cx: &mut Context<Self>,
        add: impl FnOnce(&mut Self, &mut Context<Self>),
    ) -> bool {
        let before = self.newest_step(video_id);
        let project = self.project().clone();
        self.is_joining = true;
        add(self, cx);
        self.is_joining = false;
        let added = self.newest_step(video_id);
        let Some(added_at) = added.filter(|_| added != before) else {
            return false;
        };
        let original = match step.take() {
            Some((at, original)) => {
                // An edit the person made while the files were copied stays a step of its own.
                if Some(at) == before {
                    self.editor.join_last_step(video_id);
                    self.save_soon(cx);
                }
                original
            }
            None => project,
        };
        *step = Some((added_at, original));

        true
    }

    fn newest_step(&self, video_id: VideoId) -> Option<SystemTime> {
        let last = self.editor.applied(video_id).checked_sub(1)?;
        let entry = self.editor.entries(video_id).get(last)?;

        Some(entry.at)
    }

    pub fn importing(&self) -> Option<&(SharedString, u64)> {
        self.importing.as_ref()
    }

    pub fn show_import(&mut self, importing: Option<(SharedString, u64)>, cx: &mut Context<Self>) {
        if self.importing != importing {
            self.importing = importing;
            cx.notify();
        }
    }

    /// A meme goes over the video at the playhead; anything else goes into it.
    pub fn insert_from_library(
        &mut self,
        media: Media,
        is_meme: bool,
        // The one that was open when the copy began.
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_source(&media, window, cx);
        if self.video_id != video_id {
            self.message = Some(place_changed());
            cx.notify();
            return;
        }
        if is_meme && media.kind != MediaKind::Audio && self.video().duration() > 0 {
            self.add_overlay(media, window, cx);
        } else {
            self.insert_media(&media, None, window, cx);
        }
    }

    /// After the selected clip, otherwise at the cut near the playhead. The new clip is then
    /// selected, so the next one follows it. Sound becomes music and leaves the selection.
    pub fn insert_media(
        &mut self,
        media: &Media,
        range: Option<&Range<i64>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = match self.selected_clip() {
            Some(placed) => placed.index + 1,
            None => self.video().cut_near(self.playback.read(cx).frame()),
        };
        self.add_source(media, window, cx);
        let count = self.video().clips.len();
        self.add_source_range(media, index, range, window, cx);
        // No new clip: it is music, or the edit was refused.
        if self.video().clips.len() > count
            && let Some(clip) = self.video().clips.get(index)
        {
            let clip_id = clip.clip_id;
            self.pick(vec![Item::Clip(clip_id)], cx);
        }
    }

    /// The media joins the sources of the project, or comes back when it was removed.
    fn add_source(&mut self, media: &Media, window: &mut Window, cx: &mut Context<Self>) {
        let media_id = media.media_id;
        match self.project().media(media_id) {
            None => {
                self.analyse(media, cx);
                let media = media.clone();
                self.apply(Operation::AddMedia { media }, window, cx);
            }
            Some(saved) if saved.is_removed => {
                let brought_back = Operation::SetMediaRemoved {
                    media_id,
                    is_removed: false,
                };
                self.apply(brought_back, window, cx);
            }
            Some(_) => {}
        }
    }

    /// A paid file that a creation job finished: it joins the sources, not yet the timeline.
    /// Returns why a change did not take its place.
    pub fn add_created(
        &mut self,
        media: Media,
        change: Option<&Change>,
        place: Option<Place>,
        asked_by: Option<MessageId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Aside> {
        self.analyse(&media, cx);
        // What the agent asked for is a part of its step, also when it arrives later.
        let author = asked_by.map_or(Author::Person, Author::Agent);
        // The person has left that video: the sound stays in the media.
        let place = place.filter(|place| place.video_id == self.video_id);
        let (operation, mut aside) = arrival(self.editor.project(), change, place, media.clone());
        let before = self.project().clone();
        // A paid file is never dropped: a lock that refuses its place still lets it into the media.
        let result = match self.editor.apply_arrival(author, operation) {
            Err(error) => {
                let mut change = change.cloned();
                if let Some(change) = &mut change {
                    if change.is_placed {
                        aside = Aside::locked(&error);
                    }
                    change.is_placed = false;
                }
                let (keep, _) =
                    arrival(self.editor.project(), change.as_ref(), None, media.clone());
                self.editor.apply_arrival(author, keep).or_else(|_| {
                    self.editor
                        .apply_arrival(author, Operation::AddMedia { media })
                })
            }
            result => result,
        };
        self.finish_edit(result.map_err(|error| error.to_string()), window, cx);
        if let Some(message_id) = asked_by {
            self.show_agent_edit(message_id, before, cx);
        }

        aside
    }

    /// Returns the clip the next file of the same import goes after.
    fn add_media(
        &mut self,
        video_id: VideoId,
        media: Media,
        after: Option<ClipId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ClipId> {
        self.add_source(&media, window, cx);
        // A video deleted while the files were copied leaves the file in the media.
        let video = self.project().video(video_id)?;
        let index = after
            .and_then(|after| video.clips.iter().position(|clip| clip.clip_id == after))
            .map_or(video.clips.len(), |before| before + 1);
        // The playhead belongs to the open video; another one takes music from its start.
        let playhead = if video_id == self.video_id {
            self.playback.read(cx).frame()
        } else {
            0
        };
        let operation = Self::placement(video, &media, index, None, playhead);
        self.apply(operation, window, cx);

        after.and_then(|_| {
            let clips = &self.project().video(video_id)?.clips;
            clips.get(index).map(|clip| clip.clip_id)
        })
    }

    /// A recorded voice goes on a sound track of its own, from where it was started.
    pub fn add_recording(
        &mut self,
        video_id: VideoId,
        media: Media,
        at_frame: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(video) = self.project().video(video_id) else {
            // The video was deleted meanwhile, and its take goes with it.
            let file = self.folder.join(&media.file);
            cx.background_spawn(async move { std::fs::remove_file(file) })
                .detach();
            return;
        };
        let (_, length) = Self::source_range(&media, video.frame_rate, None);
        let start = at_frame.clamp(0, (video.duration() - 1).max(0));
        let track = (0..MAX_TRACKS)
            .find(|track| video.music.iter().all(|music| music.track != *track))
            .unwrap_or(MAX_TRACKS - 1);
        let music = MusicClip {
            music_id: MusicId::new(),
            media_id: media.media_id,
            start,
            duration: length.min(video.duration() - start),
            source_start: 0,
            volume_percent: RECORDING_VOLUME_PERCENT,
            fade_in: 0,
            fade_out: 0,
            track,
            keyframes: Vec::new(),
            is_ducked: false,
            is_voice: true,
            is_denoised: false,
            anchor_clip_id: None,
        };
        self.analyse(&media, cx);
        let operations = vec![
            Operation::AddMedia { media },
            Operation::AddMusic { video_id, music },
        ];
        self.apply(Operation::Batch { operations }, window, cx);
    }

    pub fn add_to_timeline(
        &mut self,
        media: &Media,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_source_range(media, index, None, window, cx);
    }

    /// Where a source starts and what it is to the timeline.
    pub fn dropped(media: &Media, rate: FrameRate, range: Option<&Range<i64>>) -> (i64, Dropped) {
        let (source_start, length) = Self::source_range(media, rate, range);
        let dropped = match Dropped::file(media.kind, &media.file, length) {
            Dropped::Picture { .. } if range.is_some() => Dropped::Moment { length },
            dropped => dropped,
        };

        (source_start, dropped)
    }

    fn source_range(media: &Media, rate: FrameRate, range: Option<&Range<i64>>) -> (i64, i64) {
        if media.kind == MediaKind::Image {
            return (0, media_frames(media, rate));
        }
        let Some(range) = range else {
            return (0, media_frames(media, rate));
        };
        let start = media
            .time_base
            .micros_to_ticks(range.start)
            .clamp(0, (media.duration - 1).max(0));
        let duration = media.time_base.ticks_to_micros(media.duration - start);
        let length = (range.end - range.start).clamp(0, duration.max(0));
        (start, rate.nearest_frame(length).max(1))
    }

    pub fn add_source_range(
        &mut self,
        media: &Media,
        index: usize,
        range: Option<&Range<i64>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let playhead = self.playback.read(cx).frame();
        let operation = Self::placement(self.video(), media, index, range, playhead);
        self.apply(operation, window, cx);
    }

    /// Sound becomes music at `playhead`, anything else a clip at `index`.
    fn placement(
        video: &Video,
        media: &Media,
        index: usize,
        range: Option<&Range<i64>>,
        playhead: i64,
    ) -> Operation {
        let video_id = video.video_id;
        let (source_start, length) = Self::source_range(media, video.frame_rate, range);

        if media.kind == MediaKind::Audio {
            // At the very end one frame of it would be left.
            let shortest = video.frame_rate.micros_to_frames(DEFAULT_PICTURE_MICROS);
            let from = playhead.min(video.duration() - length.min(shortest));
            let span = video.place_for_music(from, length);
            Operation::AddMusic {
                video_id,
                music: new_music(media.media_id, source_start, span),
            }
        } else {
            Operation::InsertClip {
                video_id,
                index,
                clip: Clip::new(media.media_id, source_start, length),
            }
        }
    }

    /// Puts a video or a picture of the project above the video, at the playhead.
    pub fn add_overlay(&mut self, media: Media, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.video();
        if video.duration() == 0 || media.kind == MediaKind::Audio {
            return;
        }

        let (source_start, dropped) = Self::dropped(&media, video.frame_rate, None);
        let dropped = dropped.with_green_screen(self.green_screen(&media.file));
        let pointed = Pointed {
            frame: self.playback.read(cx).frame(),
            over: Over::Picture { center: None },
            is_following: false,
        };
        match self.project().landing(video, dropped, pointed) {
            Ok(landing) => {
                let shown = self.shown(dropped, landing, pointed);
                self.add_overlay_at(media, (shown, pointed), source_start, false, window, cx);
            }
            Err(refused) => {
                self.message = Some(self.refused_drop(refused));
                cx.notify();
            }
        }
    }

    /// `is_dropped`: the person dragged it here. Without that it comes in as a meme does, with its
    /// sound under the voice.
    fn add_overlay_at(
        &mut self,
        media: Media,
        // Asked once the file is read, at the moment it was aimed at: an edit moves frames.
        (shown, pointed): (Shown, Pointed),
        source_start: i64,
        is_dropped: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (folder, file) = (self.folder.clone(), media.file.clone());
        let meme_sound = (!is_dropped && media.has_audio)
            .then(|| media.time_base.ticks_to_micros(media.duration));
        let known_screen = self.green_screen(&media.file);

        let aim = self.aim_at(pointed.frame);
        cx.spawn_in(window, async move |session, cx| {
            let measured = cx
                .background_spawn(async move {
                    let path =
                        media_path(&folder, &file).context("the source is outside the project")?;
                    let volume = meme_sound
                        .map(|micros| meme_volume(&path, micros))
                        .transpose()?;
                    let has_screen = known_screen.map_or_else(|| has_green_screen(&path), Ok)?;
                    anyhow::Ok((has_screen, volume))
                })
                .await;
            let _ = session.update_in(cx, |session, window, cx| match measured {
                Ok(measured) => {
                    let found = session.aimed_at(aim).map(|frame| {
                        let at = Pointed { frame, ..pointed };
                        let project = session.project();
                        (frame, project.landing(session.video(), shown.dropped, at))
                    });
                    match found {
                        Some((frame, Ok(landing)))
                            if shown.is_still(landing, frame, session.video()) =>
                        {
                            session.insert_overlay(
                                &media,
                                landing,
                                source_start,
                                measured,
                                window,
                                cx,
                            );
                        }
                        found => {
                            session.message = Some(match found {
                                Some((_, Err(refused))) => session.refused_drop(refused),
                                _ => place_changed(),
                            });
                            cx.notify();
                        }
                    }
                }
                Err(error) => {
                    tracing::info!(error = format!("{error:#}"), "overlay refused");
                    session.message = Some(refused_text(std::slice::from_ref(&media.name)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Adds the overlay where `landing` says. The green screen only sets how it is keyed.
    fn insert_overlay(
        &mut self,
        media: &Media,
        landing: Landing,
        source_start: i64,
        (has_screen, volume_percent): (bool, Option<u32>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let (start, duration) = (landing.start, landing.duration);
        let mut overlay = Overlay::new(media.media_id, start, duration, has_screen);
        overlay.source_start = source_start;
        overlay.volume_percent = volume_percent.unwrap_or(overlay.volume_percent);
        if landing.is_cover {
            overlay.make_cover(video, media);
        } else {
            let size = (media.width, media.height);
            let platforms = &cx.global::<Settings>().platforms;
            place_overlay(&mut overlay, video, size, landing.center, platforms);
        }
        let overlay_id = overlay.overlay_id;

        let video_id = self.video_id;
        self.apply(Operation::AddOverlay { video_id, overlay }, window, cx);
        self.select_overlay(overlay_id, cx);
    }

    fn analyse(&mut self, media: &Media, cx: &mut Context<Self>) {
        if media.is_sticker_canvas() {
            return;
        }
        let Some(path) = media_path(&self.folder, &media.file) else {
            return;
        };
        if media.kind != MediaKind::Audio {
            self.make_filmstrip(media, path.clone(), cx);
        }
        if media.kind == MediaKind::Video || media.has_audio {
            self.speech_queue.push_back((media.media_id, path.clone()));
            self.prefetch_speech(cx);
        }
        if media.has_audio {
            self.measure_peaks(media.media_id, path, cx);
        }
    }

    fn prefetch_speech(&mut self, cx: &mut Context<Self>) {
        if self.speech_prefetch.is_some() {
            return;
        }
        let folder = self.folder.clone();
        self.speech_prefetch = Some(cx.spawn(async move |session, cx| {
            let model = cx.background_spawn(async { installed_model() }).await;
            let _ = session.update(cx, |session, cx| {
                session.has_speech_model = Some(model.is_some());
                cx.notify();
            });
            while let Ok(Some((media_id, path, has_audio, duration))) =
                session.update(cx, |session, _| {
                    while let Some((media_id, path)) = session.speech_queue.pop_front() {
                        if let Some(media) = session.project().media(media_id) {
                            return Some((
                                media_id,
                                path,
                                media.has_audio,
                                media.time_base.ticks_to_micros(media.duration),
                            ));
                        }
                    }
                    None
                })
            {
                let _ = session.update(cx, |session, _| session.analysing = Some(media_id));
                let job = prefetch(
                    folder.clone(),
                    media_id,
                    path.clone(),
                    model.filter(|_| has_audio),
                );
                loop {
                    cx.background_executor().timer(SPEECH_PREFETCH_POLL).await;
                    let present = session
                        .update(cx, |session, _| session.project().media(media_id).is_some());
                    if !present.unwrap_or(false) {
                        break;
                    }
                    if let Some(result) = job.result() {
                        if result.is_err() && job.was_cancelled() {
                            let _ = session.update(cx, |session, _| {
                                session.speech_queue.push_front((media_id, path));
                            });
                        }
                        if matches!(result, Ok(true)) {
                            let _ = session.update(cx, |session, cx| {
                                session.analysis_revision += 1;
                                cx.notify();
                            });
                        }
                        break;
                    }
                    let through = job.speech_progress(|progress| progress.through_micros);
                    let _ = session.update(cx, |session, cx| {
                        let progress = Some((through, duration));
                        if session.analysis_progress != progress {
                            session.analysis_progress = progress;
                            cx.notify();
                        }
                    });
                }
            }
            let _ = session.update(cx, |session, cx| {
                session.speech_prefetch = None;
                session.analysing = None;
                session.analysis_progress = None;
                cx.notify();
            });
        }));
    }

    /// The pauses of one of these media are still to come.
    pub fn is_analysing(&self, media_ids: &[MediaId]) -> bool {
        media_ids.iter().any(|media_id| {
            self.analysing == Some(*media_id)
                || self
                    .speech_queue
                    .iter()
                    .any(|(queued, _)| queued == media_id)
        })
    }

    pub fn preview_source(
        &mut self,
        media_id: MediaId,
        ticks: i64,
        height: u32,
        cx: &mut Context<Self>,
    ) {
        self.screen_pick = None;
        let Some(media) = self.project().media(media_id) else {
            return;
        };
        let (folder, file) = (self.folder.clone(), media.file.clone());
        self.source_moment = Some((media_id, ticks));
        self.source_picture = None;
        self.source_picture_job = Some(cx.spawn(async move |session, cx| {
            let picture = cx
                .background_spawn(async move {
                    let path = media_path(&folder, &file)?;
                    files::picture(&path, ticks, height)
                })
                .await;
            let _ = session.update(cx, |session, cx| {
                if picture.is_none() {
                    session.screen_pick = None;
                    session.message = Some(
                        tr(
                            "Could not preview this moment. Try another moment",
                            "Не удалось показать этот момент. Выберите другой",
                        )
                        .into(),
                    );
                }
                session.source_picture = picture;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Before and after is drawn on the video, so a source preview over it closes.
    pub fn set_compare(&mut self, before: Option<Arc<Project>>, cx: &mut Context<Self>) {
        if before.is_some() {
            self.close_source_preview(cx);
        }
        self.compare = before;
        cx.notify();
    }

    pub fn close_source_preview(&mut self, cx: &mut Context<Self>) {
        self.screen_pick = None;
        self.source_picture_job = None;
        self.source_picture = None;
        cx.notify();
    }

    /// A file that was away may be back: the sources that did not open are read again.
    pub fn read_lost_again(&mut self, cx: &mut Context<Self>) {
        let lost: Vec<Media> = self
            .project()
            .media
            .iter()
            .filter(|media| {
                self.filmstrip(media.media_id)
                    .is_some_and(Filmstrip::is_unreadable)
            })
            .cloned()
            .collect();
        for media in lost {
            self.analyse(&media, cx);
        }
    }

    fn make_filmstrip(&mut self, media: &Media, path: PathBuf, cx: &mut Context<Self>) {
        let media_id = media.media_id;
        let time_base = media.time_base;
        let length = match media.kind {
            MediaKind::Image => 1,
            _ => time_base.ticks_to_micros(media.duration).max(1),
        };
        let step_micros = MIN_THUMBNAIL_MICROS.max(length / MAX_THUMBNAILS);
        let count = (length + step_micros - 1) / step_micros;
        self.filmstrips.insert(
            media_id,
            Filmstrip {
                step_micros,
                time_base,
                pictures: vec![None; count as usize],
                is_loading: true,
            },
        );

        let positions: Vec<i64> = (0..count)
            .map(|index| time_base.micros_to_ticks(index * step_micros))
            .collect();
        let (ready, pictures) = std::sync::mpsc::channel();
        let work = cx.background_spawn(async move {
            editor_media::thumbnails(&path, &positions, THUMBNAIL_HEIGHT, |index, thumbnail| {
                // Nobody waits for the pictures of a closed project.
                Ok(ready.send((index, thumbnail))?)
            })
        });

        cx.spawn(async move |session, cx| {
            let mut is_done = false;
            while !is_done {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                is_done = work.is_ready();

                let updated = session.update(cx, |session, cx| {
                    let Some(strip) = session.filmstrips.get_mut(&media_id) else {
                        return;
                    };
                    strip.is_loading = !is_done;
                    let mut has_new = is_done;
                    for (index, thumbnail) in pictures.try_iter() {
                        strip.pictures[index] =
                            files::render_image(thumbnail.width, thumbnail.height, thumbnail.bgra);
                        has_new = true;
                    }
                    if has_new {
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    fn measure_peaks(&mut self, media_id: MediaId, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |session, cx| {
            let measured = cx
                .background_spawn(async move { editor_media::waveform(&path) })
                .await;
            match measured {
                Ok(peaks) => {
                    let _ = session.update(cx, |session, cx| {
                        session.peaks.insert(media_id, Arc::new(stretched(peaks)));
                        cx.notify();
                    });
                }
                Err(error) => tracing::warn!(error = format!("{error:#}"), "no waveform"),
            }
        })
        .detach();
    }

    pub fn start_exports(
        &mut self,
        source: (&Project, VideoId),
        files: ExportFiles,
        target: Option<PathBuf>,
        settings: &ExportSettings,
        message_id: Option<MessageId>,
        cx: &mut Context<Self>,
    ) {
        self.report_exports(cx);
        let (project, video_id) = source;
        self.exports.retain(|export| {
            !matches!(export.state, ExportState::Failed { .. })
                && !(export.video_id == video_id && matches!(export.state, ExportState::Done(_)))
        });
        let edit = Arc::new(Project {
            schema_version: project.schema_version,
            project_id: project.project_id,
            name: project.name.clone(),
            media: project.media.clone(),
            videos: project.video(video_id).cloned().into_iter().collect(),
            brief: project.brief.clone(),
        });
        let project = project.with_frame_rate(video_id, settings.frame_rate);
        let project = Arc::new(project);
        let is_custom = matches!(files, ExportFiles::Custom(_));
        let names = match files {
            ExportFiles::Platforms(names) => names,
            ExportFiles::Custom(name) => vec![(name, None)],
        };
        for (name, frames) in names {
            self.exports.push(Export {
                name,
                frames,
                target: target.clone(),
                is_custom,
                settings: settings.clone(),
                project: project.clone(),
                edit: edit.clone(),
                render_path: None,
                video_id,
                message_id,
                state: ExportState::Queued,
            });
        }
        cx.notify();
        self.run_exports(cx);
    }

    /// Each call to start_exports gives its files a shared, fresh project snapshot.
    pub fn wait_for_sound(&mut self, name: &str, max_seconds: u32, unheard: Vec<MediaId>) {
        let Some(batch) = self.exports.last().map(|export| export.project.clone()) else {
            return;
        };
        let export = self
            .exports
            .iter_mut()
            .rev()
            .take_while(|export| Arc::ptr_eq(&export.project, &batch))
            .find(|export| export.name == name && matches!(export.state, ExportState::Queued));
        if let Some(export) = export {
            export.state = ExportState::WaitingForSound {
                max_seconds,
                unheard,
            };
        }
    }

    /// Replaces a held export with one for each part, cut at the pauses that are now known.
    fn split_at_pauses(&mut self, index: usize, max_seconds: u32, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let export = &self.exports[index];
        let (project, video_id) = (export.project.clone(), export.video_id);
        self.prepare_export(
            index,
            move || video_parts(&folder, &project, video_id, max_seconds),
            |session, index, parts| {
                let held = session.exports.remove(index);
                let count = parts.frames.len();
                for (number, frames) in parts.frames.into_iter().enumerate().rev() {
                    let part = Export {
                        name: part_name(&held.name, number + 1, count),
                        frames: Some(frames),
                        target: held.target.clone(),
                        is_custom: held.is_custom,
                        settings: held.settings.clone(),
                        project: held.project.clone(),
                        edit: held.edit.clone(),
                        render_path: None,
                        video_id: held.video_id,
                        message_id: held.message_id,
                        state: ExportState::Queued,
                    };
                    session.exports.insert(index, part);
                }
            },
            cx,
        );
    }

    pub fn retry_copy(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(export) = self.exports.get(index)
            && let ExportState::CopyFailed { rendered, .. } = &export.state
        {
            self.prepare_delivery(index, rendered.clone(), cx);
            cx.notify();
            self.run_exports(cx);
        }
    }

    fn run_exports(&mut self, cx: &mut Context<Self>) {
        if self.exporting.is_none() {
            self.exporting = Some(cx.spawn(async move |session, cx| {
                loop {
                    let is_active = session.update(cx, |session, cx| session.advance_exports(cx));
                    if !is_active.unwrap_or(false) {
                        return;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(EXPORT_POLL_MILLIS))
                        .await;
                }
            }));
        }
    }

    /// Moves the queue on. Returns false when nothing is left to do.
    fn advance_exports(&mut self, cx: &mut Context<Self>) -> bool {
        let is_running = |export: &Export| {
            matches!(
                export.state,
                ExportState::Preparing(_) | ExportState::Running(_) | ExportState::Copying { .. }
            )
        };
        if let Some(index) = self.exports.iter().position(is_running) {
            let export = &mut self.exports[index];
            match &export.state {
                ExportState::Running(job) => match job.status() {
                    ExportStatus::Finished => {
                        let rendered = job.path.clone();
                        export.render_path = Some(rendered.clone());
                        self.prepare_delivery(index, rendered, cx);
                        cx.notify();
                    }
                    ExportStatus::Failed(cause) => {
                        self.fail_exports(index, None, Some(cause), cx);
                    }
                    ExportStatus::ReadFailed(reason) => {
                        self.fail_exports(index, Some(reason), None, cx);
                    }
                    ExportStatus::Running { .. } | ExportStatus::Cancelled => {}
                },
                ExportState::Copying { job, rendered } => match job.status() {
                    ExportStatus::Finished => export.state = ExportState::Done(job.path.clone()),
                    ExportStatus::Failed(cause) => {
                        export.state = ExportState::CopyFailed {
                            rendered: rendered.clone(),
                            reason: match cause {
                                ExportFailure::Io(kind) => Some(kind),
                                _ => None,
                            },
                        }
                    }
                    ExportStatus::Running { .. }
                    | ExportStatus::Cancelled
                    | ExportStatus::ReadFailed(_) => {}
                },
                _ => {}
            }
        }
        self.report_exports(cx);

        // Parts are cut as soon as the sound is heard, also while another export renders.
        let heard =
            self.exports
                .iter()
                .enumerate()
                .find_map(|(index, export)| match &export.state {
                    ExportState::WaitingForSound {
                        max_seconds,
                        unheard,
                    } if !self.is_analysing(unheard) => Some((index, *max_seconds)),
                    _ => None,
                });
        if let Some((index, max_seconds)) = heard {
            self.split_at_pauses(index, max_seconds, cx);
            cx.notify();
        }

        if !self.exports.iter().any(is_running) {
            let folder = self.folder.clone();
            let next = self
                .exports
                .iter()
                .position(|export| matches!(export.state, ExportState::Queued));
            let Some(next) = next else {
                let is_waiting =
                    |export: &Export| matches!(export.state, ExportState::WaitingForSound { .. });
                if self.exports.iter().any(is_waiting) {
                    return true;
                }
                self.exporting = None;
                cx.notify();
                return false;
            };

            let finished = self.exports.iter().find_map(|other| match &other.state {
                ExportState::Done(_) if other.is_same_file(&self.exports[next]) => {
                    other.render_path.clone()
                }
                _ => None,
            });
            let export = &self.exports[next];
            let name = export.render_name();
            let extension = export.settings.file_extension();
            let project_folder = folder.clone();
            self.prepare_export(
                next,
                move || files::render_path(&project_folder, &name, extension),
                move |session, index, path| {
                    let result =
                        path.and_then(|path| session.exports[index].start(folder, path, finished));
                    session.exports[index].state = match result {
                        Ok(job) => ExportState::Running(job),
                        Err(error) => {
                            let cause = ExportFailure::of(&error);
                            tracing::warn!(?cause, "cannot start the export");
                            if error.is::<StorageError>() {
                                session.message = Some(
                                    tr(
                                        "Renders folder blocked. Check links and access",
                                        "Папка экспорта недоступна. Проверьте ссылки и права",
                                    )
                                    .into(),
                                );
                            }
                            ExportState::Failed {
                                missing_file: None,
                                unreadable_source: None,
                                cause: Some(cause),
                            }
                        }
                    };
                },
                cx,
            );
        }

        cx.notify();
        true
    }

    fn prepare_export<T: Send + 'static>(
        &mut self,
        index: usize,
        prepare: impl FnOnce() -> T + Send + 'static,
        finish: impl FnOnce(&mut Self, usize, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        let token = Arc::new(());
        self.exports[index].state = ExportState::Preparing(token.clone());
        cx.spawn(async move |session, cx| {
            let ready = cx.background_spawn(async move { prepare() }).await;
            let _ = session.update(cx, |session, cx| {
                if let Some(index) = session.exports.iter().position(|export| {
                    matches!(&export.state, ExportState::Preparing(current) if Arc::ptr_eq(current, &token))
                }) {
                    finish(session, index, ready);
                    cx.notify();
                }
            });
        }).detach();
    }

    fn prepare_delivery(&mut self, index: usize, rendered: PathBuf, cx: &mut Context<Self>) {
        let export = &self.exports[index];
        let Some(target) = export
            .target
            .clone()
            .filter(|target| rendered.parent() != Some(target))
        else {
            self.exports[index].state = ExportState::Done(rendered);
            return;
        };
        let extension = export.settings.file_extension();
        let name = export.render_name();
        let project_folder = self.folder.join(files::RENDERS);
        self.prepare_export(
            index,
            move || {
                let resolved = target.canonicalize()?;
                if project_folder
                    .canonicalize()
                    .is_ok_and(|folder| folder == resolved)
                {
                    return Ok(None);
                }
                Ok(Some(free_path(&target, &name, &format!(".{extension}"))))
            },
            move |session, index, path: Result<Option<PathBuf>>| {
                let export = &mut session.exports[index];
                let copy = path.and_then(|path| {
                    path.map(|path| export.copy_export(rendered.clone(), path))
                        .transpose()
                });
                export.state = match copy {
                    Ok(Some(job)) => ExportState::Copying { job, rendered },
                    Ok(None) => ExportState::Done(rendered),
                    Err(error) => ExportState::CopyFailed {
                        rendered,
                        reason: error.downcast_ref().map(std::io::Error::kind),
                    },
                };
            },
            cx,
        );
    }

    /// The waiting platforms of the same video would fail for the same reason.
    fn fail_exports(
        &mut self,
        index: usize,
        unreadable_source: Option<ExportReadFailure>,
        cause: Option<ExportFailure>,
        cx: &mut Context<Self>,
    ) {
        let project = self.exports[index].project.clone();
        let video_id = self.exports[index].video_id;
        let scanned = project.clone();
        let folder = self.folder.clone();
        self.prepare_export(
            index,
            move || lost_source(&scanned, video_id, &folder).map(|(_, name)| name),
            move |session, index, missing_file| {
                for (other, export) in session.exports.iter_mut().enumerate() {
                    if other == index
                        || (matches!(export.state, ExportState::Queued)
                            && Arc::ptr_eq(&export.project, &project))
                    {
                        export.state = ExportState::Failed {
                            missing_file: missing_file.clone(),
                            unreadable_source: unreadable_source.clone(),
                            cause: cause.clone(),
                        };
                    }
                }
            },
            cx,
        );
    }

    fn report_exports(&mut self, cx: &mut Context<Self>) {
        for export in &mut self.exports {
            let status = match export.state {
                ExportState::Done(_) => tr("Export ready", "Экспорт готов"),
                ExportState::Failed { .. } | ExportState::CopyFailed { .. } => {
                    tr("Export failed", "Ошибка экспорта")
                }
                _ => continue,
            };
            if let Some(message_id) = export.message_id.take() {
                cx.emit(ExportNotice {
                    message_id,
                    text: format!("{status} · {}", export.name),
                });
            }
        }
    }

    /// Whether an export that a reply asked for has yet to tell the chat.
    pub fn is_exporting_for(&self, message_id: MessageId) -> bool {
        self.exports
            .iter()
            .any(|export| export.message_id == Some(message_id))
    }

    pub fn agent_export_progress(&self) -> Option<(&str, u32)> {
        let video_id = self.video_id();
        self.exports.iter().find_map(|export| {
            if export.video_id == video_id
                && export.message_id.is_some()
                && let ExportState::Running(job) = &export.state
                && let ExportStatus::Running { percent } = job.status()
                && percent > 0
            {
                Some((export.name.as_str(), percent))
            } else {
                None
            }
        })
    }

    pub fn cancel_video_exports(&mut self, video_id: VideoId, cx: &mut Context<Self>) -> usize {
        let before = self.exports.len();
        // From the end, so that what is removed moves nothing still to be looked at.
        for index in (0..before).rev() {
            let export = &self.exports[index];
            let is_over = matches!(
                export.state,
                ExportState::Done(_) | ExportState::Failed { .. } | ExportState::CopyFailed { .. }
            );
            if export.video_id == video_id && !is_over {
                self.cancel_export(index, cx);
            }
        }

        before - self.exports.len()
    }

    pub fn cancel_export(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.exports.len() {
            if let ExportState::Running(job) | ExportState::Copying { job, .. } =
                &self.exports[index].state
                && !job.cancel()
            {
                return;
            }
            let export = self.exports.remove(index);
            if let Some(message_id) = export.message_id {
                let status = tr("Export cancelled", "Экспорт отменён");
                cx.emit(ExportNotice {
                    message_id,
                    text: format!("{status} · {}", export.name),
                });
            }
            cx.notify();
        }
    }

    /// The state of the whole queue, or `None` when there is no export.
    pub fn export_summary(&self) -> Option<ExportSummary> {
        if self.exports.is_empty() {
            return None;
        }
        if self.exporting.is_none() {
            let has_failed = self.exports.iter().any(|export| {
                matches!(
                    export.state,
                    ExportState::Failed { .. } | ExportState::CopyFailed { .. }
                )
            });
            return Some(if has_failed {
                ExportSummary::Failed
            } else {
                ExportSummary::Done
            });
        }

        let percent = |export: &Export| match &export.state {
            ExportState::WaitingForSound { .. }
            | ExportState::Queued
            | ExportState::Preparing(_) => None,
            ExportState::Running(job) => match job.status() {
                ExportStatus::Running { percent } => Some(percent),
                _ => Some(100),
            },
            ExportState::Copying { .. }
            | ExportState::CopyFailed { .. }
            | ExportState::Done(_)
            | ExportState::Failed { .. } => Some(100),
        };
        // A waiting platform copies the file of the one that renders now, which takes no time.
        let done: u32 = self
            .exports
            .iter()
            .map(|export| {
                let same_video = self
                    .exports
                    .iter()
                    .filter(|other| export.is_same_file(other));
                percent(export)
                    .or_else(|| same_video.filter_map(percent).next())
                    .unwrap_or(0)
            })
            .sum();
        Some(ExportSummary::Percent(done / self.exports.len() as u32))
    }
}

impl Export {
    fn copy_export(&self, source: PathBuf, target: PathBuf) -> Result<ExportJob> {
        let content = self.settings.content;
        if content.has_video() && !content.is_still() {
            ExportJob::copy_video(source, target)
        } else {
            ExportJob::copy(source, target)
        }
    }

    pub fn rendered_project(&self) -> Option<Arc<Project>> {
        let content = self.settings.content;
        (matches!(self.state, ExportState::Done(_)) && content.has_video() && !content.is_still())
            .then(|| self.project.clone())
    }

    pub fn edit(&self) -> &Arc<Project> {
        &self.edit
    }

    pub fn settings(&self) -> &ExportSettings {
        &self.settings
    }

    /// Exports started together differ only in the platform name.
    fn is_same_file(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project) && self.frames == other.frames
    }

    fn render_name(&self) -> String {
        if self.is_custom {
            return self.name.to_string();
        }

        let video_name = self
            .project
            .video(self.video_id)
            .map_or(tr("Video", "Видео"), |video| video.name.as_str());
        // `safe_name` cuts the end, and the platform and the part must stay.
        let room = files::MAX_NAME_CHARS.saturating_sub(self.name.chars().count() + ", ".len());
        let video_name: String = video_name.chars().take(room).collect();
        let video_name = video_name.trim_end_matches([' ', ',']);
        files::safe_name(&format!("{video_name}, {}", self.name))
    }

    fn start(
        &self,
        folder: PathBuf,
        path: PathBuf,
        finished: Option<PathBuf>,
    ) -> Result<ExportJob> {
        if let Some(finished) = finished {
            return ExportJob::copy_render(finished, path, self.settings.content.has_video());
        }
        ExportJob::start_render(
            folder,
            self.project.clone(),
            self.video_id,
            self.settings.clone(),
            path,
            self.frames.clone(),
            self.edit.clone(),
        )
    }
}

pub fn one_step(mut operations: Vec<Operation>) -> Option<Operation> {
    if operations.len() < 2 {
        return operations.pop();
    }

    Some(Operation::Batch { operations })
}

fn media_frames(media: &Media, frame_rate: FrameRate) -> i64 {
    let micros = media.time_base.ticks_to_micros(media.duration);
    source_frames(media.kind, micros, frame_rate)
}

/// `file` is a source of the project or a file of the library. It is read, so call it off the UI
/// thread.
fn read_screen(folder: &Path, file: &Path) -> Result<bool> {
    if file.is_absolute() {
        return has_green_screen(file);
    }
    let source = media_path(folder, file).context("the source is outside the project")?;

    has_green_screen(&source)
}

/// How long a whole file of this kind is on the timeline.
pub fn source_frames(kind: MediaKind, micros: i64, frame_rate: FrameRate) -> i64 {
    let micros = match kind {
        MediaKind::Image => DEFAULT_PICTURE_MICROS,
        MediaKind::Video | MediaKind::Audio => micros,
    };
    frame_rate.micros_to_frames(micros).max(1)
}

/// The place among all, so a part is not taken for a copy of an older file.
pub fn part_name(platform: &str, number: usize, count: usize) -> SharedString {
    format!("{platform} {number} {} {count}", tr("of", "из")).into()
}

fn too_many_layers() -> &'static str {
    tr(
        "Too many effect layers at one moment. Move or delete one",
        "Слишком много слоёв эффекта в одном месте. Сдвиньте или удалите один",
    )
}

/// The validator's words are for the log and the agent, not for the person.
fn invalid_edit_text(reason: &str) -> &'static str {
    if reason.ends_with("too many overlapping effect layers") {
        too_many_layers()
    } else {
        tr(
            "The edit was not made. Try it another way",
            "Правка не сделана. Сделайте по-другому",
        )
    }
}

pub fn refused_text(refused: &[String]) -> String {
    match refused {
        [name] => match Language::current() {
            Language::English => {
                format!("Could not open “{name}”. The file may be damaged, try another copy")
            }
            Language::Russian => format!(
                "Не удалось открыть «{name}». Возможно, файл повреждён, возьмите другую копию"
            ),
        },
        [] => String::new(),
        names => {
            let (named, rest) = names.split_at(names.len().min(NAMED_REFUSED_FILES));
            let rest = rest.len();
            match Language::current() {
                Language::English => {
                    let named = named.join("”, “");
                    let more = (rest > 0).then(|| format!(" and {rest} more"));
                    let more = more.unwrap_or_default();
                    format!("Could not open “{named}”{more}. Try other copies of these files")
                }
                Language::Russian => {
                    let named = named.join("», «");
                    let more = (rest > 0).then(|| format!(" и ещё {rest}"));
                    let more = more.unwrap_or_default();
                    format!("Не удалось открыть «{named}»{more}. Возьмите другие копии этих файлов")
                }
            }
        }
    }
}

/// Clear of the platform's interface, or with its middle at `center`, where a person put it.
pub fn place_overlay(
    overlay: &mut Overlay,
    video: &Video,
    size: (u32, u32),
    center: Option<(i32, i32)>,
    platforms: &PlatformTable,
) {
    let place = platforms.free_place(video, size, overlay.scale_percent);
    (overlay.center_x, overlay.center_y) = center.unwrap_or((place.center_x, place.center_y));
    overlay.scale_percent = place.scale_percent;
}

/// A quiet recording fills the height of the timeline as well as a loud one.
fn stretched(mut peaks: Vec<u8>) -> Vec<u8> {
    let loudest = peaks.iter().copied().max().unwrap_or(0).max(QUIETEST_PEAK);
    for peak in &mut peaks {
        *peak = (u32::from(*peak) * 255 / u32::from(loudest)) as u8;
    }
    peaks
}

/// The loudest peak between two source positions, from 0 to 1.
pub fn loudest(peaks: &[u8], from_micros: i64, to_micros: i64) -> f32 {
    let index = |micros: i64| (micros * i64::from(PEAKS_PER_SECOND) / 1_000_000).max(0) as usize;
    let from = index(from_micros).min(peaks.len());
    let to = (index(to_micros) + 1).clamp(from, peaks.len());

    f32::from(peaks[from..to].iter().copied().max().unwrap_or(0)) / 255.0
}

/// Copies one file into the project off the UI thread, and says in the session how far it is.
pub async fn copy_into_project(
    session: &WeakEntity<Session>,
    folder: PathBuf,
    path: PathBuf,
    name: Option<String>,
    stop: Arc<AtomicBool>,
    cx: &mut AsyncWindowContext,
) -> Result<Media> {
    let shown: SharedString = name
        .clone()
        .or_else(|| {
            path.file_name()
                .map(|file| file.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
        .into();
    let project = session.update(cx, |session, cx| {
        session.show_import(Some((shown.clone(), 0)), cx);
        session.editor.project().clone()
    })?;

    let total = Arc::new(AtomicU64::new(0));
    let copied = Arc::new(AtomicU64::new(0));
    let _progress = cx.spawn({
        let (session, total, copied) = (session.clone(), total.clone(), copied.clone());
        async move |cx| {
            loop {
                let poll = std::time::Duration::from_millis(IMPORT_POLL_MILLIS);
                cx.background_executor().timer(poll).await;

                let done = copied.load(Ordering::Relaxed) * 100;
                let percent = (done / total.load(Ordering::Relaxed).max(1)).min(100);
                let importing = Some((shown.clone(), percent));
                if session
                    .update(cx, |session, cx| session.show_import(importing, cx))
                    .is_err()
                {
                    break;
                }
            }
        }
    });

    cx.background_spawn(async move {
        // The same content is not copied, or listed, a second time.
        if let Some(media) = same_media(&project, &folder, &path) {
            return Ok(media.clone());
        }
        let size = std::fs::metadata(&path).map_or(0, |metadata| metadata.len());
        total.store(size, Ordering::Relaxed);
        let name = match name {
            Some(name) => name,
            None => files::stem(&path)?,
        };
        files::import_media_while(&folder, &path, name, |count| {
            copied.fetch_add(count, Ordering::Relaxed);
            !stop.load(Ordering::Relaxed)
        })
    })
    .await
}

/// The first place of the video whose file is gone: its frame and the name of the file. It reads
/// the disk: not for the UI thread.
pub fn lost_source(project: &Project, video_id: VideoId, folder: &Path) -> Option<(i64, String)> {
    let video = project.video(video_id)?;
    let clips = video
        .placed_clips()
        .map(|placed| (placed.start, placed.clip.media_id));
    let music = video
        .music
        .iter()
        .map(|music| (music.start, music.media_id));
    let overlays = video
        .overlays
        .iter()
        .map(|overlay| (overlay.start, overlay.media_id));

    clips
        .chain(music)
        .chain(overlays)
        .filter_map(|(at, media_id)| Some((at, project.media(media_id)?)))
        .find(|(_, media)| !folder.join(&media.file).exists())
        .map(|(at, media)| (at, files::source_name(media)))
}

pub fn source_too_short() -> &'static str {
    tr(
        "The file is shorter than the clip. Trim the clip first or choose a longer file",
        "Файл короче клипа. Сначала обрежьте клип или выберите файл длиннее",
    )
}
