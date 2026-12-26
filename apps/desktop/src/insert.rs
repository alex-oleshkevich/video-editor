use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use editor_agent::{InsertRequest, SearchMemes};
use editor_core::{MediaKind, Operation, Project, VideoId};
use editor_engine::has_green_screen;
use editor_library::{Filter, Item, Library};
use serde_json::json;

use crate::files;

pub fn search_memes(search: &SearchMemes) -> Result<String> {
    let found: Vec<_> = Library::open(&files::library_folder())?
        .list(Filter::Memes, &search.query, search.limit())?
        .into_iter()
        .map(|item| {
            json!({
                "library_id": item.library_id.to_string(),
                "name": item.name,
                "description": item.description,
                "kind": match item.kind {
                    MediaKind::Video => "video",
                    MediaKind::Image => "picture",
                    MediaKind::Audio => "sound",
                },
                "duration_ms": item.duration_micros / 1000,
            })
        })
        .collect();

    Ok(json!({ "memes": found }).to_string())
}

/// The operation of `add_meme` or `add_sound`. A library file is copied into the project first,
/// and the copy goes again when the edit would be refused.
pub fn prepare(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    request: &InsertRequest,
) -> Result<(Operation, Option<String>)> {
    let Some(library_id) = request.library_id() else {
        let InsertRequest::Sound(sound) = request else {
            bail!("give a library_id");
        };
        let media = sound
            .media_id
            .and_then(|media_id| project.media(media_id))
            .context("the project has no such media")?;

        return request.operation(project, video_id, media, false);
    };

    let library = Library::open(&files::library_folder())?;
    let item: Item = library
        .list(Filter::All, "", u32::MAX)?
        .into_iter()
        .find(|item| item.library_id.to_string() == library_id)
        .filter(|item| item.is_meme || matches!(request, InsertRequest::Sound(_)))
        .context("the library has no such item")?;
    let source = library.path_of(&item)?;
    let (media, is_new) = files::take_from_library(folder, project, &source, item.name.clone())?;
    let copy = folder.join(&media.file);

    let prepared = (|| {
        let is_picture = matches!(request, InsertRequest::Meme(_)) && item.kind != MediaKind::Audio;
        let has_screen = is_picture && has_green_screen(&copy)?;
        let prepared = request.operation(project, video_id, &media, has_screen)?;
        prepared.0.apply(&mut project.clone())?;
        anyhow::Ok(prepared)
    })();
    if prepared.is_err() && is_new {
        let _ = fs::remove_file(&copy);
    }

    prepared
}
