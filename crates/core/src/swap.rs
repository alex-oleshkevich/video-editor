use crate::cut::cut_ranges;
use crate::{
    Clip, ClipId, ClipLayers, Edge, MusicClip, Operation, Project, TrackKind, Video, VideoId,
};

/// Whether a result made from `sent` may take its place with no newer edit lost: the clip is
/// still as it was, and its track is not locked.
pub fn can_replace(project: &Project, video_id: VideoId, sent: &Clip) -> bool {
    project.video(video_id).is_some_and(|video| {
        video.clips.contains(sent) && !video.tracks.get(TrackKind::Main, 0).is_locked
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
        steps.extend(kept_music(video, left, video_id));
    } else if longer > 0
        && let Some(variant) = video.generated_variants.iter().find(|variant| {
            let original = &variant.original;
            !variant.is_extension
                && (original.clip_id, original.media_id, original.duration)
                    == (old_id, new.media_id, new.duration)
        })
    {
        let cut = (start + old.duration, start + new.duration);
        let restored = restored_layers(project, video_id, old_id, &variant.layers, cut, left)?;
        Operation::Batch {
            operations: restored.clone(),
        }
        .apply(&mut after)
        .ok()?;
        steps.extend(restored);
    }

    Some(steps)
}

/// A cut moves and shortens free music with the picture. Background music stays where it is and
/// ends with the video at the latest.
fn kept_music(video: &Video, left: &Video, video_id: VideoId) -> Vec<Operation> {
    let end = left.duration();
    let free = video
        .music
        .iter()
        .filter(|music| music.anchor_clip_id.is_none());

    free.filter_map(|music| {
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

/// What a shorter result cut from the saved layers comes back, where the person changed nothing
/// since: the item is still as the same cut leaves the saved one.
fn restored_layers(
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
    saved: &ClipLayers,
    (short_end, long_end): (i64, i64),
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

    // The saved items on the longer video, cut the way the swap cut them.
    let mut cut = video.clone();
    cut.clips[placed.index].duration += long_end - short_end;
    cut.captions.clone_from(&saved.captions);
    cut.titles.clone_from(&saved.titles);
    cut.overlays.clone_from(&saved.overlays);
    cut.effects.clone_from(&saved.effects);
    cut.music.clear();
    cut_ranges(project, &mut cut, &[(short_end, long_end)], |_, _| {});

    let mut steps = Vec::new();
    let captions = [&cut.captions, &video.captions, &after.captions];
    for (is, caption) in wanted(&saved.captions, captions, |c| c.caption_id) {
        if is.as_ref() != Some(&caption) {
            steps.push(if is.is_some() {
                Operation::UpdateCaption { video_id, caption }
            } else {
                Operation::AddCaption { video_id, caption }
            });
        }
    }
    let titles = [&cut.titles, &video.titles, &after.titles];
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
    let overlays = [&cut.overlays, &video.overlays, &after.overlays];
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
    let effects = [&cut.effects, &video.effects, &after.effects];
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

/// For each saved item: how it is after the swap and how it should be. That is as saved where the
/// person changed nothing, else as it is. One the person removed is left out.
fn wanted<T: Clone + PartialEq, I: PartialEq>(
    saved: &[T],
    [cut, now, after]: [&Vec<T>; 3],
    id: impl Fn(&T) -> I,
) -> Vec<(Option<T>, T)> {
    saved
        .iter()
        .filter_map(|item| {
            let of = |list: &[T]| list.iter().find(|other| id(other) == id(item)).cloned();
            let is = of(after);
            let wanted = if of(cut) == of(now) {
                Some(item.clone())
            } else {
                is.clone()
            };

            Some((is, wanted?))
        })
        .collect()
}
