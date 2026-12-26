use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::mem;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use thiserror::Error;

use crate::look::TextLook;
use crate::operation::bad_keyframes;
use crate::operation::{MAX_SPEED_PERCENT, MAX_VOLUME_PERCENT, MIN_SPEED_PERCENT};
use crate::placement::{ClipBackground, Target};
use crate::project::{
    CaptionWord, MAX_TRACKS, MediaKind, Project, SCHEMA_VERSION, Track, TrackKind, Video,
};
use crate::time::TimeBase;

const PROJECT_FILE: &str = "project.json";
const LOCK_FILE: &str = "project.lock";
/// Far past any real footage, and small enough that no sum of positions overflows.
pub const MAX_MEDIA_MICROS: i64 = 1000 * 60 * 60 * 1_000_000;
const MAX_PROJECT_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_FRAME_SIDE: u32 = 8192;
pub(crate) const MIN_FRAME_SIDE: u32 = 16;
const MAX_FRAMES: i64 = 60 * 60 * 60 * 24;
const MAX_CAPTION_WORDS: usize = 500;
const MAX_WORD_CHARS: usize = 500;
const MAX_WORDS_PER_LINE: u32 = 20;
const MAX_TRACK_NAME_BYTES: usize = 160;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("the project folder has no project file")]
    NotAProject,
    #[error("the project was made by a newer version of the app")]
    NewerVersion,
    #[error("the project is already open")]
    AlreadyOpen,
    #[error("the project file is damaged: {0}")]
    Damaged(String),
    #[error("cannot read or write the project: {0}")]
    Io(#[from] io::Error),
}

pub fn load_project(folder: &Path) -> Result<Project, StorageError> {
    let file = match fs::File::open(folder.join(PROJECT_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(StorageError::NotAProject);
        }
        Err(error) => return Err(error.into()),
    };

    let mut json = String::new();
    file.take(MAX_PROJECT_BYTES).read_to_string(&mut json)?;
    let mut project: Project =
        serde_json::from_str(&json).map_err(|error| StorageError::Damaged(error.to_string()))?;
    validate(&project)?;
    clamp_looks(&mut project);
    separate_sound(&mut project);

    Ok(project)
}

/// The old file stays whole until the new one is on the disk.
/// The projects that still wait for their write. A project stays here until its file is written,
/// and its folder stays locked against other copies of the app as long as it is open or waits.
pub struct SaveQueue {
    waiting: Mutex<BTreeMap<PathBuf, Waiting>>,
    held: Mutex<BTreeMap<PathBuf, Held>>,
    writer: Mutex<()>,
}

#[derive(Clone)]
struct Waiting {
    project: Arc<Project>,
    _lock: Option<Arc<fs::File>>,
}

#[derive(Default)]
struct Held {
    lock: Weak<fs::File>,
    open: Weak<ProjectHold>,
}

/// Keeps the folder of an open project locked.
pub struct ProjectHold {
    _lock: Arc<fs::File>,
}

pub struct OpenedProject {
    pub project: Project,
    pub hold: Arc<ProjectHold>,
    /// False when the newest changes have not reached the disk yet.
    pub is_saved: bool,
}

impl SaveQueue {
    pub const fn new() -> Self {
        Self {
            waiting: Mutex::new(BTreeMap::new()),
            held: Mutex::new(BTreeMap::new()),
            writer: Mutex::new(()),
        }
    }

    /// Opens a project for editing. Changes that still wait win over the older file.
    pub fn open(&self, folder: &Path) -> Result<OpenedProject, StorageError> {
        let _one_writer = lock(&self.writer);
        self.write_all();
        let waiting = lock(&self.waiting).get(folder).cloned();
        if waiting.is_none() && !folder.join(PROJECT_FILE).is_file() {
            return Err(StorageError::NotAProject);
        }
        let file = self.lock_folder(folder)?;
        let is_saved = waiting.is_none();
        let project = match waiting {
            Some(waiting) => Project::clone(&waiting.project),
            None => load_project(folder)?,
        };

        let mut held = lock(&self.held);
        let entry = held.entry(folder.to_owned()).or_default();
        let hold = entry
            .open
            .upgrade()
            .unwrap_or_else(|| Arc::new(ProjectHold { _lock: file }));
        entry.open = Arc::downgrade(&hold);

        Ok(OpenedProject {
            project,
            hold,
            is_saved,
        })
    }

    /// Changes a project that is not open, after any change of it that still waits.
    pub fn change(
        &self,
        folder: &Path,
        project_id: &str,
        change: impl FnOnce(&mut Project),
    ) -> Result<(), StorageError> {
        let _one_writer = lock(&self.writer);
        let is_open = lock(&self.held)
            .get(folder)
            .is_some_and(|held| held.open.strong_count() > 0);
        if is_open {
            return Err(StorageError::AlreadyOpen);
        }
        let file = self.lock_folder(folder)?;
        let waiting = lock(&self.waiting).get(folder).cloned();
        let mut project = match waiting {
            Some(waiting) => Project::clone(&waiting.project),
            None => load_project(folder)?,
        };
        if project.project_id.to_string() != project_id {
            return Err(StorageError::NotAProject);
        }
        change(&mut project);
        let waiting = Waiting {
            project: Arc::new(project),
            _lock: Some(file),
        };
        lock(&self.waiting).insert(folder.to_owned(), waiting);

        let failed = self.write_all();
        match failed.into_iter().find(|(failed, _)| failed == folder) {
            Some((_, error)) => Err(error),
            None => Ok(()),
        }
    }

    pub fn put(&self, folder: PathBuf, project: Arc<Project>) {
        let file = lock(&self.held)
            .get(&folder)
            .and_then(|held| held.lock.upgrade());
        let waiting = Waiting {
            project,
            _lock: file,
        };
        lock(&self.waiting).insert(folder, waiting);
    }

    /// Writes all that waits, and returns the folders that could not be written.
    pub fn write(&self) -> Vec<(PathBuf, StorageError)> {
        let _one_writer = lock(&self.writer);
        self.write_all()
    }

    fn write_all(&self) -> Vec<(PathBuf, StorageError)> {
        let taken = mem::take(&mut *lock(&self.waiting));
        let mut failed = Vec::new();

        for (folder, waiting) in taken {
            if let Err(error) = save_project(&folder, &waiting.project) {
                lock(&self.waiting).entry(folder.clone()).or_insert(waiting);
                failed.push((folder, error));
            }
        }

        failed
    }

    fn lock_folder(&self, folder: &Path) -> Result<Arc<fs::File>, StorageError> {
        let mut held = lock(&self.held);
        if let Some(file) = held.get(folder).and_then(|held| held.lock.upgrade()) {
            return Ok(file);
        }

        let path = folder.join(LOCK_FILE);
        // A foreign project can hold a link under this name, which would make a file elsewhere.
        if fs::symlink_metadata(&path).is_ok_and(|found| found.is_symlink()) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
        }
        let mut options = fs::File::options();
        let file = options
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(StorageError::AlreadyOpen),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }

        let file = Arc::new(file);
        held.entry(folder.to_owned()).or_default().lock = Arc::downgrade(&file);
        Ok(file)
    }
}

impl Default for SaveQueue {
    fn default() -> Self {
        Self::new()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The folder `name` inside a project, made when missing. A link there is refused: it would take
/// private footage, and the cleanup of half-written copies, to another place.
pub fn folder_inside(project: &Path, name: &str) -> io::Result<PathBuf> {
    let folder = project.join(name);
    match fs::create_dir(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    if !fs::symlink_metadata(&folder)?.is_dir() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }

    Ok(folder)
}

pub fn save_project(folder: &Path, project: &Project) -> Result<(), StorageError> {
    let json = serde_json::to_vec_pretty(project).map_err(io::Error::from)?;
    let temporary = folder.join("project.json.tmp");

    // A foreign project can hold a link under this name: writing through it would change another file.
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut file = fs::File::create_new(&temporary)?;
    file.write_all(&json)?;
    file.sync_all()?;
    fs::rename(&temporary, folder.join(PROJECT_FILE))?;

    Ok(())
}

/// A media path from a project file, or `None` when it leads out of the project folder.
pub fn media_path(folder: &Path, file: &Path) -> Option<PathBuf> {
    if !is_plain_path(file) {
        return None;
    }

    // A link inside the project can still point out of it. A missing file fails later, on opening.
    let path = folder.join(file);
    match (path.canonicalize(), folder.canonicalize()) {
        (Ok(real_path), Ok(real_folder)) if !real_path.starts_with(&real_folder) => None,
        _ => Some(path),
    }
}

fn is_plain_path(file: &Path) -> bool {
    !file.as_os_str().is_empty()
        && file
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn validate(project: &Project) -> Result<(), StorageError> {
    let damaged = |what: &str| StorageError::Damaged(what.to_owned());

    if project.schema_version > SCHEMA_VERSION {
        return Err(StorageError::NewerVersion);
    }
    if project.videos.is_empty() {
        return Err(damaged("no videos"));
    }

    let mut media_ids = HashMap::new();
    for media in &project.media {
        if !is_plain_path(&media.file) {
            return Err(damaged("a media path leaves the project"));
        }
        if media.time_base.numerator == 0
            || media.time_base.denominator == 0
            || !is_source_time(media.time_base, media.duration)
        {
            return Err(damaged("media timing"));
        }
        if media.kind != MediaKind::Audio && !is_frame_size(media.width, media.height) {
            return Err(damaged("media size"));
        }
        media_ids.insert(media.media_id, media.time_base);
    }

    for video in &project.videos {
        let uses_known_media = video
            .clips
            .iter()
            .map(|clip| clip.media_id)
            .chain(video.music.iter().map(|music| music.media_id))
            .chain(video.overlays.iter().map(|overlay| overlay.media_id))
            .chain(video.clips.iter().filter_map(|clip| match clip.background {
                Some(ClipBackground::Image { media_id }) => Some(media_id),
                _ => None,
            }))
            .all(|media_id| media_ids.contains_key(&media_id));
        if !uses_known_media {
            return Err(damaged("a clip without media"));
        }
        validate_video(video).map_err(damaged)?;

        let mut sources = video
            .clips
            .iter()
            .map(|clip| (clip.media_id, clip.source_start))
            .chain(
                video
                    .music
                    .iter()
                    .map(|music| (music.media_id, music.source_start)),
            )
            .chain(
                video
                    .overlays
                    .iter()
                    .map(|overlay| (overlay.media_id, overlay.source_start)),
            );
        if !sources.all(|(media_id, start)| is_source_time(media_ids[&media_id], start)) {
            return Err(damaged("a position in the source"));
        }
    }

    Ok(())
}

fn validate_video(video: &Video) -> Result<(), &'static str> {
    if !is_frame_size(video.width, video.height) {
        return Err("video size");
    }
    if video.frame_rate.numerator == 0 || video.frame_rate.denominator == 0 {
        return Err("frame rate");
    }

    let is_span = |start: i64, duration: i64| {
        (0..=MAX_FRAMES).contains(&start) && (1..=MAX_FRAMES).contains(&duration)
    };
    let is_fade = |fade: i64| (0..=MAX_FRAMES).contains(&fade);
    let clips_fit = video.clips.iter().all(|clip| {
        is_span(0, clip.duration)
            && (MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT).contains(&clip.speed_percent)
            && clip.volume_percent <= MAX_VOLUME_PERCENT
            && is_fade(clip.fade_in)
            && is_fade(clip.fade_out)
    });
    let music_fits = video.music.iter().all(|music| {
        is_span(music.start, music.duration)
            && music.volume_percent <= MAX_VOLUME_PERCENT
            && is_fade(music.fade_in)
            && is_fade(music.fade_out)
    });
    let is_word = |word: &CaptionWord| {
        (0..=MAX_FRAMES).contains(&word.start)
            && (0..=MAX_FRAMES).contains(&word.duration)
            && word.text.chars().count() <= MAX_WORD_CHARS
    };
    let captions_fit = video.captions.iter().all(|caption| {
        is_span(caption.start, caption.duration)
            && caption.words.len() <= MAX_CAPTION_WORDS
            && caption.words.iter().all(is_word)
    });
    if video
        .words_per_line
        .is_some_and(|count| !(1..=MAX_WORDS_PER_LINE).contains(&count))
    {
        return Err("words per line");
    }
    let titles_fit = video.titles.iter().all(|title| {
        let mut animation = title.animation;
        is_span(title.start, title.duration)
            && animation
                .motions_mut()
                .all(|motion| is_span(0, motion.duration))
    });

    let overlays_fit = video.overlays.iter().all(|overlay| {
        is_span(overlay.start, overlay.duration) && overlay.volume_percent <= MAX_VOLUME_PERCENT
    });

    let pictures_fit = video
        .clips
        .iter()
        .map(|clip| (clip.placement, clip.green_screen))
        .chain(
            video
                .overlays
                .iter()
                .map(|overlay| (overlay.placement, overlay.green_screen)),
        )
        .all(|(placement, green_screen)| {
            placement.is_none_or(|placement| placement.bad_value().is_none())
                && green_screen.is_none_or(|screen| screen.bad_value().is_none())
        });
    let keyframes_fit = video
        .clips
        .iter()
        .all(|clip| bad_keyframes(&clip.keyframes, Target::ClipId(clip.clip_id)).is_none())
        && video.overlays.iter().all(|overlay| {
            bad_keyframes(&overlay.keyframes, Target::OverlayId(overlay.overlay_id)).is_none()
        });
    if !keyframes_fit {
        return Err("a keyframe");
    }
    if !pictures_fit {
        return Err("a picture placement");
    }

    let tracks = &video.tracks;
    let tracks_fit = [&tracks.music, &tracks.text]
        .iter()
        .all(|list| list.len() <= MAX_TRACKS as usize)
        && [&tracks.main, &tracks.overlays, &tracks.captions]
            .into_iter()
            .chain(&tracks.music)
            .chain(&tracks.text)
            .all(|track| {
                track.name.len() <= MAX_TRACK_NAME_BYTES
                    && track.volume_percent <= MAX_VOLUME_PERCENT
            })
        && video.music.iter().all(|music| music.track < MAX_TRACKS)
        && video.titles.iter().all(|title| title.track < MAX_TRACKS);
    if !tracks_fit {
        return Err("a track");
    }

    if !(clips_fit && music_fits && captions_fit && titles_fit && overlays_fit) {
        return Err("a position on the timeline");
    }
    Ok(())
}

fn clamp_looks(project: &mut Project) {
    for video in &mut project.videos {
        video.caption_look = video.caption_look.clamped();
        for title in &mut video.titles {
            title.look = title.look.clamped();
        }
        for caption in &mut video.captions {
            caption.look = caption.look.as_ref().map(TextLook::clamped);
        }
    }
}

/// Sound that shares a track and a time, as older versions saved it, goes to separate tracks with
/// the same switches, so that it sounds the same.
fn separate_sound(project: &mut Project) {
    for video in &mut project.videos {
        let mut order: Vec<usize> = (0..video.music.len()).collect();
        order.sort_by_key(|&index| video.music[index].start);
        let mut placed: Vec<(u32, i64, i64)> = Vec::new();
        for index in order {
            let music = &video.music[index];
            let (own, start, end) = (music.track, music.start, music.start + music.duration);
            let switches = video.tracks.get(TrackKind::Music, own);
            let is_free = |track: &u32| {
                let other = video.tracks.get(TrackKind::Music, *track);
                let sounds_alike = (other.is_muted, other.is_hidden, other.volume_percent)
                    == (
                        switches.is_muted,
                        switches.is_hidden,
                        switches.volume_percent,
                    );
                let is_empty = !video.music.iter().any(|music| music.track == *track);
                (sounds_alike || is_empty)
                    && !placed
                        .iter()
                        .any(|&(used, from, to)| used == *track && start < to && from < end)
            };
            let track = (own..MAX_TRACKS).find(is_free).unwrap_or(own);
            placed.push((track, start, end));
            if track != own {
                let name = video.tracks.get(TrackKind::Music, track).name;
                video
                    .tracks
                    .set(TrackKind::Music, track, Track { name, ..switches });
                video.music[index].track = track;
            }
        }
    }
}

fn is_source_time(time_base: TimeBase, ticks: i64) -> bool {
    let micros = i128::from(ticks) * i128::from(time_base.numerator) * 1_000_000;
    let limit = i128::from(MAX_MEDIA_MICROS) * i128::from(time_base.denominator);

    ticks >= 0 && micros <= limit
}

fn is_frame_size(width: u32, height: u32) -> bool {
    (1..=MAX_FRAME_SIDE).contains(&width) && (1..=MAX_FRAME_SIDE).contains(&height)
}
