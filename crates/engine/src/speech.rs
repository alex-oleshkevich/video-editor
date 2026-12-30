use std::ops::Range;
use std::path::Path;

use editor_core::{MediaId, Project, Video, VideoId, parts};
use editor_media::{Analysis, Span};

/// A gap between words this long is a pause.
const PAUSE_MICROS: i64 = 300_000;

/// What is said and where it is quiet, in frames of one video.
#[derive(Default)]
pub struct Speech {
    pub words: Vec<Range<i64>>,
    pub pauses: Vec<Range<i64>>,
    /// Between the last word of a sentence and the next word.
    pub sentences: Vec<i64>,
}

/// From the captions and the stored analysis of the clips. It reads the disk.
pub fn speech(folder: &Path, project: &Project, video: &Video) -> Speech {
    timeline_speech(folder, project, video, false).0
}

/// First known word and first clip with sound whose speech is unknown, in timeline frames.
pub fn opening_speech(
    folder: &Path,
    project: &Project,
    video: &Video,
) -> (Option<i64>, Option<i64>) {
    let (speech, unknown) = timeline_speech(folder, project, video, true);
    (speech.words.iter().map(|word| word.start).min(), unknown)
}

fn timeline_speech(
    folder: &Path,
    project: &Project,
    video: &Video,
    check_audible: bool,
) -> (Speech, Option<i64>) {
    let mut speech = Speech::default();
    let mut unknown = None;
    let mut sentence_ends = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let Some(media) = project.media(clip.media_id) else {
            continue;
        };
        if clip.is_frozen
            || clip.is_muted
            || (check_audible && (!media.has_audio || !video.is_clip_audible(clip)))
        {
            continue;
        }
        let analysis = Analysis::load(folder, media.media_id);
        if check_audible
            && analysis
                .as_ref()
                .and_then(|analysis| analysis.transcript.as_ref())
                .is_none()
        {
            unknown.get_or_insert(placed.start);
        }
        let Some(analysis) = analysis else {
            continue;
        };

        let first = media.time_base.ticks_to_micros(clip.source_start);
        let frame = |tick| {
            let micros = analysis.time_base.ticks_to_micros(tick) - first;
            let shown = micros * 100 / i64::from(clip.speed_percent.max(1));
            video
                .frame_rate
                .nearest_frame(shown)
                .clamp(0, clip.duration)
        };
        let on_timeline = |start, end| {
            let (start, end) = (frame(start), frame(end));
            (start < end).then(|| placed.start + start..placed.start + end)
        };
        let words = analysis.transcript.iter().flat_map(|said| &said.words);
        for word in words {
            let Some(span) = on_timeline(word.start, word.end) else {
                continue;
            };
            if word.text.ends_with(['.', '!', '?', '…']) {
                sentence_ends.push(span.end);
            }
            speech.words.push(span);
        }
        speech.pauses.extend(
            analysis
                .quiet
                .iter()
                .filter_map(|&Span { start, end }| on_timeline(start, end)),
        );
    }

    if check_audible {
        return (speech, unknown);
    }

    for caption in &video.captions {
        if caption.words.is_empty() {
            speech
                .words
                .push(caption.start..caption.start + caption.duration);
        }
        speech.words.extend(caption.words.iter().map(|word| {
            let start = caption.start + word.start;
            start..start + word.duration
        }));
    }
    speech.words.sort_by_key(|word| word.start);
    for end in sentence_ends {
        let next = speech.words.partition_point(|word| word.start < end);
        if let Some(next) = speech.words.get(next) {
            speech.sentences.push((end + next.start) / 2);
        }
    }

    let pause = video.frame_rate.micros_to_frames(PAUSE_MICROS);
    let mut said_until = None;
    for word in &speech.words {
        if let Some(end) = said_until.filter(|&end| word.start - end >= pause) {
            speech.pauses.push(end..word.start);
        }
        said_until = Some(word.end.max(said_until.unwrap_or(0)));
    }

    (speech, unknown)
}

/// What the cuts between the parts of a long video follow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartsCut {
    AtPauses,
    BetweenClips,
    #[default]
    ByTime,
}

#[derive(Default)]
pub struct VideoParts {
    pub frames: Vec<Range<i64>>,
    pub cut: PartsCut,
    /// Media of clips with sound whose pauses are not known: not analysed yet, or not at all.
    pub unheard: Vec<MediaId>,
}

/// The parts of a video longer than `max_seconds`, cut at pauses where they are known.
pub fn video_parts(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    max_seconds: u32,
) -> VideoParts {
    let Some(video) = project.video(video_id) else {
        return VideoParts::default();
    };
    let speech = speech(folder, project, video);
    let boundaries: Vec<i64> = video.placed_clips().map(|placed| placed.start).collect();
    let frames = parts(
        video.duration(),
        longest_part(video, max_seconds),
        &speech.words,
        &speech.sentences,
        &speech.pauses,
        &boundaries,
    );

    let cuts: Vec<i64> = frames.iter().skip(1).map(|part| part.start).collect();
    let is_quiet = |cut: &i64| {
        if speech.sentences.contains(cut) {
            return true;
        }
        let mut pauses = speech.pauses.iter();
        pauses.any(|pause| pause.start <= *cut && *cut <= pause.end)
    };
    let cut = if cuts.iter().all(is_quiet) {
        PartsCut::AtPauses
    } else if cuts
        .iter()
        .all(|cut| is_quiet(cut) || boundaries.contains(cut))
    {
        PartsCut::BetweenClips
    } else {
        PartsCut::ByTime
    };
    let mut unheard: Vec<MediaId> = video
        .placed_clips()
        .filter(|placed| !placed.clip.is_muted && !placed.clip.is_frozen)
        .filter_map(|placed| project.media(placed.clip.media_id))
        .filter(|media| media.has_audio && Analysis::load(folder, media.media_id).is_none())
        .map(|media| media.media_id)
        .collect();
    unheard.dedup();

    VideoParts {
        frames,
        cut,
        unheard,
    }
}

/// Parts of the longest length, whatever is said at the cuts.
pub fn timed_parts(video: &Video, max_seconds: u32) -> Vec<Range<i64>> {
    parts(
        video.duration(),
        longest_part(video, max_seconds),
        &[],
        &[],
        &[],
        &[],
    )
}

fn longest_part(video: &Video, max_seconds: u32) -> i64 {
    video
        .frame_rate
        .micros_to_frames(i64::from(max_seconds) * 1_000_000)
}
