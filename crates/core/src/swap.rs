use crate::cut::{cut_ranges, is_own_sound};
use crate::{
    Clip, ClipId, ClipLayers, Edge, GeneratedVariant, MusicClip, Operation, Project, TrackKind,
    Video, VideoId,
};

/// Whether a result made from `sent` may take its place with no newer edit lost: the clip is
/// still as it was, and its track is not locked.
pub fn can_replace(project: &Project, video_id: VideoId, sent: &Clip) -> bool {
    project.video(video_id).is_some_and(|video| {
        video.clips.contains(sent) && !video.tracks.get(TrackKind::Main, 0).is_locked
    })
}

/// How long another result of the clip may be. A clip that only its short file keeps short gets
/// the length of the original back; one the person trimmed keeps its own.
pub fn version_ceiling(project: &Project, video_id: VideoId, current: &Clip) -> i64 {
    project
        .video(video_id)
        .filter(|video| shows_whole_file(project, video, current))
        .and_then(|video| saved_variant(video, current.clip_id))
        .map_or(current.duration, |variant| {
            variant.original.duration.max(current.duration)
        })
}

fn saved_variant(video: &Video, clip_id: ClipId) -> Option<&GeneratedVariant> {
    video
        .generated_variants
        .iter()
        .find(|variant| !variant.is_extension && variant.original.clip_id == clip_id)
}

/// A clip that was cut or trimmed since it got its file does not show all of it.
fn shows_whole_file(project: &Project, video: &Video, clip: &Clip) -> bool {
    project.media(clip.media_id).is_some_and(|media| {
        let micros = media.time_base.ticks_to_micros(media.duration);
        clip.source_start == 0 && clip.duration == video.frame_rate.micros_to_frames(micros).max(1)
    })
}

/// The steps that put `new` where the clip `old` is. A shorter one is cut to its length first and
/// a longer one stretched after, so what lies on the picture stays on it. `None` when a lock
/// refuses a step.
pub fn swap_clip(
    project: &Project,
    video_id: VideoId,
    old_id: ClipId,
    mut new: Clip,
) -> Option<Vec<Operation>> {
    let video = project.video(video_id)?;
    let placed = video.placed_clip(old_id)?;
    let (start, old) = (placed.start, placed.clip);
    // Heard or muted as before, so a detached voice never plays next to a second copy of itself.
    (new.clip_id, new.is_muted) = (old_id, old.is_muted);
    // A clip that was cut or trimmed keeps its length, or footage would show twice.
    if new.duration > old.duration && !shows_whole_file(project, video, old) {
        new.duration = old.duration;
        new.fade_in = new.fade_in.min(old.duration);
        new.fade_out = new.fade_out.min(old.duration);
    }
    let longer = new.duration - old.duration;
    let replace = |clip: Clip| Operation::ReplaceClip {
        video_id,
        clip: Box::new(clip),
    };

    let mut steps = Vec::new();
    if longer > 0 {
        steps.push(replace(Clip {
            duration: old.duration,
            fade_in: new.fade_in.min(old.duration),
            fade_out: new.fade_out.min(old.duration),
            ..new.clone()
        }));
        steps.push(Operation::TrimClip {
            video_id,
            clip_id: old_id,
            edge: Edge::End,
            by: longer,
        });
        steps.push(replace(new.clone()));
    } else {
        if longer < 0 {
            steps.push(Operation::CutRanges {
                video_id,
                ranges: vec![(start + new.duration, start + old.duration)],
            });
        }
        steps.push(replace(new.clone()));
    }

    let mut after = project.clone();
    Operation::Batch {
        operations: steps.clone(),
    }
    .apply(&mut after)
    .ok()?;
    let left = after.video(video_id)?;

    if longer < 0 {
        steps.extend(kept_music(project, video, left, video_id, old, start));
    } else if longer > 0
        && let Some(variant) = saved_variant(video, old_id)
        && new.duration <= variant.original.duration
    {
        let lengths = [old.duration, new.duration, variant.original.duration];
        let restored = restored_layers(project, video_id, old_id, &variant.layers, lengths, left)?;
        Operation::Batch {
            operations: restored.clone(),
        }
        .apply(&mut after)
        .ok()?;
        steps.extend(restored);
    }

    Some(steps)
}

/// A cut moves and shortens sounds with the picture. Background music, and a sound that travels
/// with this clip or an earlier one without being cut from it, stays where it is and ends with the
/// video at the latest.
fn kept_music(
    project: &Project,
    video: &Video,
    left: &Video,
    video_id: VideoId,
    old: &Clip,
    start: i64,
) -> Vec<Operation> {
    let end = left.duration();
    let staying = video.music.iter().filter(|music| {
        let is_own = project
            .media(music.media_id)
            .is_some_and(|sound| is_own_sound(old, music, sound));
        let is_before = music.anchor_clip_id.is_none_or(|clip_id| {
            video
                .placed_clip(clip_id)
                .is_some_and(|placed| placed.start <= start)
        });
        is_before && !is_own
    });

    staying
        .filter_map(|music| {
            let kept = left.music.iter().find(|k| k.music_id == music.music_id);
            // Music the cut did not touch stays as it is if it already ran past the end or is locked.
            let ran_past = music.start + music.duration > video.duration();
            let is_locked = video.tracks.get(TrackKind::Music, music.track).is_locked;
            let duration = music.duration.min(end - music.start);
            if (kept == Some(music) && (ran_past || is_locked)) || duration < 1 {
                return None;
            }
            let music = MusicClip {
                duration,
                fade_in: music.fade_in.min(duration),
                fade_out: music.fade_out.min(duration),
                ..music.clone()
            };

            match kept {
                Some(kept) if *kept == music => None,
                Some(_) => Some(Operation::UpdateMusic { video_id, music }),
                None => Some(Operation::AddMusic { video_id, music }),
            }
        })
        .collect()
}

/// What a shorter result cut from the saved layers comes back as far as the new length lets it,
/// where the person changed nothing since: the item is still as the earlier cut leaves the saved
/// one.
fn restored_layers(
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
    saved: &ClipLayers,
    [old_length, new_length, saved_length]: [i64; 3],
    after: &Video,
) -> Option<Vec<Operation>> {
    let video = project.video(video_id)?;
    let placed = video.placed_clip(clip_id)?;
    let offset = placed.start - saved.start;
    let mut saved = saved.clone();
    saved.captions.iter_mut().for_each(|i| i.start += offset);
    saved.titles.iter_mut().for_each(|i| i.start += offset);
    saved.overlays.iter_mut().for_each(|i| i.start += offset);
    saved.effects.iter_mut().for_each(|i| i.start += offset);

    // The saved items on the clip at its saved length, cut the way a swap to `length` cuts them.
    let cut_to = |length: i64| {
        let mut cut = video.clone();
        cut.clips[placed.index].duration = saved_length;
        cut.captions.clone_from(&saved.captions);
        cut.titles.clone_from(&saved.titles);
        cut.overlays.clone_from(&saved.overlays);
        cut.effects.clone_from(&saved.effects);
        cut.music.clear();
        let lost = (placed.start + length, placed.start + saved_length);
        cut_ranges(project, &mut cut, &[lost], |_, _| {});
        cut
    };
    let (was, will) = (cut_to(old_length), cut_to(new_length));

    let mut steps = Vec::new();
    let captions = [
        &was.captions,
        &video.captions,
        &will.captions,
        &after.captions,
    ];
    for (is, caption) in wanted(&saved.captions, captions, |c| c.caption_id) {
        if is.as_ref() != Some(&caption) {
            // An update moves the words along with the start; these are where they belong.
            if is.is_some() {
                let caption_id = caption.caption_id;
                steps.push(Operation::DeleteCaption {
                    video_id,
                    caption_id,
                });
            }
            steps.push(Operation::AddCaption { video_id, caption });
        }
    }
    let titles = [&was.titles, &video.titles, &will.titles, &after.titles];
    for (is, title) in wanted(&saved.titles, titles, |t| t.title_id) {
        if is.as_ref() != Some(&title) {
            steps.push(if is.is_some() {
                Operation::UpdateTitle { video_id, title }
            } else {
                Operation::AddTitle { video_id, title }
            });
        }
    }
    // AddOverlay puts on top, so once one comes back, all that lay above it are added again.
    let mut is_restacked = false;
    let overlays = [
        &was.overlays,
        &video.overlays,
        &will.overlays,
        &after.overlays,
    ];
    for (is, overlay) in wanted(&saved.overlays, overlays, |o| o.overlay_id) {
        let overlay_id = overlay.overlay_id;
        if is.is_some() && !is_restacked {
            if is.as_ref() != Some(&overlay) {
                steps.push(Operation::UpdateOverlay { video_id, overlay });
            }
            continue;
        }
        if is.is_some() {
            steps.push(Operation::DeleteOverlay {
                video_id,
                overlay_id,
            });
        }
        is_restacked = true;
        steps.push(Operation::AddOverlay { video_id, overlay });
    }
    // What was added since lies above what comes back.
    if is_restacked {
        let added = after.overlays.iter().filter(|overlay| {
            let id = overlay.overlay_id;
            saved.overlays.iter().all(|item| item.overlay_id != id)
        });
        for overlay in added {
            let overlay_id = overlay.overlay_id;
            steps.push(Operation::DeleteOverlay {
                video_id,
                overlay_id,
            });
            let overlay = overlay.clone();
            steps.push(Operation::AddOverlay { video_id, overlay });
        }
    }
    let effects = [&was.effects, &video.effects, &will.effects, &after.effects];
    for (is, layer) in wanted(&saved.effects, effects, |e| e.effect_id) {
        if is.as_ref() != Some(&layer) {
            steps.push(if is.is_some() {
                Operation::SetEffectLayer { video_id, layer }
            } else {
                Operation::AddEffectLayer { video_id, layer }
            });
        }
    }

    Some(steps)
}

/// For each saved item: how it is after the swap and how it should be. That is as the new length
/// leaves the saved one where the person changed nothing, else as it is. One that is gone either
/// way is left out.
fn wanted<T: Clone + PartialEq, I: PartialEq>(
    saved: &[T],
    [was, now, will, after]: [&Vec<T>; 4],
    id: impl Fn(&T) -> I,
) -> Vec<(Option<T>, T)> {
    saved
        .iter()
        .filter_map(|item| {
            let of = |list: &[T]| list.iter().find(|other| id(other) == id(item)).cloned();
            let is = of(after);
            let wanted = if of(was) == of(now) {
                of(will)
            } else {
                is.clone()
            };

            Some((is, wanted?))
        })
        .collect()
}
