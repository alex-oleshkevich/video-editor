//! Looking at source files for the agent: frames, measurements, search and paid watching.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use anyhow::{Context as _, Result};
use editor_agent::{
    ApiError, ChatRequest, Confirmation, Halt, MAX_WATCHED_SCENES, Model, PaidRequest, SceneNote,
    Searchable, Submission, Thoroughness, Work, Yes, in_background, load_notes, notes_from_reply,
    off_runtime, read_key, save_notes, search, watch_messages,
};
use editor_core::{
    Clip, FrameRate, Media, MediaId, MediaKind, Project, Video, VideoId, media_path,
};
use editor_media::{Analysis, PictureMeasures, Scene, analyze, thumbnails};
use serde_json::{Value, json};

use crate::account;
use crate::assistant::{Problem, png, problem};
use crate::settings;

const FRAME_HEIGHT: u32 = 384;
const MAX_LISTED_SCENES: usize = 50;
const MAX_OFFERED_MEDIA: usize = 8;
const NOTE_TOKENS: u64 = 100;
// The watching models always reason, and that counts against the answer limit.
const NOTE_REASONING_TOKENS: u64 = 2000;
const MAX_NOTED_CLIPS: usize = 40;
const MAX_CLIP_NOTES: usize = 12;
const DARK_BRIGHTNESS_PERCENT: f32 = 18.0;
// Under this share of the sharpest scene of its file, a shot looks soft.
const SOFT_SHARE: f32 = 0.5;
const SILENT_MICROS: i64 = 1_500_000;
const QUIET_SOURCE_LUFS: f32 = -30.0;
const UNEVEN_SOURCE_LU: f32 = 6.0;
const LONG_STILL_MICROS: i64 = 8_000_000;
// How close the measures of two files have to be for one to look like a copy of the other.
const SAME_BRIGHTNESS: f32 = 2.0;
const SAME_CONTRAST: f32 = 3.0;
const SAME_WARMTH: f32 = 2.0;
const SAME_COLOR: u32 = 40;
const MICROS_PER_MILLISECOND: i64 = 1000;
// A scene this many stops under the ones beside it looks wrong.
const DARK_STOPS: f32 = -0.7;
// A shorter shot over a join reads as a glitch.
const MIN_COVER_MICROS: i64 = 1_500_000;
const MAX_COVER_SHOTS: usize = 8;
const SHOTS_TO_FILM: &str = "\nAsked what is missing or what to film: compare the video with \
    what the person says it is for, and name at most three new shots to film: what, how many \
    seconds, why. What a file of the project already shows is not to be filmed.";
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

/// What the finished analysis says is wrong with the clips on the main track. It reads the disk:
/// not for the UI thread.
pub fn clip_notes(folder: &Path, project: &Project, video_id: VideoId) -> String {
    let Some(video) = project.video(video_id) else {
        return String::new();
    };
    let mut analyses = BTreeMap::new();
    let mut shown: Vec<(MediaId, Range<i64>, i64, Option<PictureMeasures>)> = Vec::new();
    let mut notes = Vec::new();
    let mut unread = BTreeSet::new();
    let mut loudness: Option<(f32, f32)> = None;
    let mut still: Option<Still> = None;
    for placed in video.placed_clips().take(MAX_NOTED_CLIPS) {
        let clip = placed.clip;
        let at = video.frame_rate.frames_to_micros(placed.start) / MICROS_PER_MILLISECOND;
        // A split that changes nothing on screen does not end a still stretch.
        let goes_on = still.as_ref().is_some_and(|still| still.goes_on(clip));
        if !goes_on {
            notes.extend(still.take().and_then(Still::note));
        }
        let stretch = still.get_or_insert_with(|| Still::from(at, clip));
        stretch.take_in(clip, video.frame_rate, project);
        let Some(analysis) = analyses
            .entry(clip.media_id)
            .or_insert_with(|| Analysis::load(folder, clip.media_id))
        else {
            // A photo is never analysed.
            if project
                .media(clip.media_id)
                .is_some_and(|media| media.kind != MediaKind::Image)
            {
                unread.insert(clip.media_id);
            }
            continue;
        };
        let source_at = |frame| clip.source_ticks_at(frame, video.frame_rate, analysis.time_base);
        let source = source_at(0)..source_at(clip.duration);
        let middle = source_at(clip.duration / 2);
        let scene = analysis
            .scenes
            .iter()
            .find(|scene| scene.span.start <= middle && middle < scene.span.end)
            .or(analysis.scenes.first());
        let picture = scene.and_then(|scene| scene.picture.clone());
        let mut flags = Vec::new();
        if let Some(picture) = &picture {
            if picture.brightness_percent < DARK_BRIGHTNESS_PERCENT {
                flags.push(format!(
                    "dark, brightness {:.0}%",
                    picture.brightness_percent
                ));
            }
            if picture.shake_percent > SHAKY_PERCENT {
                flags.push("shaky".into());
            }
            let sharpest = analysis
                .scenes
                .iter()
                .filter_map(|scene| scene.picture.as_ref())
                .fold(0.0, |most, picture| picture.sharpness_percent.max(most));
            if picture.sharpness_percent < sharpest * SOFT_SHARE {
                flags.push("softer than the rest of its file".into());
            }
        }

        let silent: i64 = analysis
            .quiet
            .iter()
            .map(|quiet| (quiet.end.min(source.end) - quiet.start.max(source.start)).max(0))
            .sum();
        let silent = analysis.time_base.ticks_to_micros(silent);
        if silent >= SILENT_MICROS {
            flags.push(format!("{} ms of silence", silent / MICROS_PER_MILLISECOND));
        }
        if let Some(lufs) = scene
            .and_then(|scene| scene.sound.as_ref())
            .and_then(|sound| sound.loudness_lufs)
        {
            let (low, high) = loudness.unwrap_or((lufs, lufs));
            loudness = Some((low.min(lufs), high.max(lufs)));
        }

        let repeated = shown.iter().find(|(media_id, range, _, other)| {
            if *media_id == clip.media_id {
                range.start < source.end && source.start < range.end
            } else {
                picture
                    .as_ref()
                    .zip(other.as_ref())
                    .is_some_and(|(ours, theirs)| looks_alike(ours, theirs))
            }
        });
        if let Some((_, _, earlier, _)) = repeated {
            flags.push(format!("may repeat the shot at {earlier} ms"));
        }
        shown.push((clip.media_id, source, at, picture));

        if !flags.is_empty() && notes.len() < MAX_CLIP_NOTES {
            notes.push(format!("{at} ms: {}", flags.join(", ")));
        }
    }

    notes.extend(still.and_then(Still::note));
    if let Some((low, high)) = loudness {
        if low < QUIET_SOURCE_LUFS {
            notes.push(format!(
                "the source sound is quiet, {low:.0} to {high:.0} LUFS; a platform export evens \
                 the whole mix to -14"
            ));
        }
        if high - low > UNEVEN_SOURCE_LU {
            notes.push(format!(
                "clip loudness differs by {:.0} LU; even it with set_audio",
                high - low
            ));
        }
    }
    if !unread.is_empty() {
        notes.push(format!("{} files are not analysed yet", unread.len()));
    }

    let analysed = if notes.is_empty() {
        String::new()
    } else {
        format!(
            "\nSource analysis of the clips, before edits and mixing: {}",
            notes.join("; ")
        )
    };

    analysed + &join_notes(folder, project, video) + SHOTS_TO_FILM
}

/// Where the video jumps, and what of the other files can cover it.
fn join_notes(folder: &Path, project: &Project, video: &Video) -> String {
    let joins: Vec<String> = project
        .joins(video)
        .into_iter()
        .take(MAX_CLIP_NOTES)
        .map(|frame| {
            let micros = video.frame_rate.frames_to_micros(frame);
            format!("{} ms", micros / MICROS_PER_MILLISECOND)
        })
        .collect();
    if joins.is_empty() {
        return String::new();
    }
    let shots = cover_shots(folder, project, video);
    let shots = if shots.is_empty() {
        "none".into()
    } else {
        shots.join(", ")
    };

    format!(
        "\nJumps where something was cut out of one take: {}. Free shots of the other files \
         that are sharp and light: {shots}. add_overlay of such a media_id over a jump fills the frame and is silent. \
         Cover a jump only when asked or when you edit a talk: 1.5 to 3 s of such a shot around \
         it, not where the take shows something the viewer must see, never one shot twice while \
         there is another, and say each cover's reason in your reply.",
        joins.join(", ")
    )
}

/// Parts of the files that are not the take itself and that nothing on the timeline shows yet.
fn cover_shots(folder: &Path, project: &Project, video: &Video) -> Vec<String> {
    let take: BTreeSet<MediaId> = project
        .joins(video)
        .into_iter()
        .filter_map(|join| {
            let placed = video.placed_clips().find(|placed| placed.start == join)?;
            Some(placed.clip.media_id)
        })
        .collect();
    let shown = |media: &Media| -> Vec<Range<i64>> {
        let ticks = |frames| {
            media
                .time_base
                .ticks_of_frames(frames, video.frame_rate, 100)
        };
        let clips = video
            .clips
            .iter()
            .filter(|clip| clip.media_id == media.media_id)
            .map(|clip| {
                let end = clip.source_ticks_at(clip.duration, video.frame_rate, media.time_base);
                clip.source_start..end
            });
        let overlays = video
            .overlays
            .iter()
            .filter(|overlay| overlay.media_id == media.media_id)
            .map(|overlay| overlay.source_start..overlay.source_start + ticks(overlay.duration));
        clips.chain(overlays).collect()
    };

    let mut shots = Vec::new();
    for media in project
        .listed_media()
        .filter(|media| media.is_footage() && !take.contains(&media.media_id))
    {
        let used = shown(media);
        if media.kind == MediaKind::Image && used.is_empty() {
            shots.push(format!("{} (picture)", media.media_id));
        }
        if media.kind != MediaKind::Video {
            continue;
        }
        let Some(analysis) = Analysis::load(folder, media.media_id) else {
            continue;
        };
        let sharpest = analysis
            .scenes
            .iter()
            .filter_map(|scene| scene.picture.as_ref())
            .fold(0.0, |most, picture| picture.sharpness_percent.max(most));
        let good = analysis.scenes.iter().filter(|scene| {
            scene.picture.as_ref().is_some_and(|picture| {
                picture.brightness_percent >= DARK_BRIGHTNESS_PERCENT
                    && picture.sharpness_percent >= sharpest * SOFT_SHARE
                    && picture.shake_percent <= SHAKY_PERCENT
            })
        });
        for scene in good {
            let free = free_parts(scene.span.start..scene.span.end, &used);
            for part in free {
                let micros = |ticks| analysis.time_base.ticks_to_micros(ticks);
                if micros(part.end - part.start) >= MIN_COVER_MICROS {
                    shots.push(format!(
                        "{} from {} to {} ms",
                        media.media_id,
                        micros(part.start) / MICROS_PER_MILLISECOND,
                        micros(part.end) / MICROS_PER_MILLISECOND
                    ));
                }
            }
        }
    }
    shots.truncate(MAX_COVER_SHOTS);

    shots
}

/// What of `span` none of `used` overlaps.
fn free_parts(span: Range<i64>, used: &[Range<i64>]) -> Vec<Range<i64>> {
    let mut free = vec![span];
    for taken in used {
        free = free
            .into_iter()
            .flat_map(|part| {
                [
                    part.start..part.end.min(taken.start),
                    part.start.max(taken.end)..part.end,
                ]
            })
            .filter(|part| !part.is_empty())
            .collect();
    }

    free
}

/// Clips that follow each other and show one unchanging framing of one file.
struct Still<'a> {
    at_ms: i64,
    micros: i64,
    /// Where the source of a clip that only continues this one starts, in ticks.
    next_source: i64,
    last: &'a Clip,
}

impl<'a> Still<'a> {
    fn from(at_ms: i64, clip: &'a Clip) -> Self {
        Self {
            at_ms,
            micros: 0,
            next_source: 0,
            last: clip,
        }
    }

    fn goes_on(&self, clip: &Clip) -> bool {
        self.last.media_id == clip.media_id
            && self.last.placement == clip.placement
            && self.last.camera.is_none()
            && clip.camera.is_none()
            && self.next_source == clip.source_start
    }

    fn take_in(&mut self, clip: &'a Clip, rate: FrameRate, project: &Project) {
        self.micros += rate.frames_to_micros(clip.duration);
        self.next_source = project.media(clip.media_id).map_or(0, |media| {
            clip.source_ticks_at(clip.duration, rate, media.time_base)
        });
        self.last = clip;
    }

    fn note(self) -> Option<String> {
        (self.micros > LONG_STILL_MICROS && self.last.camera.is_none()).then(|| {
            format!(
                "{} ms: the picture does not change for {} s; make it change every 5-8 s: split at \
                 sentence starts and alternate the scale (set_placement, copy_clip_settings), or \
                 add a camera push",
                self.at_ms,
                self.micros / 1_000_000
            )
        })
    }
}

fn looks_alike(ours: &PictureMeasures, theirs: &PictureMeasures) -> bool {
    let close = |a: f32, b: f32, limit: f32| (a - b).abs() <= limit;
    let channels = |color: &String| {
        let value = color
            .strip_prefix('#')
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())?;
        Some([value >> 16 & 255, value >> 8 & 255, value & 255])
    };
    // Every main color of one has a near one in the other.
    let covered = |from: &[String], by: &[String]| {
        from.iter().filter_map(channels).all(|color| {
            by.iter().filter_map(channels).any(|other| {
                (0..3).map(|at| color[at].abs_diff(other[at])).sum::<u32>() <= SAME_COLOR
            })
        })
    };

    close(
        ours.brightness_percent,
        theirs.brightness_percent,
        SAME_BRIGHTNESS,
    ) && close(
        ours.contrast_percent,
        theirs.contrast_percent,
        SAME_CONTRAST,
    ) && close(ours.warmth_percent, theirs.warmth_percent, SAME_WARMTH)
        && covered(&ours.main_colors, &theirs.main_colors)
        && covered(&theirs.main_colors, &ours.main_colors)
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
        .listed_media()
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
    thumbnails(
        &file(folder, media)?,
        positions,
        FRAME_HEIGHT,
        |index, picture| {
            frames[index] = png(picture.width, picture.height, picture.bgra)?;
            Ok(())
        },
    )?;

    Ok(frames)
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
#[derive(Clone)]
pub struct Offer {
    catalog_fetched_at: u64,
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
            catalog_fetched_at: self.catalog_fetched_at,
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
        catalog_fetched_at: catalog.fetched_at,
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
        max_output_tokens: NOTE_TOKENS * to_watch.spans.len() as u64 + NOTE_REASONING_TOKENS,
        is_watching: true,
        counted: None,
    }
}

/// What lets a watch be paid for.
pub struct WatchConsent {
    /// The person pressed the price.
    pub is_confirmed: bool,
    /// Their last yes, for "advice only".
    pub yes: Option<Yes>,
    /// The switch when the message was sent.
    pub questions_off: Option<u64>,
}

/// `is_confirmed` only for a click of the person on the offered price. Without it `Problem::Ask`
/// says to ask them. Returns what was paid, also when the run stopped halfway.
pub async fn watch(
    offer: Arc<Offer>,
    folder: std::path::PathBuf,
    project_id: String,
    task_id: String,
    submission: Submission,
    consent: WatchConsent,
) -> (i64, Result<(), Problem>) {
    let paid = Arc::new(AtomicI64::new(0));
    let total = paid.clone();
    let watched = in_background(async move {
        let (client, ledger) = off_runtime(|| {
            let key = read_key()
                .map_err(|_| Problem::NoKeychain)?
                .ok_or(Problem::NoKey)?;
            let client = account::client(Some(key)).map_err(|_| Problem::Network)?;
            let ledger = account::ledger().map_err(|_| Problem::NoBudget)?;
            Ok::<_, Problem>((client, ledger))
        })?;
        // "Advice only" spends nothing without the person, also when turned on meanwhile.
        let is_held = || settings::advice().refuses(consent.yes);
        let ask = |estimate_micro_dollars| Problem::Ask {
            task_id: task_id.clone(),
            estimate_micro_dollars,
        };
        for (index, to_watch) in offer.media.iter().enumerate() {
            // A retry after a part was paid does not pay for that part again.
            if off_runtime(|| load_notes(&folder, to_watch.media_id)).is_some() {
                continue;
            }
            // The ledger asks about one call, and the person is asked about all that is left.
            // Like the ledger: the threshold is for the listed price, the yes for the most.
            let (left, listed) = off_runtime(|| {
                offer.media[index..]
                    .iter()
                    .filter(|to_watch| load_notes(&folder, to_watch.media_id).is_none())
                    .map(|to_watch| {
                        let call = request(to_watch);
                        let usage = call.usage();
                        let most = offer.model.estimate(usage).unwrap_or_default();
                        (most, offer.model.price_of(usage).unwrap_or_default())
                    })
                    .fold((0_i64, 0_i64), |(most, listed), (more, more_listed)| {
                        (
                            most.saturating_add(more),
                            listed.saturating_add(more_listed),
                        )
                    })
            });
            let asked_of_all = |problem| match problem {
                Problem::Ask { .. } => ask(left),
                other => other,
            };
            if !consent.is_confirmed && !settings::is_unasked(consent.questions_off) {
                let limits = off_runtime(|| ledger.limits()).map_err(|_| Problem::NoBudget)?;
                if let Some(threshold) = limits.confirm_above
                    && listed > threshold
                {
                    return Err(ask(left));
                }
            }
            let request = request(to_watch);
            let price = offer.model.estimate(request.usage());
            if is_held() {
                return Err(ask(left));
            }
            let sent = consent.questions_off;
            let mut yes = if settings::is_unasked(sent) {
                Some(Confirmation::questions_turned_off(&task_id, move || {
                    settings::is_unasked(sent)
                }))
            } else {
                price
                    .filter(|_| consent.is_confirmed)
                    .map(|price| Confirmation::given_by_the_person(&task_id, price))
            };
            let reserved = ledger
                .after_sounds(|| {
                    ledger.reserve_for(&task_id, &project_id, &offer.model, request, yes.as_mut())
                })
                .await
                .map_err(|error| asked_of_all(problem(Halt::Budget(error, None))))?;
            // The switch can be turned on while the reservation waits for the budget file.
            if is_held() {
                reserved.release();
                return Err(ask(left));
            }
            let estimate = reserved.estimate_micro_dollars();
            let yes = consent.yes;
            let checked = reserved
                .checked(submission.clone(), offer.catalog_fetched_at)
                .only_while(move || !settings::advice().refuses(yes));
            let reply = client
                .chat(checked, |_| {})
                .await
                .map_err(|error| match error {
                    ApiError::Barred => ask(left),
                    error => asked_of_all(problem(error.into())),
                })?;
            let cost = reply.cost_micro_dollars.unwrap_or(estimate);
            total.fetch_add(cost, Ordering::Relaxed);

            let notes: Vec<SceneNote> =
                notes_from_reply(&reply.text, &to_watch.spans).ok_or(Problem::Model)?;
            if let Err(error) = off_runtime(|| save_notes(&folder, to_watch.media_id, &notes)) {
                tracing::warn!(%error, "cannot keep what was seen");
                return Err(Problem::Model);
            }
        }

        Ok(())
    });
    let watched = watched.await.unwrap_or(Err(Problem::Model));

    (paid.load(Ordering::Relaxed), watched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::{Clip, TimeBase};
    use editor_media::Span;

    #[test]
    fn notes_name_a_dark_shot_and_a_copy_of_a_shot() {
        // GIVEN two files that look the same and one that is nearly black
        let folder = std::env::temp_dir().join(format!("clip-notes-{}", MediaId::new()));
        let mut project = Project::new("Notes");
        for brightness_percent in [50.0, 5.0, 50.5] {
            let media_id = MediaId::new();
            let time_base = TimeBase {
                numerator: 1,
                denominator: 1_000,
            };
            let analysis = Analysis {
                version: 1,
                time_base,
                duration: 2_000,
                scenes: vec![Scene {
                    span: Span {
                        start: 0,
                        end: 2_000,
                    },
                    picture: Some(PictureMeasures {
                        brightness_percent,
                        contrast_percent: 50.0,
                        warmth_percent: 8.0,
                        main_colors: vec!["#d4d4d9".into()],
                        shake_percent: 0.0,
                        sharpness_percent: 1.0,
                    }),
                    sound: None,
                }],
                quiet: Vec::new(),
                beats: None,
                transcript: None,
            };
            analysis.save(&folder, media_id).unwrap();
            project.videos[0].clips.push(Clip::new(media_id, 0, 60));
        }

        // WHEN the agent reads the notes
        let notes = clip_notes(&folder, &project, project.videos[0].video_id);
        std::fs::remove_dir_all(&folder).unwrap();

        // THEN the dark shot and the copy are named with their times
        assert!(notes.contains("2000 ms: dark"), "{notes}");
        assert!(
            notes.contains("4000 ms: may repeat the shot at 0 ms"),
            "{notes}"
        );
    }
}
