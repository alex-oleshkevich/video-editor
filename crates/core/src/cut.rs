use crate::project::{Caption, Clip, ClipId, Media, MediaKind, Project, Video};

/// Ranges in frames of the video, sorted and apart from each other.
struct Cuts(Vec<(i64, i64)>);

impl Cuts {
    /// Where the frame lands once the ranges are gone.
    fn map(&self, frame: i64) -> i64 {
        let removed: i64 = self
            .0
            .iter()
            .map(|&(start, end)| (frame.min(end) - start).max(0))
            .sum();

        frame - removed
    }

    fn removes(&self, start: i64, duration: i64) -> bool {
        self.map(start) == self.map(start + duration)
    }
}

/// `None` when a range is empty or outside the video.
fn cuts(ranges: &[(i64, i64)], end: i64) -> Option<Cuts> {
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (start, stop) in sorted {
        if start < 0 || stop > end || start >= stop {
            return None;
        }
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(stop),
            _ => merged.push((start, stop)),
        }
    }

    (!merged.is_empty()).then_some(Cuts(merged))
}

/// Takes the ranges out of the video. Clips are trimmed or split, captions lose the words that are
/// gone, and everything else stays on the picture it starts on with its own length.
pub(crate) fn cut_ranges(
    project: &Project,
    video: &mut Video,
    ranges: &[(i64, i64)],
    move_keyframes: impl Fn(&mut Clip, i64),
) -> bool {
    let Some(cuts) = cuts(ranges, video.duration()) else {
        return false;
    };

    video.clips = kept_clips(project, video, &cuts, move_keyframes);
    let end = video.duration();

    video
        .captions
        .retain_mut(|caption| cut_caption(caption, &cuts));
    video
        .titles
        .retain(|title| !cuts.removes(title.start, title.duration));
    video
        .overlays
        .retain(|overlay| !cuts.removes(overlay.start, overlay.duration));
    video
        .music
        .retain(|music| !cuts.removes(music.start, music.duration));

    for overlay in &mut video.overlays {
        overlay.start = cuts.map(overlay.start);
        overlay.duration = overlay.duration.min(end - overlay.start);
    }
    for title in &mut video.titles {
        title.start = cuts.map(title.start);
    }
    for music in &mut video.music {
        music.start = cuts.map(music.start);
    }
    // Two items of one track must not lie on each other after they move closer.
    let titles: Vec<(u32, i64)> = video.titles.iter().map(|t| (t.track, t.start)).collect();
    for title in &mut video.titles {
        title.duration = room(&titles, title.track, title.start, title.duration, end);
    }
    let music: Vec<(u32, i64)> = video.music.iter().map(|m| (m.track, m.start)).collect();
    for item in &mut video.music {
        item.duration = room(&music, item.track, item.start, item.duration, end);
    }
    video.overlays.retain(|overlay| overlay.duration > 0);
    video.titles.retain(|title| title.duration > 0);
    video.music.retain(|music| music.duration > 0);

    for marker in &mut video.markers {
        *marker = cuts.map(*marker);
    }
    video.markers.dedup();

    true
}

fn room(starts: &[(u32, i64)], track: u32, start: i64, duration: i64, end: i64) -> i64 {
    let next = starts
        .iter()
        .filter(|&&(other, from)| other == track && from > start)
        .map(|&(_, from)| from)
        .min()
        .unwrap_or(end);

    duration.min(next.min(end) - start)
}

fn kept_clips(
    project: &Project,
    video: &Video,
    cuts: &Cuts,
    move_keyframes: impl Fn(&mut Clip, i64),
) -> Vec<Clip> {
    let mut clips = Vec::new();
    for placed in video.placed_clips() {
        let clip = placed.clip;
        let end = placed.start + clip.duration;
        let mut pieces = Vec::new();
        let mut from = placed.start;
        for &(start, stop) in &cuts.0 {
            if stop <= from || start >= end {
                continue;
            }
            if start > from {
                pieces.push((from, start));
            }
            from = stop;
        }
        if from < end {
            pieces.push((from, end));
        }

        let time_base = project
            .media(clip.media_id)
            .filter(|media| media.kind != MediaKind::Image)
            .map(|media: &Media| media.time_base);
        let count = pieces.len();
        for (index, (start, stop)) in pieces.into_iter().enumerate() {
            let offset = start - placed.start;
            let mut piece = clip.clone();
            if index > 0 {
                piece.clip_id = ClipId::new();
            }
            if let Some(time_base) = time_base {
                piece.source_start = clip.source_ticks_at(offset, video.frame_rate, time_base);
            }
            piece.duration = stop - start;
            move_keyframes(&mut piece, offset);
            if index > 0 {
                piece.fade_in = 0;
            }
            if index + 1 < count {
                piece.fade_out = 0;
            }
            piece.fade_in = piece.fade_in.min(piece.duration);
            piece.fade_out = piece.fade_out.min(piece.duration);
            if index + 1 < count {
                piece.transition = None;
            }
            clips.push(piece);
        }
    }

    clips
}

/// `false` when nothing of the caption is left.
fn cut_caption(caption: &mut Caption, cuts: &Cuts) -> bool {
    let start = cuts.map(caption.start);
    let duration = cuts.map(caption.start + caption.duration) - start;
    let had_words = caption.words.len();

    caption.words.retain_mut(|word| {
        let from = cuts.map(caption.start + word.start);
        let length = cuts.map(caption.start + word.start + word.duration) - from;
        word.start = from - start;
        word.duration = length;
        length > 0
    });
    if caption.words.len() < had_words {
        let words: Vec<&str> = caption
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        caption.text = words.join(" ");
    }
    caption.start = start;
    caption.duration = duration;

    duration > 0 && (had_words == 0 || !caption.words.is_empty())
}
