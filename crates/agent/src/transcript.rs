//! The speech of a video as a person edits it: words and pauses in the order they are heard, and
//! the cuts that take them out.

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use editor_core::{FrameRate, MediaId, Operation, Project, VideoId};

use crate::cut::{Heard, Source, cut, silence_cut, without_jumps, word_cut, word_id};

/// A new phrase starts after a gap this long.
const PHRASE_GAP_MICROS: i64 = 600_000;
const PHRASE_WORDS: usize = 14;
const PHRASE_ENDS: [char; 4] = ['.', '?', '!', '…'];

/// What this computer recognised in one source file.
pub struct Spoken {
    pub heard: Heard,
    /// The words of `heard`, in the same order.
    pub texts: Vec<String>,
    /// Numbers of the filler words and of the words of earlier takes.
    pub fillers: Vec<usize>,
    pub repeats: Vec<usize>,
}

/// One word where the video says it.
#[derive(Clone, Debug, PartialEq)]
pub struct SaidWord {
    pub id: String,
    pub text: String,
    /// Frames of the video.
    pub start: i64,
    pub end: i64,
    pub is_filler: bool,
    pub is_repeat: bool,
}

/// The words of the video in the order they are heard.
pub fn said_words(
    project: &Project,
    video_id: VideoId,
    spoken: &HashMap<MediaId, Spoken>,
) -> Result<Vec<SaidWord>> {
    let video = project.video(video_id).context("the video is gone")?;
    let mut words = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let Some(said) = spoken.get(&clip.media_id) else {
            continue;
        };
        if clip.is_frozen || clip.is_muted {
            continue;
        }
        let source = Source::of(project, clip, video.frame_rate)?;
        for (index, (&(from, to), text)) in said.heard.words.iter().zip(&said.texts).enumerate() {
            let Some((start, end)) = source.spot(from, to) else {
                continue;
            };
            words.push(SaidWord {
                id: word_id(clip.media_id, index),
                text: text.clone(),
                start: placed.start + start,
                end: placed.start + end,
                is_filler: said.fillers.contains(&index),
                is_repeat: said.repeats.contains(&index),
            });
        }
    }

    Ok(words)
}

/// The number of the first word of each phrase.
pub fn phrase_starts(words: &[SaidWord], rate: FrameRate) -> Vec<usize> {
    let gap = rate.micros_to_frames(PHRASE_GAP_MICROS);
    let mut starts = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let begins = index.checked_sub(1).is_none_or(|before| {
            let before = &words[before];
            word.start - before.end >= gap
                || before.text.ends_with(PHRASE_ENDS)
                || index - starts.last().copied().unwrap_or(0) >= PHRASE_WORDS
        });
        if begins {
            starts.push(index);
        }
    }

    starts
}

/// Cuts exactly the chosen words, where the video says them. The same source used twice keeps its
/// other copy.
pub fn cut_said(
    project: &Project,
    video_id: VideoId,
    spoken: &HashMap<MediaId, Spoken>,
    chosen: &[SaidWord],
) -> Result<Operation> {
    let video = project.video(video_id).context("the video is gone")?;
    let ids: Vec<String> = chosen.iter().map(|word| word.id.clone()).collect();
    let (operation, _) = word_cut(project, video_id, &heard_of(spoken), &ids)?;
    let Operation::CutRanges { mut ranges, .. } = operation else {
        anyhow::bail!("not a cut");
    };
    ranges.retain(|&(from, to)| chosen.iter().any(|word| from < word.end && word.start < to));
    ensure!(!ranges.is_empty(), "these words are too short to cut");

    cut(video, ranges)
}

/// What can be removed at once, as frame ranges of the video.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Waste {
    pub pauses: Vec<(i64, i64)>,
    pub fillers: Vec<(i64, i64)>,
    pub repeats: Vec<(i64, i64)>,
    /// All of them as one cut: what two kinds would leave between them goes too.
    pub all: Vec<(i64, i64)>,
}

/// The pauses of `spoken`, leaving `keep_micros` at each side, filler words and earlier takes. The
/// pauses of `spoken` hold the wanted length already.
pub fn waste(
    project: &Project,
    video_id: VideoId,
    spoken: &HashMap<MediaId, Spoken>,
    words: &[SaidWord],
    keep_micros: i64,
) -> Waste {
    let ranges = |operation: Result<Operation>| match operation {
        Ok(Operation::CutRanges { ranges, .. }) => ranges,
        _ => Vec::new(),
    };
    let heard = heard_of(spoken);
    let pauses = silence_cut(project, video_id, &heard, keep_micros);
    let of = |is_waste: fn(&SaidWord) -> bool| {
        let chosen: Vec<SaidWord> = words
            .iter()
            .filter(|word| is_waste(word))
            .cloned()
            .collect();
        ranges(cut_said(project, video_id, spoken, &chosen))
    };

    let pauses = ranges(pauses.map(|(operation, _)| operation));
    let fillers = of(|word| word.is_filler);
    let repeats = of(|word| word.is_repeat);
    let words_cut = [fillers.as_slice(), &repeats].concat();
    let all = project
        .video(video_id)
        .and_then(|video| without_jumps(project, video, &heard, pauses.clone(), &words_cut).ok())
        .unwrap_or_else(|| merged([pauses.as_slice(), &words_cut].concat()));

    Waste {
        pauses,
        fillers,
        repeats,
        all,
    }
}

/// One operation for all of the ranges, or `None` when there are none or they are the whole video.
pub fn cut_waste(
    project: &Project,
    video_id: VideoId,
    ranges: Vec<(i64, i64)>,
) -> Option<Operation> {
    if ranges.is_empty() {
        return None;
    }
    cut(project.video(video_id)?, merged(ranges)).ok()
}

/// The ranges sorted, with those that touch joined, so that their lengths add up.
pub fn merged(mut ranges: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    ranges.sort_unstable();
    let mut joined: Vec<(i64, i64)> = Vec::new();
    for (from, to) in ranges {
        match joined.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => joined.push((from, to)),
        }
    }

    joined
}

fn heard_of(spoken: &HashMap<MediaId, Spoken>) -> HashMap<MediaId, Heard> {
    spoken
        .iter()
        .map(|(&media_id, said)| (media_id, said.heard.clone()))
        .collect()
}
