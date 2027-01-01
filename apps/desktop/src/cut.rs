use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use anyhow::{Context, Result};
use editor_agent::{
    AlreadyOnBeat, CUT_MARGIN_MICROS, CutRequest, Heard, Spoken, beat_cut, describe_transcript,
    silence_cut, sounded, word_cut,
};
use editor_core::{MediaId, MusicId, Operation, Project, VideoId, media_path};
use editor_media::{Analysis, Span, Word, fillers, pauses, quiet_level, repeats};

use crate::see;

/// The sound of each source file read so far, with the time the file was changed.
type Sounds = HashMap<PathBuf, (SystemTime, Arc<Sound>)>;

struct Sound {
    levels: Vec<f32>,
    quiet_db: f32,
}

pub fn scenes(folder: &Path, project: &Project, video_id: VideoId) -> Result<Option<Operation>> {
    let video = project.video(video_id).context("the video is gone")?;
    let mut operations = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let Some(media) = project.media(clip.media_id) else {
            continue;
        };
        if clip.is_frozen || media.kind != editor_core::MediaKind::Video {
            continue;
        }
        let analysis = see::analysis(folder, media)?;
        let transcript = analysis.transcript.as_ref();
        if media.has_audio && !clip.is_muted && transcript.is_none() {
            continue;
        }
        let source_start = media.time_base.ticks_to_micros(clip.source_start);
        let mut cuts: Vec<_> = analysis
            .scenes
            .iter()
            .filter_map(|scene| {
                let micros = analysis.time_base.ticks_to_micros(scene.span.start) - source_start;
                let at = video
                    .frame_rate
                    .nearest_frame(micros.saturating_mul(100) / i64::from(clip.speed_percent));
                if !(1..clip.duration).contains(&at) {
                    return None;
                }
                let source = clip.source_ticks_at(at, video.frame_rate, media.time_base);
                let source = analysis
                    .time_base
                    .micros_to_ticks(media.time_base.ticks_to_micros(source));
                let through_word = transcript.is_some_and(|transcript| {
                    transcript
                        .words
                        .iter()
                        .any(|word| word.start < source && source < word.end)
                });
                (!through_word && !inside_caption_word(video, placed.start + at)).then_some(at)
            })
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        operations.extend(cuts.into_iter().rev().map(|at| Operation::SplitClip {
            video_id,
            clip_id: clip.clip_id,
            at,
        }));
    }
    Ok((!operations.is_empty()).then_some(Operation::Batch { operations }))
}

fn inside_caption_word(video: &editor_core::Video, frame: i64) -> bool {
    video.captions.iter().any(|caption| {
        (caption.start..caption.start + caption.duration).contains(&frame)
            && (caption.words.is_empty() && frame > caption.start
                || caption.words.iter().any(|word| {
                    let start = caption.start + word.start;
                    start < frame && frame < start + word.duration
                }))
    })
}

pub fn timeline_beat_cut(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    music_id: MusicId,
    times: &[i64],
) -> Result<Option<Operation>> {
    let video = project.video(video_id).context("the video is gone")?;
    let heard: HashMap<_, _> = video
        .clips
        .iter()
        .filter_map(|clip| {
            heard(folder, project, clip.media_id, 0).map(|heard| (clip.media_id, heard))
        })
        .collect();
    let clip_ids: Vec<_> = video
        .clips
        .iter()
        .filter(|clip| {
            clip.is_muted
                || clip.is_frozen
                || heard.contains_key(&clip.media_id)
                || project
                    .media(clip.media_id)
                    .is_some_and(|media| !media.has_audio)
        })
        .map(|clip| clip.clip_id)
        .collect();
    // A clip whose speech is not known was not looked at.
    let is_every_clip = clip_ids.len() == video.clips.len();
    let request = editor_agent::CutToBeat { music_id, clip_ids };
    let (video_id, ranges) = match beat_cut(project, video_id, times, &request, &heard) {
        Ok((Operation::CutRanges { video_id, ranges }, _)) => (video_id, ranges),
        Err(error) if is_every_clip && error.is::<AlreadyOnBeat>() => return Err(error),
        _ => return Ok(None),
    };
    if ranges
        .iter()
        .any(|&(from, to)| inside_caption_word(video, from) || inside_caption_word(video, to))
    {
        return Ok(None);
    }
    Ok(Some(Operation::CutRanges { video_id, ranges }))
}

/// The operation of a cut tool, from the speech already recognised on this computer and the
/// beats of the music. It reads the disk and may decode the music.
pub fn prepare(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    request: &CutRequest,
) -> Result<(Operation, Option<String>)> {
    let video = project.video(video_id).context("the video is gone")?;
    let min_micros = match request {
        CutRequest::Silence(silence) => silence.min_ms.saturating_mul(1000),
        CutRequest::Words(_) | CutRequest::Beat(_) => 0,
    };
    let heard: HashMap<MediaId, Heard> = video
        .clips
        .iter()
        .filter_map(|clip| {
            let heard = heard(folder, project, clip.media_id, min_micros)?;
            Some((clip.media_id, heard))
        })
        .collect();

    match request {
        CutRequest::Silence(_) => silence_cut(project, video_id, &heard, CUT_MARGIN_MICROS),
        CutRequest::Words(words) => word_cut(project, video_id, &heard, &words.word_ids),
        CutRequest::Beat(beat) => {
            let beats = beats(folder, project, video_id, beat.music_id)?;
            beat_cut(project, video_id, &beats, beat, &heard)
        }
    }
}

/// Beat times of the music, in microseconds of its source.
pub fn beats(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    music_id: MusicId,
) -> Result<Vec<i64>> {
    let video = project.video(video_id).context("the video is gone")?;
    let media = video
        .music
        .iter()
        .find(|music| music.music_id == music_id)
        .and_then(|music| project.media(music.media_id))
        .context("the video has no such music: get_project lists the music")?;
    let analysis = see::analysis(folder, media)?;
    let beats = analysis
        .beats
        .context("this music has no beat to cut to: use other music")?;

    Ok(beats
        .beats
        .iter()
        .map(|&tick| analysis.time_base.ticks_to_micros(tick))
        .collect())
}

/// The speech of each source of the video that has a transcript, and whether a source with sound
/// has none yet. It reads the disk.
pub fn spoken(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    min_micros: i64,
    keep_micros: i64,
) -> (HashMap<MediaId, Spoken>, bool) {
    let mut spoken = HashMap::new();
    let mut is_missing = false;
    let clips = project
        .video(video_id)
        .map_or(&[][..], |video| &video.clips);
    for clip in clips {
        let media = project.media(clip.media_id);
        if spoken.contains_key(&clip.media_id) || !media.is_some_and(|media| media.has_audio) {
            continue;
        }
        let analysis = Analysis::load(folder, clip.media_id);
        let found = analysis.as_ref().and_then(|analysis| {
            let transcript = analysis.transcript.as_ref()?;
            let sound = sound(folder, project, clip.media_id);
            Some(Spoken {
                heard: heard_in(analysis, sound.as_deref(), min_micros, keep_micros)?,
                texts: transcript
                    .words
                    .iter()
                    .map(|word| word.text.clone())
                    .collect(),
                fillers: places(
                    &transcript.words,
                    &fillers(&transcript.words, analysis.time_base),
                ),
                repeats: places(&transcript.words, &repeats(&transcript.words)),
            })
        });
        match found {
            Some(found) => {
                spoken.insert(clip.media_id, found);
            }
            None => is_missing = true,
        }
    }

    (spoken, is_missing)
}

/// The numbers of the words that start inside one of the spans.
fn places(words: &[Word], spans: &[Span]) -> Vec<usize> {
    words
        .iter()
        .enumerate()
        .filter(|(_, word)| {
            spans
                .iter()
                .any(|span| (span.start..span.end).contains(&word.start))
        })
        .map(|(index, _)| index)
        .collect()
}

/// `None` when the speech of the media was not recognised.
fn heard(folder: &Path, project: &Project, media_id: MediaId, min_micros: i64) -> Option<Heard> {
    let analysis = Analysis::load(folder, media_id)?;
    let sound = sound(folder, project, media_id);
    heard_in(&analysis, sound.as_deref(), min_micros, CUT_MARGIN_MICROS)
}

/// The levels of a source and the level that is quiet for it. Reading them decodes the file, so
/// they are kept for as long as it does not change.
fn sound(folder: &Path, project: &Project, media_id: MediaId) -> Option<Arc<Sound>> {
    static SOUNDS: LazyLock<Mutex<Sounds>> = LazyLock::new(Mutex::default);

    let path = media_path(folder, &project.media(media_id)?.file)?;
    let modified = fs::metadata(&path).ok()?.modified().ok()?;
    let mut sounds = SOUNDS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, sound)) = sounds.get(&path).filter(|(at, _)| *at == modified) {
        return Some(sound.clone());
    }
    let levels = editor_media::levels(&path)
        .inspect_err(|error| tracing::warn!(%media_id, %error, "cannot read the sound levels"))
        .ok()?;
    let sound = Arc::new(Sound {
        quiet_db: quiet_level(&levels),
        levels,
    });
    sounds.insert(path, (modified, sound.clone()));

    Some(sound)
}

fn heard_in(
    analysis: &Analysis,
    sound: Option<&Sound>,
    min_micros: i64,
    keep_micros: i64,
) -> Option<Heard> {
    let transcript = analysis.transcript.as_ref()?;
    let time_base = analysis.time_base;
    let span = |start, end| {
        (
            time_base.ticks_to_micros(start),
            time_base.ticks_to_micros(end),
        )
    };
    let quiet = pauses(
        &analysis.quiet,
        &transcript.words,
        time_base,
        min_micros,
        keep_micros,
    );

    let words: Vec<(i64, i64)> = transcript
        .words
        .iter()
        .map(|word| span(word.start, word.end))
        .collect();

    Some(Heard {
        // The recognizer's times are rough: the sound shows where a word really starts and ends.
        words: sound.map_or_else(
            || words.clone(),
            |sound| sounded(&words, &sound.levels, sound.quiet_db),
        ),
        pauses: quiet
            .iter()
            .map(|pause| span(pause.start, pause.end))
            .collect(),
        duration: time_base.ticks_to_micros(analysis.duration),
    })
}

/// The answer to `get_transcript`, or `None` when the speech of the media was not recognised.
pub fn transcript(analysis: &Analysis, media_id: MediaId, range: Range<i64>) -> Option<String> {
    let transcript = analysis.transcript.as_ref()?;
    let millis = |tick| analysis.time_base.ticks_to_micros(tick) / 1000;
    let words: Vec<(i64, i64, &str)> = transcript
        .words
        .iter()
        .map(|word| (millis(word.start), millis(word.end), word.text.as_str()))
        .collect();
    Some(describe_transcript(
        media_id,
        &transcript.language,
        &words,
        &places(
            &transcript.words,
            &fillers(&transcript.words, analysis.time_base),
        ),
        &places(&transcript.words, &repeats(&transcript.words)),
        range,
    ))
}
