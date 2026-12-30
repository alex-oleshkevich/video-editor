use std::fs::{self, DirEntry, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::SystemTime;

use crate::language::tr;
use anyhow::{Context, Result, bail};
use editor_agent::same_media;
use editor_core::{
    Media, MediaId, MediaKind, MusicId, Platform, Project, StorageError, folder_inside,
    load_project, media_path, read_project, save_project,
};
use editor_engine::free_path;
use editor_library::{Library, NewItem, Origin, copy_in};
use gpui::RenderImage;
use image::{Frame, RgbaImage};

const SOURCES: &str = "sources";
pub(crate) const RENDERS: &str = "renders";
const RENDER_COVER_HEIGHT: u32 = 256;
pub const MAX_NAME_CHARS: usize = 60;
const PART_ID_CHARS: usize = 26;
const MICROS_PER_SECOND: i64 = 1_000_000;
const PREVIEW_HEIGHT: u32 = 476;
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_WAITING_LOG_LINES: usize = 1000;
// shortcut: each tab of the media library lists at most this many, page it when one outgrows that.
const MAX_LIBRARY_ITEMS: usize = 20_000;
// A file is handed to the system only under one of these, so a project cannot start a program.
const MEDIA_EXTENSIONS: [&str; 17] = [
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "jpg", "jpeg", "png", "gif", "webp", "heic", "mp3",
    "m4a", "wav", "aac", "flac",
];

pub struct ProjectCard {
    pub folder: PathBuf,
    pub name: String,
    pub changed_at: SystemTime,
    /// The file and the position in it that stand for the project.
    pub cover: Option<(PathBuf, i64)>,
    pub problem: Option<Problem>,
}

/// Why a project cannot be shown.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Missing,
    Unreadable,
}

pub struct Preview {
    pub picture: Option<Arc<RenderImage>>,
    pub micros: i64,
    pub width: u32,
    pub height: u32,
}

/// A finished video or an original of one project.
pub struct LibraryItem {
    pub folder: PathBuf,
    /// Relative to the project folder, and checked to stay inside it.
    pub file: PathBuf,
    pub project: String,
    /// The part of a render's name after the video, or the video too when there are several.
    pub detail: String,
    /// What the search looks through, in lower case.
    pub search: String,
    pub kind: MediaKind,
    /// Known for originals; a render is measured when it comes on screen.
    pub micros: Option<i64>,
    /// `None` when the file is gone.
    pub bytes: Option<u64>,
    pub changed_at: SystemTime,
}

impl LibraryItem {
    pub fn path(&self) -> PathBuf {
        self.folder.join(&self.file)
    }

    pub fn file_name(&self) -> String {
        file_name(&self.file)
    }
}

fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

#[derive(Default)]
pub struct Catalog {
    pub finished: Vec<LibraryItem>,
    pub originals: Vec<LibraryItem>,
    /// Folder and name of every project that opens, the newest first.
    pub projects: Vec<(PathBuf, String)>,
}

pub struct RenderedFile {
    pub path: PathBuf,
    pub name: String,
    pub changed_at: SystemTime,
    pub bytes: u64,
    pub seconds: i64,
    pub cover: Option<Arc<RenderImage>>,
    pub has_edit: bool,
}

pub fn projects_folder() -> PathBuf {
    if let Some(folder) = std::env::var_os("VIDEO_EDITOR_PROJECTS") {
        return folder.into();
    }

    let home = std::env::home_dir().unwrap_or_default();
    home.join("Videos").join("Video Editor")
}

pub fn library_folder() -> PathBuf {
    if let Some(folder) = std::env::var_os("VIDEO_EDITOR_LIBRARY") {
        return folder.into();
    }

    data_folder().join("library")
}

pub fn models_folder() -> PathBuf {
    data_folder().join("models")
}

pub fn speech_cache_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let cache = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map_or(home, PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else {
        std::env::var_os("XDG_CACHE_HOME").map_or_else(|| home.join(".cache"), PathBuf::from)
    };
    cache.join("video-editor").join("speech")
}

/// Steps of the built-in agent: ids, sizes and times, no content. A thread of its own writes them,
/// so a paid call never waits for the disk; a line that finds the queue full is dropped.
#[derive(Clone)]
pub struct AgentLog(SyncSender<Vec<u8>>);

impl AgentLog {
    pub fn start() -> Self {
        let (sender, lines) = mpsc::sync_channel::<Vec<u8>>(MAX_WAITING_LOG_LINES);
        thread::spawn(move || {
            let folder = data_folder().join("logs");
            let mut is_reported = false;
            for line in lines {
                if let Err(error) = add_to_log(&folder, &line)
                    && !is_reported
                {
                    is_reported = true;
                    tracing::warn!(error = ?error.kind(), "agent log not written");
                }
            }
        });

        Self(sender)
    }
}

impl Write for AgentLog {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let _ = self.0.try_send(line.to_vec());
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Opened for each line: another window of the app may have started a new file.
fn add_to_log(folder: &Path, line: &[u8]) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    let path = folder.join("agent.log");
    let size = path.metadata().map_or(0, |log| log.len());
    if size + line.len() as u64 > MAX_LOG_BYTES {
        fs::rename(&path, folder.join("agent.old.log"))?;
    }

    File::options()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line)
}

fn data_folder() -> PathBuf {
    let from_variable = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let home = std::env::home_dir().unwrap_or_default();
    let data = if cfg!(target_os = "windows") {
        from_variable("LOCALAPPDATA").unwrap_or(home)
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        from_variable("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"))
    };

    data.join("video-editor")
}

pub fn save_to_library(
    source: &Path,
    name: String,
    is_meme: bool,
    is_generated: bool,
) -> Result<()> {
    let probed = editor_media::probe(source)?;
    if probed.kind != MediaKind::Image && probed.duration == 0 {
        bail!("the file has no length");
    }

    let item = NewItem {
        kind: probed.kind,
        name,
        description: String::new(),
        is_meme,
        duration_micros: probed.time_base.ticks_to_micros(probed.duration),
        width: probed.width,
        height: probed.height,
        has_audio: probed.has_audio,
        origin: if is_generated || project_source_is_generated(source) {
            Origin::Created {
                prompt: String::new(),
                model: String::new(),
                cost_micro_dollars: 0,
            }
        } else {
            Origin::Own
        },
    };
    Library::open(&library_folder())?.add(source, item)?;

    Ok(())
}

/// Newest first. A folder of `root` without a project file is passed over; a remembered one stays
/// in the list whatever happened to it.
pub fn list_projects(root: &Path, remembered: &[PathBuf]) -> Vec<ProjectCard> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    let mut cards: Vec<ProjectCard> = entries
        .map(|entry| entry.path())
        // A stray file fails to open with another error than a folder without a project.
        .filter(|path| path.is_dir())
        .filter_map(|folder| match read_card(folder.clone()) {
            Ok(card) => Some(card),
            Err(StorageError::NotAProject) => None,
            Err(error) => Some(problem_card(folder, &error)),
        })
        .collect();

    for folder in remembered {
        if cards.iter().any(|card| &card.folder == folder) {
            continue;
        }
        let card = read_card(folder.clone());
        cards.push(card.unwrap_or_else(|error| problem_card(folder.clone(), &error)));
    }
    cards.sort_by_key(|card| std::cmp::Reverse(card.changed_at));

    cards
}

fn problem_card(folder: PathBuf, error: &StorageError) -> ProjectCard {
    ProjectCard {
        name: file_name(&folder),
        changed_at: changed_at(&folder),
        cover: None,
        problem: Some(match error {
            StorageError::NotAProject => Problem::Missing,
            _ => Problem::Unreadable,
        }),
        folder,
    }
}

fn read_card(folder: PathBuf) -> Result<ProjectCard, StorageError> {
    let project = load_project(&folder)?;

    Ok(ProjectCard {
        cover: cover_source(&folder, &project),
        changed_at: changed_at(&folder),
        name: project.name,
        folder,
        problem: None,
    })
}

fn changed_at(folder: &Path) -> SystemTime {
    folder
        .join("project.json")
        .metadata()
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn cover_source(folder: &Path, project: &Project) -> Option<(PathBuf, i64)> {
    let clip = project.videos.first()?.clips.first()?;
    let media = project.media(clip.media_id)?;

    Some((media_path(folder, &media.file)?, clip.source_start))
}

pub fn read_catalog(root: &Path, remembered: &[PathBuf]) -> Catalog {
    let mut catalog = Catalog::default();
    for card in list_projects(root, remembered) {
        let Ok(project) = load_project(&card.folder) else {
            continue;
        };
        add_originals(&mut catalog.originals, &card, &project);
        add_renders(&mut catalog.finished, &card, &project);
        catalog.projects.push((card.folder, card.name));
    }
    catalog
        .finished
        .sort_by_key(|item| std::cmp::Reverse(item.changed_at));
    catalog.finished.truncate(MAX_LIBRARY_ITEMS);
    catalog.originals.truncate(MAX_LIBRARY_ITEMS);

    catalog
}

fn add_originals(originals: &mut Vec<LibraryItem>, card: &ProjectCard, project: &Project) {
    for media in project.listed_media() {
        let Some(path) = media_path(&card.folder, &media.file) else {
            continue;
        };
        if !is_media(&media.file) {
            continue;
        }

        let micros = (media.kind != MediaKind::Image)
            .then(|| media.time_base.ticks_to_micros(media.duration));
        originals.push(LibraryItem {
            folder: card.folder.clone(),
            file: media.file.clone(),
            project: card.name.clone(),
            detail: String::new(),
            search: search_text(&[&card.name, &file_name(&media.file)]),
            kind: media.kind,
            micros,
            bytes: path.metadata().ok().map(|metadata| metadata.len()),
            changed_at: card.changed_at,
        });
    }
}

fn add_renders(finished: &mut Vec<LibraryItem>, card: &ProjectCard, project: &Project) {
    let Ok(entries) = std::fs::read_dir(card.folder.join(RENDERS)) else {
        return;
    };

    for entry in entries.flatten() {
        let file = Path::new(RENDERS).join(entry.file_name());
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        // `media_path` also refuses a renders folder that is a link out of the project.
        if !is_file || !is_media(&file) || media_path(&card.folder, &file).is_none() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };

        if is_cover(&file) {
            continue;
        }
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let (video, platform) = stem.rsplit_once(", ").unwrap_or((&stem, ""));
        let detail = if project.videos.len() > 1 && !platform.is_empty() {
            format!("{platform}, {video}")
        } else {
            platform.to_owned()
        };
        finished.push(LibraryItem {
            folder: card.folder.clone(),
            project: card.name.clone(),
            search: search_text(&[&card.name, &detail, &file_name(&file)]),
            detail,
            kind: MediaKind::Video,
            micros: None,
            bytes: Some(metadata.len()),
            changed_at: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            file,
        });
    }
}

/// The cover that an export writes beside its video is not a video of its own.
fn is_cover(file: &Path) -> bool {
    file.file_stem()
        .is_some_and(|stem| stem.to_string_lossy().ends_with(".cover"))
}

fn search_text(parts: &[&str]) -> String {
    parts.join("\n").to_lowercase()
}

pub fn is_media(file: &Path) -> bool {
    file.extension().is_some_and(|extension| {
        MEDIA_EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

pub fn preview(path: &Path, ticks: i64) -> Preview {
    let probed = editor_media::probe(path).ok();
    let has_picture = probed
        .as_ref()
        .is_some_and(|probed| probed.kind != MediaKind::Audio);

    Preview {
        picture: has_picture
            .then(|| picture(path, ticks, PREVIEW_HEIGHT))
            .flatten(),
        micros: probed.as_ref().map_or(0, |probed| {
            probed.time_base.ticks_to_micros(probed.duration)
        }),
        width: probed.as_ref().map_or(0, |probed| probed.width),
        height: probed.as_ref().map_or(0, |probed| probed.height),
    }
}

pub fn picture(path: &Path, ticks: i64, height: u32) -> Option<Arc<RenderImage>> {
    let mut picture = None;
    editor_media::thumbnails(path, &[ticks], height, |_, thumbnail| {
        picture = render_image(thumbnail.width, thumbnail.height, thumbnail.bgra);
        Ok(())
    })
    .ok()?;
    picture
}

/// Newest first. Only what opens as media counts, so a half written file is passed over.
pub fn list_renders(folder: &Path) -> Vec<RenderedFile> {
    let Ok(entries) = std::fs::read_dir(folder.join(RENDERS)) else {
        return Vec::new();
    };

    let mut renders: Vec<RenderedFile> = entries
        .flatten()
        .filter_map(|entry| read_render(&entry))
        .collect();
    renders.sort_by_key(|render| std::cmp::Reverse(render.changed_at));

    renders
}

fn read_render(entry: &DirEntry) -> Option<RenderedFile> {
    // A link in a shared project could point anywhere, so only real files count.
    if !entry.file_type().ok()?.is_file() {
        return None;
    }
    let path = entry.path();
    if is_cover(&path)
        || path
            .extension()
            .is_some_and(|extension| extension == "part")
    {
        return None;
    }

    let metadata = entry.metadata().ok()?;
    let probed = editor_media::probe(&path).ok()?;
    let micros = probed.time_base.ticks_to_micros(probed.duration);

    Some(RenderedFile {
        name: path.file_stem()?.to_string_lossy().into_owned(),
        changed_at: metadata.modified().ok()?,
        bytes: metadata.len(),
        seconds: micros / MICROS_PER_SECOND,
        cover: picture(&path, 0, RENDER_COVER_HEIGHT),
        has_edit: path
            .with_extension("edit.json")
            .symlink_metadata()
            .is_ok_and(|entry| entry.is_file()),
        path,
    })
}

/// Removes what an export that was killed left in the renders folder. Only the open project may
/// call it: its lock keeps another copy of the app from exporting here, and what this copy writes
/// is newer than its start.
pub fn sweep_export_parts(folder: &Path) {
    static FIRST_SWEEP: LazyLock<SystemTime> = LazyLock::new(SystemTime::now);
    let started = *FIRST_SWEEP;
    if !folder.join(RENDERS).is_dir() {
        return;
    }
    let entries = renders_folder(folder)
        .ok()
        .and_then(|renders| std::fs::read_dir(renders).ok());
    for entry in entries.into_iter().flatten().flatten() {
        // Only the names our own export gives: "<file>.<id>.part".
        let is_ours = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".part"))
            .and_then(|name| name.rsplit_once('.'))
            .is_some_and(|(_, id)| {
                id.len() == PART_ID_CHARS && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
        let is_left = entry.metadata().is_ok_and(|found| {
            found.is_file() && found.modified().is_ok_and(|changed| changed < started)
        });
        if is_ours && is_left {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn render_edit(folder: &Path, path: &Path) -> Option<Project> {
    let directory = folder.join(RENDERS);
    if path.parent()? != directory || !directory.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let path = path.with_extension("edit.json");
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let edit = read_project(File::open(path).ok()?).ok()?;
    (edit.videos.len() == 1).then_some(edit)
}

pub fn render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    // GPUI reads the bytes as BGRA, whatever the type of the buffer says.
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

pub fn create_project(
    root: &Path,
    name: &str,
    format: Option<((u32, u32), Option<Platform>)>,
) -> Result<(PathBuf, Project)> {
    let folder = free_path(root, &safe_name(name), "");
    let mut project = Project::new(name);
    if let Some(((width, height), platform)) = format {
        let video = &mut project.videos[0];
        video.width = width;
        video.height = height;
        video.platform = platform;
    }
    let made = std::fs::create_dir_all(folder.join(SOURCES))
        .context("cannot create the project folder")
        .and_then(|()| Ok(save_project(&folder, &project)?));
    if made.is_err() {
        // The name was free a moment ago, so only what was just made goes.
        let _ = std::fs::remove_dir_all(&folder);
    }
    made?;

    Ok((folder, project))
}

/// Copies a file into the project. The original is never touched.
pub fn import_media(folder: &Path, source: &Path, on_bytes: impl FnMut(u64)) -> Result<Media> {
    import_media_as(folder, source, stem(source)?, on_bytes)
}

/// The name of a file without its extension, as the project shows it.
pub fn stem(source: &Path) -> Result<String> {
    source
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .context("the file has no name")
}

/// Whether an import of this file would be accepted.
pub fn is_importable(source: &Path) -> bool {
    probe_media(source).is_ok()
}

pub(crate) fn probe_media(source: &Path) -> Result<editor_media::ProbedMedia> {
    let probed = editor_media::probe(source)?;
    if probed.kind != MediaKind::Image && probed.duration == 0 {
        bail!("the file has no length");
    }
    Ok(probed)
}

/// The source of the project that holds this library file already, else a new copy of it.
/// `true` when the copy is new.
pub fn take_from_library(
    folder: &Path,
    project: &Project,
    source: &Path,
    name: String,
    is_generated: bool,
) -> Result<(Media, bool)> {
    if let Some(media) = same_media(project, folder, source) {
        return Ok((media.clone(), false));
    }

    let mut media = import_media_as(folder, source, name, |_| {})?;
    media.is_generated |= is_generated;
    Ok((media, true))
}

pub fn import_media_as(
    folder: &Path,
    source: &Path,
    name: String,
    mut on_bytes: impl FnMut(u64),
) -> Result<Media> {
    import_media_while(folder, source, name, |count| {
        on_bytes(count);
        true
    })
}

/// As `import_media_as`, with a copy that stops when `on_bytes` returns `false`.
pub fn import_media_while(
    folder: &Path,
    source: &Path,
    name: String,
    on_bytes: impl FnMut(u64) -> bool,
) -> Result<Media> {
    let probed = probe_media(source)?;

    let extension = source
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    let sources = folder_inside(folder, SOURCES)
        .map_err(StorageError::from)
        .context("the sources folder is not safe")?;
    let file_name = format!("{}{extension}", safe_name(&name));
    let copy = copy_in(source, &sources, file_name.as_ref(), on_bytes)
        .context("cannot copy the file into the project")?;

    Ok(Media {
        media_id: MediaId::new(),
        kind: probed.kind,
        name,
        file: Path::new(SOURCES).join(copy.file_name().context("the copy has no name")?),
        time_base: probed.time_base,
        duration: probed.duration,
        width: probed.width,
        height: probed.height,
        has_audio: probed.has_audio,
        is_hdr: probed.is_hdr,
        is_generated: project_source_is_generated(source),
        is_removed: false,
    })
}

/// Where a new voice recording is written, inside the project.
pub fn new_recording(folder: &Path) -> std::io::Result<PathBuf> {
    let sources = folder_inside(folder, SOURCES)?;
    std::fs::create_dir_all(&sources)?;

    Ok(sources.join(format!("voice-{}.wav", MusicId::new())))
}

/// The recording as media of the project. `None` when nothing was written into it.
pub fn recorded_media(path: &Path, name: String) -> Option<Media> {
    let probed = probe_media(path).ok()?;

    Some(Media {
        media_id: MediaId::new(),
        kind: probed.kind,
        name,
        file: Path::new(SOURCES).join(path.file_name()?),
        time_base: probed.time_base,
        duration: probed.duration,
        width: probed.width,
        height: probed.height,
        has_audio: probed.has_audio,
        is_hdr: probed.is_hdr,
        is_generated: false,
        is_removed: false,
    })
}

fn project_source_is_generated(source: &Path) -> bool {
    let Some(directory) = source.parent() else {
        return false;
    };
    let Some(folder) = directory.parent() else {
        return false;
    };
    if directory.file_name().is_some_and(|name| name == SOURCES) {
        if !folder
            .join("project.json")
            .symlink_metadata()
            .is_ok_and(|entry| entry.is_file())
        {
            return false;
        }
        let Ok(project) = load_project(folder) else {
            return false;
        };
        return project.media.iter().any(|media| {
            media.is_generated && media_path(folder, &media.file).is_some_and(|path| path == source)
        });
    }
    if directory.file_name().is_some_and(|name| name == RENDERS)
        && let Some(edit) = render_edit(folder, source)
    {
        return edit
            .videos
            .first()
            .is_some_and(|video| crate::review::first_generated(&edit, video).is_some());
    }
    false
}

pub fn render_path(folder: &Path, name: &str, extension: &str) -> Result<PathBuf> {
    // A custom export brings the typed name: it must not leave the folder or hide the file.
    if Path::new(name).file_name() != Some(name.as_ref()) || name.starts_with('.') {
        bail!("not a file name");
    }
    let renders = renders_folder(folder)?;

    Ok(free_path(&renders, name, &format!(".{extension}")))
}

/// A new text file beside the exports; it never replaces one.
pub fn write_beside_renders(
    folder: &Path,
    name: &str,
    extension: &str,
    text: &str,
) -> Result<PathBuf> {
    let path = render_path(folder, &safe_name(name), extension)?;
    File::create_new(&path)?.write_all(text.as_bytes())?;

    Ok(path)
}

pub fn renders_folder(folder: &Path) -> Result<PathBuf> {
    folder_inside(folder, RENDERS)
        .map_err(StorageError::from)
        .context("the renders folder is not safe")
}

pub fn safe_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .filter(|character| !character.is_control() && !r#"/\:*?"<>|"#.contains(*character))
        .take(MAX_NAME_CHARS)
        .collect();
    let safe = safe.trim().trim_matches('.');

    if safe.is_empty() {
        tr("Untitled", "Без названия").into()
    } else {
        safe.into()
    }
}

pub fn source_name(media: &Media) -> String {
    file_name(&media.file)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    // Opening a project deletes files, so only what a killed export left may go.
    // GIVEN a renders folder with an old part of an export, a fresh one, a foreign part and a video
    // WHEN the project is swept
    // THEN only the old part of an export is gone
    #[test]
    fn only_what_a_killed_export_left_is_swept() {
        let folder =
            std::env::temp_dir().join(format!("video-editor-sweep-{}", std::process::id()));
        let renders = folder.join(RENDERS);
        fs::create_dir_all(&renders).expect("folder");
        let minute = Duration::from_secs(60);
        // The second part stands for one that this copy of the app is writing.
        let (old, fresh) = (SystemTime::now() - minute, SystemTime::now() + minute);
        let names = [
            "film.mp4.01JZ0000000000000000000000.part",
            "film.mp4.01JZ0000000000000000000001.part",
            "notes.part",
            "film.mp4",
        ];
        for name in names {
            let file = File::create(renders.join(name)).expect("file");
            let changed = if name == names[1] { fresh } else { old };
            file.set_modified(changed).expect("time");
        }

        sweep_export_parts(&folder);

        let left = names.map(|name| renders.join(name).exists());
        fs::remove_dir_all(&folder).expect("clean");
        assert_eq!(left, [false, true, true, true]);
    }
}
