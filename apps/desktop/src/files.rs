use std::fs::DirEntry;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::language::tr;
use anyhow::{Context, Result, bail};
use editor_agent::same_media;
use editor_core::{
    Media, MediaId, MediaKind, Project, StorageError, folder_inside, load_project, media_path,
    save_project,
};
use editor_engine::free_path;
use editor_library::{Library, NewItem, Origin, copy_in};
use gpui::RenderImage;
use image::{Frame, RgbaImage};

const SOURCES: &str = "sources";
const RENDERS: &str = "renders";
const COVER_HEIGHT: u32 = 634;
const RENDER_COVER_HEIGHT: u32 = 256;
const MAX_NAME_CHARS: usize = 60;
const MICROS_PER_SECOND: i64 = 1_000_000;
const PREVIEW_HEIGHT: u32 = 476;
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

/// Why a remembered project cannot be shown.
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

pub fn save_to_library(source: &Path, name: String, is_meme: bool) -> Result<()> {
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
        origin: Origin::Own,
    };
    Library::open(&library_folder())?.add(source, item)?;

    Ok(())
}

/// Newest first. A folder of `root` that is not a project is passed over; a remembered one stays
/// in the list whatever happened to it.
pub fn list_projects(root: &Path, remembered: &[PathBuf]) -> Vec<ProjectCard> {
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    let mut cards: Vec<ProjectCard> = entries
        .filter_map(|entry| read_card(entry.path()).ok())
        .collect();

    for folder in remembered {
        if cards.iter().any(|card| &card.folder == folder) {
            continue;
        }
        cards.push(read_card(folder.clone()).unwrap_or_else(|error| {
            ProjectCard {
                name: folder
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                folder: folder.clone(),
                changed_at: SystemTime::UNIX_EPOCH,
                cover: None,
                problem: Some(match error {
                    StorageError::NotAProject => Problem::Missing,
                    _ => Problem::Unreadable,
                }),
            }
        }));
    }
    cards.sort_by_key(|card| std::cmp::Reverse(card.changed_at));

    cards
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
    for media in &project.media {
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

        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let (video, platform) = stem.rsplit_once(", ").unwrap_or((&stem, ""));
        let detail = if project.videos.len() > 1 && !platform.is_empty() {
            format!("{video}, {platform}")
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

pub fn cover(path: &Path, ticks: i64) -> Option<Arc<RenderImage>> {
    picture(path, ticks, COVER_HEIGHT)
}

pub fn picture(path: &Path, ticks: i64, height: u32) -> Option<Arc<RenderImage>> {
    let mut picture = None;
    editor_media::thumbnails(path, &[ticks], height, |_, thumbnail| {
        picture = render_image(thumbnail.width, thumbnail.height, thumbnail.bgra);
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
    if path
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
        seconds: (micros + MICROS_PER_SECOND / 2) / MICROS_PER_SECOND,
        cover: picture(&path, 0, RENDER_COVER_HEIGHT),
        path,
    })
}

pub fn render_image(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    // GPUI reads the bytes as BGRA, whatever the type of the buffer says.
    let buffer = RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

pub fn create_project(root: &Path, name: &str) -> Result<(PathBuf, Project)> {
    let folder = free_path(root, &safe_name(name), "");
    std::fs::create_dir_all(folder.join(SOURCES)).context("cannot create the project folder")?;

    let project = Project::new(name);
    save_project(&folder, &project)?;

    Ok((folder, project))
}

/// Copies a file into the project. The original is never touched.
pub fn import_media(folder: &Path, source: &Path, on_bytes: impl FnMut(u64)) -> Result<Media> {
    let name = source
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .context("the file has no name")?;

    import_media_as(folder, source, name, on_bytes)
}

/// Whether an import of this file would be accepted.
pub fn is_importable(source: &Path) -> bool {
    probe_media(source).is_ok()
}

fn probe_media(source: &Path) -> Result<editor_media::ProbedMedia> {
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
) -> Result<(Media, bool)> {
    if let Some(media) = same_media(project, folder, source) {
        return Ok((media.clone(), false));
    }

    Ok((import_media_as(folder, source, name, |_| {})?, true))
}

pub fn import_media_as(
    folder: &Path,
    source: &Path,
    name: String,
    on_bytes: impl FnMut(u64),
) -> Result<Media> {
    let probed = probe_media(source)?;

    let extension = source
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    let sources = folder_inside(folder, SOURCES).context("the sources folder is not safe")?;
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
    })
}

pub fn render_path(folder: &Path, name: &str, extension: &str) -> Result<PathBuf> {
    let renders = folder_inside(folder, RENDERS).context("the renders folder is not safe")?;

    Ok(free_path(
        &renders,
        &safe_name(name),
        &format!(".{extension}"),
    ))
}

fn safe_name(name: &str) -> String {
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
