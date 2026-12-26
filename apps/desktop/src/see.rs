//! Looking at source files for the agent: frames, measurements, search and paid watching.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use anyhow::{Context as _, Result};
use editor_agent::{
    ChatRequest, Confirmation, Halt, MAX_WATCHED_SCENES, Model, PaidRequest, SceneNote, Searchable,
    Thoroughness, Work, in_background, load_notes, notes_from_reply, read_key, save_notes, search,
    watch_messages,
};
use editor_core::{Media, MediaId, MediaKind, Project, VideoId, media_path};
use editor_media::{Analysis, Scene, analyze, thumbnails};
use serde_json::{Value, json};

use crate::account;
use crate::assistant::{Problem, png, problem};

const FRAME_HEIGHT: u32 = 384;
const MAX_LISTED_SCENES: usize = 50;
const MAX_OFFERED_MEDIA: usize = 8;
const NOTE_TOKENS: u64 = 100;
// A scene this many stops under the ones beside it looks wrong.
const DARK_STOPS: f32 = -0.7;
const SHAKY_PERCENT: f32 = 1.5;
// The screen's curve: a step of light is not a step of the stored brightness.
const GAMMA: f32 = 2.2;

/// What `view_media` answers.
pub struct Look {
    pub text: String,
    pub frames_png: Vec<Vec<u8>>,
    /// The media, when nobody has described its scenes yet.
    pub undescribed: Option<MediaId>,
}

/// Decodes: call it off the UI thread.
pub fn view(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    media_id: MediaId,
    at_ms: &[i64],
) -> Result<Look> {
    let media = project.media(media_id).context("there is no such media")?;
    let analysis = analysis(folder, media)?;
    let notes = load_notes(folder, media_id);
    let mut report = json!({
        "media_id": media_id,
        "name": media.name,
        "scenes": scene_cards(&analysis, notes.as_deref()),
        "described": notes.is_some(),
    });
    let neighbors = beside_on_timeline(folder, project, video_id, media_id);
    if !neighbors.is_empty() {
        report["beside_on_timeline"] = json!(neighbors);
    }

    let frames_png = match media.kind {
        MediaKind::Audio => Vec::new(),
        _ => frames(folder, media, &positions(media, at_ms))?,
    };

    Ok(Look {
        text: report.to_string(),
        frames_png,
        undescribed: (notes.is_none() && media.kind != MediaKind::Audio).then_some(media_id),
    })
}

/// The answer to `get_scenes`: what `view` says of the scenes, without pictures.
pub fn scenes(folder: &Path, project: &Project, media_id: MediaId) -> Result<Look> {
    let media = project.media(media_id).context("there is no such media")?;
    let analysis = analysis(folder, media)?;
    let notes = load_notes(folder, media_id);
    let report = json!({
        "media_id": media_id,
        "name": media.name,
        "scenes": scene_cards(&analysis, notes.as_deref()),
        "described": notes.is_some(),
    });

    Ok(Look {
        text: report.to_string(),
        frames_png: Vec::new(),
        undescribed: (notes.is_none() && media.kind != MediaKind::Audio).then_some(media_id),
    })
}

fn scene_cards(analysis: &Analysis, notes: Option<&[SceneNote]>) -> Vec<Value> {
    let millis = |tick| analysis.time_base.ticks_to_micros(tick) / 1000;
    let brightness: Vec<Option<f32>> = analysis.scenes.iter().map(brightness).collect();

    analysis
        .scenes
        .iter()
        .take(MAX_LISTED_SCENES)
        .enumerate()
        .map(|(index, scene)| {
            let (from_ms, to_ms) = (millis(scene.span.start), millis(scene.span.end));
            let beside = [index.checked_sub(1), Some(index + 1)]
                .into_iter()
                .flatten()
                .filter_map(|at| brightness.get(at).copied().flatten())
                .collect::<Vec<_>>();
            let note = notes
                .unwrap_or_default()
                .iter()
                .find(|note| note.from_ms < to_ms.max(1) && note.to_ms >= from_ms);
            let mut card = json!({ "from_ms": from_ms, "to_ms": to_ms });
            if let Some(note) = note {
                card["shot"] = json!(note.shot);
                card["action"] = json!(note.action);
            }
            card["measured"] = measured(scene, brightness[index], &beside);
            card
        })
        .collect()
}

/// The answer to `search_media`, and the media nobody has described yet.
pub fn find(folder: &Path, project: &Project, query: &str) -> (String, Vec<MediaId>) {
    let mut undescribed = Vec::new();
    let media: Vec<Searchable> = project
        .media
        .iter()
        .map(|media| {
            let notes = load_notes(folder, media.media_id);
            if notes.is_none() && media.kind != MediaKind::Audio {
                undescribed.push(media.media_id);
            }
            Searchable {
                media_id: media.media_id,
                name: media.name.clone(),
                notes: notes.unwrap_or_default(),
                words: words(folder, media.media_id),
            }
        })
        .collect();

    (
        json!({ "found": search(query, &media) }).to_string(),
        undescribed,
    )
}

fn words(folder: &Path, media_id: MediaId) -> Vec<(i64, i64, String)> {
    let Some(analysis) = Analysis::load(folder, media_id) else {
        return Vec::new();
    };
    let millis = |tick| analysis.time_base.ticks_to_micros(tick) / 1000;

    analysis
        .transcript
        .iter()
        .flat_map(|transcript| &transcript.words)
        .map(|word| (millis(word.start), millis(word.end), word.text.clone()))
        .collect()
}

fn file(folder: &Path, media: &Media) -> Result<std::path::PathBuf> {
    media_path(folder, &media.file).context("the media file is outside the project")
}

/// The stored analysis, else a new one without speech. It is free and stays on this computer.
pub fn analysis(folder: &Path, media: &Media) -> Result<Analysis> {
    if let Some(analysis) = Analysis::load(folder, media.media_id) {
        return Ok(analysis);
    }
    let analysis = analyze(
        &file(folder, media)?,
        None,
        &AtomicBool::new(false),
        &mut |_| {},
    )?;
    if let Err(error) = analysis.save(folder, media.media_id) {
        tracing::warn!(%error, "cannot keep an analysis");
    }

    Ok(analysis)
}

fn positions(media: &Media, at_ms: &[i64]) -> Vec<i64> {
    let last = (media.duration - 1).max(0);

    at_ms
        .iter()
        .map(|ms| {
            let ticks = media.time_base.micros_to_ticks(ms.saturating_mul(1000));
            ticks.clamp(0, last)
        })
        .collect()
}

fn frames(folder: &Path, media: &Media, positions: &[i64]) -> Result<Vec<Vec<u8>>> {
    let mut frames = vec![Vec::new(); positions.len()];
    let mut failed = None;
    thumbnails(
        &file(folder, media)?,
        positions,
        FRAME_HEIGHT,
        |index, picture| match png(picture.width, picture.height, picture.bgra) {
            Ok(encoded) => frames[index] = encoded,
            Err(error) => failed = Some(error),
        },
    )?;

    failed.map_or(Ok(frames), Err)
}

fn brightness(scene: &Scene) -> Option<f32> {
    Some(scene.picture.as_ref()?.brightness_percent)
}

/// How much lighter `ours` is than `theirs`, in stops.
fn stops(ours: f32, theirs: f32) -> f32 {
    let stops = GAMMA * (ours.max(1.0) / theirs.max(1.0)).log2();

    (stops * 10.0).round() / 10.0
}

fn measured(scene: &Scene, ours: Option<f32>, beside: &[f32]) -> Value {
    let mut measured = json!({});
    let mut issues = Vec::new();
    if let (Some(picture), Some(ours)) = (&scene.picture, ours) {
        measured = json!({
            "brightness_percent": picture.brightness_percent.round(),
            "contrast_percent": picture.contrast_percent.round(),
            "temperature": if picture.warmth_percent < 0.0 { "cold" } else { "warm" },
            "palette": picture.main_colors,
            "shake_percent": picture.shake_percent,
            "sharpness_percent": picture.sharpness_percent,
        });
        if !beside.is_empty() {
            let around = beside.iter().sum::<f32>() / beside.len() as f32;
            let difference = stops(ours, around);
            measured["exposure_vs_neighbors_stops"] = json!(difference);
            if difference <= DARK_STOPS {
                issues.push("darker than the scenes beside it");
            }
        }
        if picture.shake_percent > SHAKY_PERCENT {
            issues.push("the camera shakes");
        }
    }
    if let Some(loudness) = scene.sound.as_ref().and_then(|sound| sound.loudness_lufs) {
        measured["loudness_lufs"] = json!(loudness);
    }
    if !issues.is_empty() {
        measured["issues"] = json!(issues);
    }

    measured
}

/// How the clips of this media look next to the clips before and after them.
fn beside_on_timeline(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    media_id: MediaId,
) -> Vec<Value> {
    let Some(video) = project.video(video_id) else {
        return Vec::new();
    };
    let clips: Vec<_> = video.placed_clips().map(|placed| placed.clip).collect();
    let light = |index: usize| {
        let clip = clips.get(index)?;
        let analysis = analysis(folder, project.media(clip.media_id)?).ok()?;
        let scene = analysis
            .scenes
            .iter()
            .find(|scene| scene.span.end > clip.source_start)?;

        brightness(scene)
    };
    let mut found = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        if clip.media_id != media_id || found.len() >= MAX_LISTED_SCENES {
            continue;
        }
        let Some(ours) = light(index) else {
            continue;
        };
        for (side, at) in [("before", index.checked_sub(1)), ("after", Some(index + 1))] {
            let Some(theirs) = at.filter(|&at| at < clips.len()).and_then(light) else {
                continue;
            };
            found.push(json!({
                "clip_id": clip.clip_id,
                "compared_with_clip": side,
                "exposure_stops": stops(ours, theirs),
            }));
        }
    }

    found
}

#[derive(Clone)]
struct ToWatch {
    media_id: MediaId,
    messages: Vec<Value>,
    spans: Vec<(i64, i64)>,
}

/// A look by the watching model, made ready so that its price is exact.
pub struct Offer {
    pub names: Vec<String>,
    pub estimate_micro_dollars: i64,
    model: Model,
    cheaper: Option<(Model, i64)>,
    media: Vec<ToWatch>,
}

impl Offer {
    pub fn cheaper_micro_dollars(&self) -> Option<i64> {
        Some(self.cheaper.as_ref()?.1)
    }

    pub fn with_cheaper(&self) -> Option<Self> {
        let (model, estimate_micro_dollars) = self.cheaper.clone()?;

        Some(Self {
            names: self.names.clone(),
            estimate_micro_dollars,
            model,
            cheaper: None,
            media: self.media.clone(),
        })
    }
}

/// `None` when there is nothing to watch, no key or no model for it. Decodes and may fetch the
/// model list: call it off the UI thread. Nothing leaves the computer here.
pub fn offer(
    folder: &Path,
    project: &Project,
    media_ids: &[MediaId],
    chosen: &BTreeMap<String, String>,
) -> Option<Offer> {
    let key = read_key().ok().flatten()?;
    let client = account::client(Some(key)).ok()?;
    let catalog = account::catalog(&client)?;
    let model = account::model_for(&catalog, chosen, Work::Watch, Thoroughness::Normal)?.clone();

    let mut offer = Offer {
        names: Vec::new(),
        estimate_micro_dollars: 0,
        model,
        cheaper: None,
        media: Vec::new(),
    };
    for &media_id in media_ids.iter().take(MAX_OFFERED_MEDIA) {
        let Some(media) = project.media(media_id) else {
            continue;
        };
        let ready = to_watch(folder, media).and_then(|to_watch| {
            let price = offer
                .model
                .estimate(request(&to_watch).usage())
                .context("the model has no price")?;
            Ok((to_watch, price))
        });
        match ready {
            Ok((to_watch, price)) => {
                offer.names.push(media.name.clone());
                offer.estimate_micro_dollars = offer.estimate_micro_dollars.saturating_add(price);
                offer.media.push(to_watch);
            }
            Err(error) => {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "cannot prepare a media to watch"
                );
            }
        }
    }

    offer.cheaper = catalog
        .automatic(Work::Watch, Thoroughness::Fast)
        .and_then(|cheaper| {
            let total = offer.media.iter().try_fold(0i64, |total, to_watch| {
                Some(total.saturating_add(cheaper.estimate(request(to_watch).usage())?))
            })?;
            (total < offer.estimate_micro_dollars).then(|| (cheaper.clone(), total))
        });

    (!offer.media.is_empty()).then_some(offer)
}

fn to_watch(folder: &Path, media: &Media) -> Result<ToWatch> {
    let analysis = analysis(folder, media)?;
    // Evenly from the whole file when there are more scenes than are sent.
    let count = analysis.scenes.len().min(MAX_WATCHED_SCENES);
    let scenes: Vec<&Scene> = (0..count)
        .map(|index| &analysis.scenes[index * analysis.scenes.len() / count])
        .collect();
    let positions: Vec<i64> = scenes
        .iter()
        .map(|scene| scene.span.start.midpoint(scene.span.end))
        .collect();
    let millis = |tick| analysis.time_base.ticks_to_micros(tick) / 1000;

    Ok(ToWatch {
        media_id: media.media_id,
        messages: watch_messages(&frames(folder, media, &positions)?),
        spans: scenes
            .iter()
            .map(|scene| (millis(scene.span.start), millis(scene.span.end)))
            .collect(),
    })
}

fn request(to_watch: &ToWatch) -> ChatRequest<'_> {
    ChatRequest {
        messages: &to_watch.messages,
        tools: &[],
        max_output_tokens: NOTE_TOKENS * to_watch.spans.len() as u64,
        is_watching: true,
    }
}

/// Only the click of the person on the offered price gets here. Returns what was paid, also when
/// the run stopped halfway.
pub async fn watch(
    offer: Arc<Offer>,
    folder: std::path::PathBuf,
    project_id: String,
    task_id: String,
) -> (i64, Result<(), Problem>) {
    let paid = Arc::new(AtomicI64::new(0));
    let total = paid.clone();
    let watched = in_background(async move {
        let key = read_key()
            .map_err(|_| Problem::NoKeychain)?
            .ok_or(Problem::NoKey)?;
        let client = account::client(Some(key)).map_err(|_| Problem::Network)?;
        let ledger = account::ledger().map_err(|_| Problem::NoBudget)?;
        for to_watch in &offer.media {
            // A retry after a part was paid does not pay for that part again.
            if load_notes(&folder, to_watch.media_id).is_some() {
                continue;
            }
            let request = request(to_watch);
            let price = offer.model.estimate(request.usage());
            let mut yes = price.map(|price| Confirmation::given_by_the_person(&task_id, price));
            let reserved = ledger
                .reserve_for(&task_id, &project_id, &offer.model, request, yes.as_mut())
                .map_err(|error| problem(Halt::Budget(error, None)))?;
            let estimate = reserved.estimate_micro_dollars();
            let reply = client
                .chat(reserved, |_| {})
                .await
                .map_err(|error| problem(Halt::Api(error)))?;
            total.fetch_add(
                reply.cost_micro_dollars.unwrap_or(estimate),
                Ordering::Relaxed,
            );

            let notes: Vec<SceneNote> =
                notes_from_reply(&reply.text, &to_watch.spans).ok_or(Problem::Model)?;
            if let Err(error) = save_notes(&folder, to_watch.media_id, &notes) {
                tracing::warn!(%error, "cannot keep what was seen");
                return Err(Problem::Model);
            }
        }

        Ok(())
    });
    let watched = watched.await.unwrap_or(Err(Problem::Model));

    (paid.load(Ordering::Relaxed), watched)
}
