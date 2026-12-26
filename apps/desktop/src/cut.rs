use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use editor_agent::{
    CUT_MARGIN_MICROS, CutRequest, CutToBeat, Heard, beat_cut, describe_transcript, silence_cut,
    word_cut,
};
use editor_core::{MediaId, Operation, Project, VideoId};
use editor_media::{Analysis, Span, fillers, pauses, repeats};

use crate::see;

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
            let heard = heard(folder, clip.media_id, min_micros)?;
            Some((clip.media_id, heard))
        })
        .collect();

    match request {
        CutRequest::Silence(_) => silence_cut(project, video_id, &heard),
        CutRequest::Words(words) => word_cut(project, video_id, &heard, &words.word_ids),
        CutRequest::Beat(beat) => {
            let beats = beats(folder, project, video_id, beat)?;
            beat_cut(project, video_id, &beats, beat, &heard)
        }
    }
}

/// Beat times of the music, in microseconds of its source.
fn beats(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    request: &CutToBeat,
) -> Result<Vec<i64>> {
    let video = project.video(video_id).context("the video is gone")?;
    let media = video
        .music
        .iter()
        .find(|music| music.music_id == request.music_id)
        .and_then(|music| project.media(music.media_id))
        .context("the video has no such music")?;
    let analysis = see::analysis(folder, media)?;
    let beats = analysis.beats.context("this music has no beat to cut to")?;

    Ok(beats
        .beats
        .iter()
        .map(|&tick| analysis.time_base.ticks_to_micros(tick))
        .collect())
}

/// `None` when the speech of the media was not recognised.
fn heard(folder: &Path, media_id: MediaId, min_micros: i64) -> Option<Heard> {
    let analysis = Analysis::load(folder, media_id)?;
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
        CUT_MARGIN_MICROS,
    );

    Some(Heard {
        words: transcript
            .words
            .iter()
            .map(|word| span(word.start, word.end))
            .collect(),
        pauses: quiet
            .iter()
            .map(|pause| span(pause.start, pause.end))
            .collect(),
        duration: time_base.ticks_to_micros(analysis.duration),
    })
}

/// The answer to `get_transcript`, or `None` when the speech of the media was not recognised.
pub fn transcript(folder: &Path, media_id: MediaId) -> Option<String> {
    let analysis = Analysis::load(folder, media_id)?;
    let transcript = analysis.transcript.as_ref()?;
    let millis = |tick| analysis.time_base.ticks_to_micros(tick) / 1000;
    let words: Vec<(i64, i64, &str)> = transcript
        .words
        .iter()
        .map(|word| (millis(word.start), millis(word.end), word.text.as_str()))
        .collect();
    let places = |spans: Vec<Span>| -> Vec<usize> {
        transcript
            .words
            .iter()
            .enumerate()
            .filter(|(_, word)| {
                spans
                    .iter()
                    .any(|span| (span.start..span.end).contains(&word.start))
            })
            .map(|(index, _)| index)
            .collect()
    };

    Some(describe_transcript(
        media_id,
        &transcript.language,
        &words,
        &places(fillers(&transcript.words, analysis.time_base)),
        &places(repeats(&transcript.words)),
    ))
}
