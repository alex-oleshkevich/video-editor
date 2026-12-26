use std::ops::Range;
use std::path::Path;

use editor_core::{Project, Video, VideoId, parts};
use editor_media::{Analysis, Span};

/// A gap between words this long is a pause.
const PAUSE_MICROS: i64 = 300_000;

/// What is said and where it is quiet, in frames of one video.
#[derive(Default)]
pub struct Speech {
    pub words: Vec<Range<i64>>,
    pub pauses: Vec<Range<i64>>,
}

/// From the captions and the stored analysis of the clips. It reads the disk.
pub fn speech(folder: &Path, project: &Project, video: &Video) -> Speech {
    let mut speech = Speech::default();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let Some(media) = project.media(clip.media_id) else {
            continue;
        };
        let analysis = Analysis::load(folder, media.media_id);
        let Some(analysis) = analysis.filter(|_| !clip.is_frozen && !clip.is_muted) else {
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
        speech
            .words
            .extend(words.filter_map(|word| on_timeline(word.start, word.end)));
        speech.pauses.extend(
            analysis
                .quiet
                .iter()
                .filter_map(|&Span { start, end }| on_timeline(start, end)),
        );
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

    let pause = video.frame_rate.micros_to_frames(PAUSE_MICROS);
    let mut said_until = None;
    for word in &speech.words {
        if let Some(end) = said_until.filter(|&end| word.start - end >= pause) {
            speech.pauses.push(end..word.start);
        }
        said_until = Some(word.end.max(said_until.unwrap_or(0)));
    }

    speech
}

/// The parts of a video longer than `max_seconds`, each cut at a pause.
pub fn video_parts(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    max_seconds: u32,
) -> Vec<Range<i64>> {
    let Some(video) = project.video(video_id) else {
        return Vec::new();
    };
    let speech = speech(folder, project, video);
    let longest = video
        .frame_rate
        .micros_to_frames(i64::from(max_seconds) * 1_000_000);
    let boundaries: Vec<i64> = video.placed_clips().map(|placed| placed.start).collect();

    parts(
        video.duration(),
        longest,
        &speech.words,
        &speech.pauses,
        &boundaries,
    )
}
