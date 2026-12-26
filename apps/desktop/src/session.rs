use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use editor_core::{
    Author, CaptionId, Clip, ClipId, Copied, DEFAULT_GREEN_STRENGTH, DEFAULT_MUSIC_VOLUME,
    DEFAULT_OVERLAY_SCALE_PERCENT, DEFAULT_OVERLAY_VOLUME, DEFAULT_PICTURE_MICROS, Editor,
    FrameRate, Item, Media, MediaId, MediaKind, MessageId, MusicClip, MusicId, OpenedProject,
    Operation, OperationError, Overlay, OverlayId, PlacedClip, Project, ProjectHold, SaveQueue,
    StorageError, TimeBase, Title, TitleId, Video, VideoId, media_path,
};
use editor_engine::{ExportJob, ExportStatus, free_path, has_green_screen};
use editor_media::{ExportSettings, PEAKS_PER_SECOND};
use gpui::{
    App, AppContext, AsyncWindowContext, Context, Entity, RenderImage, SharedString, Task,
    WeakEntity, Window,
};

use crate::creation::{Change, arrival};
use crate::editor::track_name;
use crate::files;
use crate::language::{Language, tr};
use crate::playback::Playback;

mod selection;

pub use selection::DropPlace;
const THUMBNAIL_HEIGHT: u32 = 144;
const MAX_THUMBNAILS: i64 = 240;
const MIN_THUMBNAIL_MICROS: i64 = 500_000;
const QUIETEST_PEAK: u8 = 12;
const EXPORT_POLL_MILLIS: u64 = 100;
const IMPORT_POLL_MILLIS: u64 = 100;

static SAVES: SaveQueue = SaveQueue::new();

pub fn open_project(folder: &Path) -> Result<OpenedProject, StorageError> {
    SAVES.open(folder)
}

pub fn add_to_closed(folder: &Path, project_id: &str, media: Media) -> Result<(), StorageError> {
    SAVES.change(folder, project_id, |project| project.media.push(media))
}

pub fn write_waiting() -> Vec<(PathBuf, StorageError)> {
    let failed = SAVES.write();
    for (_, error) in &failed {
        tracing::warn!(%error, "cannot save the project");
    }
    failed
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

pub struct Export {
    pub name: SharedString,
    /// The person's folder for a custom export; `None` saves into the project.
    target: Option<PathBuf>,
    settings: ExportSettings,
    project: Arc<Project>,
    video_id: VideoId,
    /// One part of the video, for a platform with a length limit.
    frames: Option<Range<i64>>,
    pub state: ExportState,
}

pub enum ExportState {
    Queued,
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
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExportSummary {
    Percent(u32),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Properties,
    Agent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CaptionSelection {
    Phrase(CaptionId),
    Track,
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
    /// The project before an AI change, while the preview shows it beside the current one.
    pub compare: Option<Arc<Project>>,
    pub panel: Option<Panel>,
    pub tab: RightTab,
    /// Set for a title that was just added: its words wait to be typed over.
    pub is_typing_requested: bool,
    pub playback: Entity<Playback>,
    filmstrips: HashMap<MediaId, Filmstrip>,
    peaks: HashMap<MediaId, Arc<Vec<u8>>>,
    pub exports: Vec<Export>,
    pub message: Option<String>,
    /// The file being copied into the project and how much of it is there, in percent.
    importing: Option<(SharedString, u64)>,
    saving: Option<Task<()>>,
    exporting: Option<Task<()>>,
}

impl Session {
    /// `playback` shows the first video. The caller makes it away from the UI thread.
    pub fn open(
        folder: PathBuf,
        opened: OpenedProject,
        playback: Playback,
        cx: &mut App,
    ) -> Entity<Self> {
        let OpenedProject {
            project,
            hold,
            is_saved,
        } = opened;
        let video_id = project.videos[0].video_id;
        let editor = Editor::new(project);
        let playback = cx.new(|_| playback);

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
                compare: None,
                panel: None,
                tab: RightTab::Agent,
                is_typing_requested: false,
                playback,
                filmstrips: HashMap::new(),
                peaks: HashMap::new(),
                exports: Vec::new(),
                message: None,
                importing: None,
                saving: None,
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
        if !self.also.is_empty() {
            self.also.clear();
            cx.notify();
        }
        let has_other = self.selected_title.is_some()
            || self.selected_overlay.is_some()
            || self.selected_captions.is_some()
            || self.selected_music.is_some();
        let tab = if clip_id.is_some() {
            RightTab::Properties
        } else {
            RightTab::Agent
        };
        if self.selected_clip != clip_id || self.tab != tab || has_other {
            self.selected_clip = clip_id;
            self.selected_title = None;
            self.selected_captions = None;
            self.selected_music = None;
            self.selected_overlay = None;
            self.tab = tab;
            cx.notify();
        }
    }

    pub fn selected_captions(&self) -> Option<CaptionSelection> {
        self.selected_captions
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
        self.tab = RightTab::Properties;
        cx.notify();
    }

    pub fn select_captions(&mut self, captions: CaptionSelection, cx: &mut Context<Self>) {
        self.select(None, cx);
        self.selected_captions = Some(captions);
        self.tab = RightTab::Properties;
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
        self.selected_overlay = Some(overlay_id);
        self.selected_clip = None;
        self.selected_title = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.tab = RightTab::Properties;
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
        self.selected_title = Some(title_id);
        self.selected_clip = None;
        self.selected_overlay = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.tab = RightTab::Properties;
        cx.notify();
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file and the position of the first picture of the video.
    pub fn cover_source(&self) -> Option<(PathBuf, i64)> {
        let clip = self.video().clips.first()?;
        let media = self.project().media(clip.media_id)?;
        Some((self.media_file(media)?, clip.source_start))
    }

    pub fn media_file(&self, media: &Media) -> Option<PathBuf> {
        media_path(&self.folder, &media.file)
    }

    /// The clip the color panel changes: the selected one, or the one on the screen.
    pub fn current_clip(&self, cx: &App) -> Option<PlacedClip<'_>> {
        self.selected_clip()
            .or_else(|| self.video().clip_at(self.playback.read(cx).frame()))
    }

    /// The two clips at the cut that is closest to the playhead.
    pub fn nearest_cut(&self, cx: &App) -> Option<(PlacedClip<'_>, PlacedClip<'_>)> {
        let frame = self.playback.read(cx).frame();
        let video = self.video();

        video
            .placed_clips()
            .zip(video.placed_clips().skip(1))
            .min_by_key(|(_, to)| (to.start - frame).abs())
    }

    pub fn filmstrip(&self, media_id: MediaId) -> Option<&Filmstrip> {
        self.filmstrips.get(&media_id)
    }

    pub fn peaks(&self, media_id: MediaId) -> Option<&Arc<Vec<u8>>> {
        self.peaks.get(&media_id)
    }

    /// An edit by hand: a locked track refuses it and says so.
    pub fn apply(&mut self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        match self.editor.apply(operation) {
            Err(OperationError::LockedTrack(kind, index)) => {
                let name = track_name(self.video(), kind, index);
                self.message = Some(format!(
                    "{} «{name}» {}",
                    tr("The track", "Дорожка"),
                    tr(
                        "is locked. Unlock it to change it",
                        "заблокирована. Чтобы изменить, снимите замок"
                    )
                ));
                cx.notify();
            }
            result => self.finish_edit(result.map_err(|error| error.to_string()), window, cx),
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
        if operation.locked_track(self.video()).is_none()
            && self.editor.replace_last(operation).unwrap_or(false)
        {
            self.finish_edit(Ok(()), window, cx);
        }
    }

    pub fn apply_agent_edit(
        &mut self,
        message_id: MessageId,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), OperationError> {
        self.editor.apply_as(Author::Agent(message_id), operation)?;
        self.finish_edit(Ok(()), window, cx);

        Ok(())
    }

    pub fn applied_steps(&self) -> usize {
        self.editor.applied(self.video_id)
    }

    pub fn cancel_open_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.cancel_open_step(self.video_id);
        self.finish_edit(Ok(()), window, cx);
    }

    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.undo_video(self.video_id, window, cx);
    }

    pub fn undo_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.undo(video_id);
        self.finish_edit(Ok(()), window, cx);
    }

    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.redo(self.video_id);
        self.finish_edit(Ok(()), window, cx);
    }

    pub fn go_to(&mut self, applied: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.go_to(self.video_id, applied);
        self.finish_edit(Ok(()), window, cx);
    }

    pub fn add_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.project().videos.len() + 1;
        let video = Video::vertical(format!("{} {number}", tr("Video", "Видео")));
        let video_id = video.video_id;

        self.apply(Operation::AddVideo { video }, window, cx);
        self.open_video(video_id, window, cx);
    }

    pub fn open_video(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        self.video_id = video_id;
        self.selected_clip = None;
        self.selected_title = None;
        self.selected_captions = None;
        self.selected_music = None;
        self.selected_overlay = None;
        self.tab = RightTab::Agent;

        let project = self.project().clone();
        self.playback.update(cx, |playback, cx| {
            playback.set_project(project, video_id, window, cx);
            playback.seek(0, window, cx);
        });
        cx.notify();
    }

    pub fn split_at_playhead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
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
            ..music.clone()
        };
        let operations = vec![
            Operation::UpdateMusic {
                video_id,
                music: first,
            },
            Operation::AddMusic {
                video_id,
                music: second,
            },
        ];
        self.apply(Operation::Batch { operations }, window, cx);
    }

    fn has_selection(&self) -> bool {
        self.selected_clip.is_some()
            || self.selected_title.is_some()
            || self.selected_overlay.is_some()
            || self.selected_captions.is_some()
            || self.selected_music.is_some()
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
            self.tab = RightTab::Agent;
        }
        let project = self.project().clone();
        let video_id = self.video_id;
        self.playback.update(cx, |playback, cx| {
            playback.set_project(project, video_id, window, cx);
        });
        self.save_soon(cx);
        cx.notify();
    }

    /// A newer edit replaces the waiting save, so a drag writes the file once.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        let project = self.project().clone();
        SAVES.put(self.folder.clone(), project);

        self.saving = Some(cx.spawn(async move |session, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(std::time::Duration::from_millis(300)).await;
            let failed = executor.spawn(async { write_waiting() }).await;
            let _ = session.update(cx, |session, cx| session.is_written(&failed, cx));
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
        jobs.iter().for_each(|job| job.cancel());
        self.exporting = None;
        self.saving = None;

        cx.spawn(async move |session, cx| {
            let executor = cx.background_executor().clone();
            while jobs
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

    pub fn import(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder.clone();

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            for path in paths {
                let folder = folder.clone();
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let imported = copy_into_project(&session, folder, path, None, cx).await;

                match imported {
                    Ok(media) => {
                        let _ = session.update_in(cx, |session, window, cx| {
                            session.add_media(media, window, cx);
                        });
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update(cx, |session, cx| {
                session.show_import(None, cx);
                if !refused.is_empty() {
                    session.message = Some(refused_text(&refused));
                    cx.notify();
                }
            });
        })
        .detach();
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

    /// A meme goes over the video at the playhead; anything else joins the end of it.
    pub fn insert_from_library(
        &mut self,
        media: Media,
        is_meme: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_meme && media.kind != MediaKind::Audio && self.video().duration() > 0 {
            if self.project().media(media.media_id).is_none() {
                self.analyse(&media, cx);
            }
            self.add_overlay(media, window, cx);
        } else {
            self.add_media(media, window, cx);
        }
    }

    /// A paid file that a creation job finished: it joins the sources, not yet the timeline.
    pub fn add_created(
        &mut self,
        media: Media,
        change: Option<&Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.analyse(&media, cx);
        let operation = arrival(self.editor.project(), change, media.clone());
        // A paid file is never dropped: a lock that refuses its place still lets it into the media.
        let result = match self.editor.apply(operation) {
            Err(OperationError::LockedTrack(..)) => {
                self.editor.apply(Operation::AddMedia { media })
            }
            result => result,
        };
        self.finish_edit(result.map_err(|error| error.to_string()), window, cx);
    }

    fn add_media(&mut self, media: Media, window: &mut Window, cx: &mut Context<Self>) {
        if self.project().media(media.media_id).is_none() {
            self.analyse(&media, cx);
            self.apply(
                Operation::AddMedia {
                    media: media.clone(),
                },
                window,
                cx,
            );
        }
        let end = self.video().clips.len();
        self.add_to_timeline(&media, end, window, cx);
    }

    pub fn add_to_timeline(
        &mut self,
        media: &Media,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = self.video_id;
        let length = media_frames(media, video.frame_rate);

        let operation = if media.kind == MediaKind::Audio {
            let playhead = self.playback.read(cx).frame();
            let (start, duration, track) = video.place_for_music(playhead, length);
            Operation::AddMusic {
                video_id,
                music: MusicClip {
                    music_id: MusicId::new(),
                    media_id: media.media_id,
                    start,
                    duration,
                    source_start: 0,
                    volume_percent: DEFAULT_MUSIC_VOLUME,
                    fade_in: 0,
                    fade_out: 0,
                    track,
                },
            }
        } else {
            Operation::InsertClip {
                video_id,
                index,
                clip: Clip::new(media.media_id, 0, length),
            }
        };

        self.apply(operation, window, cx);
    }

    /// Puts a video or a picture of the project above the video, at the playhead.
    pub fn add_overlay(&mut self, media: Media, window: &mut Window, cx: &mut Context<Self>) {
        let playhead = self.playback.read(cx).frame();
        self.add_overlay_at(media, playhead, window, cx);
    }

    fn add_overlay_at(
        &mut self,
        media: Media,
        playhead: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.media_file(&media) else {
            return;
        };

        cx.spawn_in(window, async move |session, cx| {
            let measured = cx
                .background_spawn(async move { has_green_screen(&path) })
                .await;
            let _ = session.update_in(cx, |session, window, cx| match measured {
                Ok(has_screen) => {
                    session.insert_overlay(&media, playhead, has_screen, window, cx);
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

    fn insert_overlay(
        &mut self,
        media: &Media,
        playhead: i64,
        has_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let end = video.duration();
        if end == 0 || media.kind == MediaKind::Audio {
            return;
        }

        let start = playhead.clamp(0, end - 1);
        // An animation loops, so it stays as long as a picture does.
        let length = if media.is_loop() {
            video.frame_rate.micros_to_frames(DEFAULT_PICTURE_MICROS)
        } else {
            media_frames(media, video.frame_rate)
        };
        let overlay = Overlay {
            overlay_id: OverlayId::new(),
            media_id: media.media_id,
            start,
            duration: length.min(end - start),
            source_start: 0,
            center_x: 500,
            center_y: 500,
            scale_percent: DEFAULT_OVERLAY_SCALE_PERCENT,
            volume_percent: DEFAULT_OVERLAY_VOLUME,
            green_screen: has_screen
                .then_some(editor_core::GreenScreen::new(DEFAULT_GREEN_STRENGTH)),
            placement: None,
            keyframes: Vec::new(),
            fade_in: 0,
            fade_out: 0,
        };
        let overlay_id = overlay.overlay_id;

        let video_id = self.video_id;
        let added = Operation::AddOverlay { video_id, overlay };
        let operation = if self.project().media(media.media_id).is_some() {
            added
        } else {
            // A meme from the library joins the sources in the same step of the history.
            Operation::Batch {
                operations: vec![
                    Operation::AddMedia {
                        media: media.clone(),
                    },
                    added,
                ],
            }
        };
        self.apply(operation, window, cx);
        self.select_overlay(overlay_id, cx);
    }

    fn analyse(&mut self, media: &Media, cx: &mut Context<Self>) {
        let Some(path) = media_path(&self.folder, &media.file) else {
            return;
        };
        if media.kind != MediaKind::Audio {
            self.make_filmstrip(media, path.clone(), cx);
        }
        if media.has_audio {
            self.measure_peaks(media.media_id, path, cx);
        }
    }

    fn make_filmstrip(&mut self, media: &Media, path: PathBuf, cx: &mut Context<Self>) {
        let media_id = media.media_id;
        let time_base = media.time_base;
        let length = time_base.ticks_to_micros(media.duration).max(1);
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
                let _ = ready.send((index, thumbnail));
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
        names: &[(SharedString, Option<Range<i64>>)],
        target: Option<PathBuf>,
        settings: &ExportSettings,
        cx: &mut Context<Self>,
    ) {
        self.exports.retain(|export| {
            !matches!(
                export.state,
                ExportState::Done(_) | ExportState::Failed { .. }
            )
        });
        let project = self
            .project()
            .with_frame_rate(self.video_id, settings.frame_rate);
        let project = Arc::new(project);
        for (name, frames) in names {
            self.exports.push(Export {
                name: name.clone(),
                frames: frames.clone(),
                target: target.clone(),
                settings: settings.clone(),
                project: project.clone(),
                video_id: self.video_id,
                state: ExportState::Queued,
            });
        }
        cx.notify();
        self.run_exports(cx);
    }

    pub fn retry_copy(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(export) = self.exports.get_mut(index)
            && let ExportState::CopyFailed { rendered, .. } = &export.state
        {
            export.state = export.deliver(rendered.clone());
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
                ExportState::Running(_) | ExportState::Copying { .. }
            )
        };
        if let Some(index) = self.exports.iter().position(is_running) {
            let export = &mut self.exports[index];
            match &export.state {
                ExportState::Running(job) => match job.status() {
                    ExportStatus::Finished => export.state = export.deliver(job.path.clone()),
                    ExportStatus::Failed(_) => self.fail_exports(index),
                    ExportStatus::Running { .. } | ExportStatus::Cancelled => {}
                },
                ExportState::Copying { job, rendered } => match job.status() {
                    ExportStatus::Finished => export.state = ExportState::Done(job.path.clone()),
                    ExportStatus::Failed(reason) => {
                        export.state = ExportState::CopyFailed {
                            rendered: rendered.clone(),
                            reason,
                        }
                    }
                    ExportStatus::Running { .. } | ExportStatus::Cancelled => {}
                },
                _ => {}
            }
        }

        if !self.exports.iter().any(is_running) {
            let folder = self.folder.clone();
            let next = self
                .exports
                .iter()
                .position(|export| matches!(export.state, ExportState::Queued));
            let Some(next) = next else {
                self.exporting = None;
                cx.notify();
                return false;
            };

            let finished = self.exports.iter().find_map(|other| match &other.state {
                ExportState::Done(path) if other.is_same_file(&self.exports[next]) => {
                    Some(path.clone())
                }
                _ => None,
            });
            let export = &mut self.exports[next];
            export.state = match export.start(folder, finished) {
                Ok(job) => ExportState::Running(job),
                Err(error) => {
                    tracing::warn!(error = format!("{error:#}"), "cannot start the export");
                    ExportState::Failed { missing_file: None }
                }
            };
        }

        cx.notify();
        true
    }

    /// The waiting platforms of the same video would fail for the same reason.
    fn fail_exports(&mut self, index: usize) {
        let project = self.exports[index].project.clone();
        let missing_file = self.exports[index].missing_file(&self.folder);

        for export in &mut self.exports {
            let is_unfinished =
                matches!(export.state, ExportState::Queued | ExportState::Running(_));
            if is_unfinished && Arc::ptr_eq(&export.project, &project) {
                export.state = ExportState::Failed {
                    missing_file: missing_file.clone(),
                };
            }
        }
    }

    pub fn cancel_export(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.exports.len() {
            let export = self.exports.remove(index);
            if let ExportState::Running(job) | ExportState::Copying { job, .. } = export.state {
                job.cancel();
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
                ExportSummary::Percent(100)
            });
        }

        let percent = |export: &Export| match &export.state {
            ExportState::Queued => None,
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
    /// Exports started together differ only in the platform name.
    fn is_same_file(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.project, &other.project) && self.frames == other.frames
    }

    /// Starts the copy of a finished video into the chosen folder, when it is another one.
    fn deliver(&self, rendered: PathBuf) -> ExportState {
        let Some(target) = self
            .target
            .as_deref()
            .filter(|&target| rendered.parent() != Some(target))
        else {
            return ExportState::Done(rendered);
        };

        let extension = self.settings.file_extension();
        let job = std::fs::create_dir_all(target)
            .map_err(anyhow::Error::from)
            .and_then(|()| {
                let path = free_path(target, &self.name, &format!(".{extension}"));
                ExportJob::copy(rendered.clone(), path)
            });
        match job {
            Ok(job) => ExportState::Copying { job, rendered },
            Err(error) => {
                tracing::warn!(error = format!("{error:#}"), "cannot start the copy");
                ExportState::CopyFailed {
                    rendered,
                    reason: error.downcast_ref().map(std::io::Error::kind),
                }
            }
        }
    }

    fn missing_file(&self, folder: &Path) -> Option<String> {
        let video = self.project.video(self.video_id)?;
        let clips = video.clips.iter().map(|clip| clip.media_id);
        let music = video.music.iter().map(|music| music.media_id);
        let overlays = video.overlays.iter().map(|overlay| overlay.media_id);

        clips
            .chain(music)
            .chain(overlays)
            .filter_map(|media_id| self.project.media(media_id))
            .find(|media| !folder.join(&media.file).exists())
            .map(files::source_name)
    }

    fn start(&self, folder: PathBuf, finished: Option<PathBuf>) -> Result<ExportJob> {
        let video_name = self
            .project
            .video(self.video_id)
            .map_or(tr("Video", "Видео"), |video| video.name.as_str());
        let extension = self.settings.file_extension();
        let name = match self.target {
            Some(_) => self.name.to_string(),
            None => format!("{video_name}, {}", self.name),
        };
        let path = files::render_path(&folder, &name, extension)?;

        if let Some(finished) = finished {
            return ExportJob::copy(finished, path);
        }
        let (project, settings) = (self.project.clone(), self.settings.clone());
        match self.frames.clone() {
            Some(frames) => {
                ExportJob::start_part(folder, project, self.video_id, settings, path, frames)
            }
            None => ExportJob::start(folder, project, self.video_id, settings, path),
        }
    }
}

fn media_frames(media: &Media, frame_rate: FrameRate) -> i64 {
    let micros = match media.kind {
        MediaKind::Image => DEFAULT_PICTURE_MICROS,
        MediaKind::Video | MediaKind::Audio => media.time_base.ticks_to_micros(media.duration),
    };
    frame_rate.micros_to_frames(micros).max(1)
}

pub fn refused_text(refused: &[String]) -> String {
    match refused {
        [name] => match Language::current() {
            Language::English => format!("Could not open “{name}”. The file may be damaged"),
            Language::Russian => format!("Не удалось открыть «{name}». Возможно, файл повреждён"),
        },
        [name, rest @ ..] => match Language::current() {
            Language::English => format!("Could not open “{name}” and {} more", rest.len()),
            Language::Russian => format!("Не удалось открыть «{name}» и ещё {}", rest.len()),
        },
        [] => String::new(),
    }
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
    let _ = session.update(cx, |session, cx| {
        session.show_import(Some((shown.clone(), 0)), cx);
    });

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
        let size = std::fs::metadata(&path).map_or(0, |metadata| metadata.len());
        total.store(size, Ordering::Relaxed);
        let on_bytes = |count| {
            copied.fetch_add(count, Ordering::Relaxed);
        };
        match name {
            Some(name) => files::import_media_as(&folder, &path, name, on_bytes),
            None => files::import_media(&folder, &path, on_bytes),
        }
    })
    .await
}
