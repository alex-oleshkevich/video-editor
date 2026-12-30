use std::collections::BTreeMap;

use crate::animation::Property;
use crate::operation::fit_fades;
use crate::project::{
    Caption, Clip, ClipId, Media, MediaKind, MusicClip, MusicId, Overlay, Project, Video,
};
use crate::style::StyleOverride;
use crate::time::{FrameRate, TimeBase};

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

/// A sound of a video file that travels with a clip is that clip's detached sound, also after the
/// clip got another source, so it is cut where the clip is cut.
pub(crate) fn is_own_sound(clip: &Clip, music: &MusicClip, sound: &Media) -> bool {
    music.anchor_clip_id == Some(clip.clip_id) && sound.kind == MediaKind::Video
}

/// The part of the sound between two frames counted from its start.
pub(crate) fn sound_piece(
    music: &MusicClip,
    (from, to): (i64, i64),
    time_base: TimeBase,
    frame_rate: FrameRate,
) -> MusicClip {
    let mut piece = MusicClip {
        start: music.start + from,
        duration: to - from,
        source_start: music.source_start + time_base.ticks_of_frames(from, frame_rate, 100),
        keyframes: music.keyframes_from(from),
        ..music.clone()
    };
    if from > 0 {
        piece.fade_in = 0;
    }
    if to < music.duration {
        piece.fade_out = 0;
    }
    fit_fades(piece.duration, &mut piece.fade_in, &mut piece.fade_out);

    piece
}

/// Takes what is cut from a clip out of its detached sound too, so the two stay together.
fn cut_own_sounds(project: &Project, video: &mut Video, cuts: &Cuts) {
    let mut pieces = Vec::new();
    let mut cut = Vec::new();
    for music in &video.music {
        let Some(placed) = music.anchor_clip_id.and_then(|id| video.placed_clip(id)) else {
            continue;
        };
        let Some(media) = project.media(music.media_id) else {
            continue;
        };
        if !is_own_sound(placed.clip, music, media) {
            continue;
        }

        // Where the clip loses frames under the sound, counted from the start of the sound.
        let clip_end = placed.start + placed.clip.duration;
        let gone = cuts.0.iter().filter_map(|&(start, stop)| {
            let start = start.max(placed.start) - music.start;
            let stop = stop.min(clip_end) - music.start;
            (start.max(0) < stop.min(music.duration)).then_some((start, stop))
        });
        let mut kept = Vec::new();
        let mut from = 0;
        for (start, stop) in gone {
            if start > from {
                kept.push((from, start));
            }
            from = stop;
        }
        if from < music.duration {
            kept.push((from, music.duration));
        }
        if kept == [(0, music.duration)] {
            continue;
        }

        cut.push(music.music_id);
        for (index, span) in kept.into_iter().enumerate() {
            let mut piece = sound_piece(music, span, media.time_base, video.frame_rate);
            if index > 0 {
                piece.music_id = MusicId::new();
            }
            pieces.push(piece);
        }
    }

    video.music.retain(|music| !cut.contains(&music.music_id));
    video.music.extend(pieces);
}

/// Takes the ranges out of the video. Clips are trimmed or split, and captions lose the words that are
/// gone. Titles, effects, pictures and silent overlays get shorter by what is cut under them. What is
/// heard keeps its length and stays on the picture it starts on.
pub(crate) fn cut_ranges(
    project: &Project,
    video: &mut Video,
    ranges: &[(i64, i64)],
    move_keyframes: impl Fn(&mut Clip, i64),
) -> bool {
    let Some(cuts) = cuts(ranges, video.duration()) else {
        return false;
    };

    cut_own_sounds(project, video, &cuts);
    let mut style_overrides = BTreeMap::new();
    video.clips = kept_clips(project, video, &cuts, &mut style_overrides, move_keyframes);
    video.style_overrides = style_overrides;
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
    video
        .effects
        .retain(|layer| !cuts.removes(layer.start, layer.duration));

    let is_track_heard =
        !video.tracks.overlays.is_silent() && video.tracks.overlays.volume_percent > 0;
    for overlay in &mut video.overlays {
        let media = project.media(overlay.media_id);
        let is_heard = is_track_heard
            && media.is_some_and(|media| media.has_audio)
            && (overlay.volume_percent > 0
                || overlay
                    .keyframes
                    .iter()
                    .any(|key| key.property == Property::VolumePercent));
        if !is_heard {
            let source = media.filter(|media| media.kind != MediaKind::Image);
            cut_silent_overlay(overlay, source, &cuts, video.frame_rate);
        }
        overlay.start = cuts.map(overlay.start);
        overlay.duration = overlay.duration.min(end - overlay.start);
    }
    for title in &mut video.titles {
        let start = cuts.map(title.start);
        title.duration = cuts.map(title.start + title.duration).min(end) - start;
        title.start = start;
    }
    for music in &mut video.music {
        music.start = cuts.map(music.start);
    }
    for layer in &mut video.effects {
        let start = cuts.map(layer.start);
        for point in &mut layer.keyframes {
            point.at = cuts.map(layer.start + point.at) - start;
        }
        layer.duration = cuts.map(layer.end()) - start;
        layer.start = start;
    }
    // Two sounds of one track must not lie on each other after they move closer.
    let music: Vec<(u32, i64)> = video.music.iter().map(|m| (m.track, m.start)).collect();
    for item in &mut video.music {
        item.duration = room(&music, item.track, item.start, item.duration, end);
        fit_fades(item.duration, &mut item.fade_in, &mut item.fade_out);
    }
    for overlay in &mut video.overlays {
        fit_fades(
            overlay.duration,
            &mut overlay.fade_in,
            &mut overlay.fade_out,
        );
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

/// Its start stays for the caller to move.
fn cut_silent_overlay(
    overlay: &mut Overlay,
    source: Option<&Media>,
    cuts: &Cuts,
    frame_rate: FrameRate,
) {
    let start = overlay.start;
    let head = cuts
        .0
        .iter()
        .find(|&&(from, to)| (from..to).contains(&start))
        .map_or(0, |&(_, to)| to - start);

    if let Some(media) = source {
        overlay.source_start += media.time_base.ticks_of_frames(head, frame_rate, 100);
    }
    for point in &mut overlay.keyframes {
        point.at = if point.at < head {
            point.at - head
        } else {
            cuts.map(start + point.at) - cuts.map(start)
        };
    }
    overlay.duration = cuts.map(start + overlay.duration) - cuts.map(start);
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
    style_overrides: &mut BTreeMap<ClipId, StyleOverride>,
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
            if let Some(custom) = video.style_overrides.get(&clip.clip_id) {
                style_overrides.insert(piece.clip_id, *custom);
            }
            if let Some(time_base) = time_base {
                piece.source_start = clip.source_ticks_at(offset, video.frame_rate, time_base);
            }
            if let Some(camera) = &mut piece.camera
                && stop - start < clip.duration
            {
                camera.keep_timing(clip.duration);
            }
            piece.duration = stop - start;
            move_keyframes(&mut piece, offset);
            if index > 0 {
                piece.fade_in = 0;
            }
            if index + 1 < count {
                piece.fade_out = 0;
            }
            fit_fades(piece.duration, &mut piece.fade_in, &mut piece.fade_out);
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
    // A cut elsewhere only moves the caption: a word left with no frame must not be dropped.
    if duration == caption.duration {
        caption.start = start;
        return duration > 0;
    }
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
