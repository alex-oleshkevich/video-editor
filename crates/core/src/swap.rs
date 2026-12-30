use crate::cut::is_own_sound;
use crate::{Clip, ClipId, Operation, Project, TrackKind, VideoId};

/// Whether a result made from `sent` may take its place with no newer edit lost: the clip is
/// still as it was, and its track is not locked.
pub fn can_replace(project: &Project, video_id: VideoId, sent: &Clip) -> bool {
    project.video(video_id).is_some_and(|video| {
        video.clips.contains(sent) && !video.tracks.get(TrackKind::Main, 0).is_locked
    })
}

/// The steps that put `new` where the clip `old` is; what lies on the picture stays on it.
pub fn swap_clip(
    project: &Project,
    video_id: VideoId,
    old_id: ClipId,
    mut new: Clip,
) -> Option<Vec<Operation>> {
    let video = project.video(video_id)?;
    let index = video.clips.iter().position(|clip| clip.clip_id == old_id)?;
    let old = &video.clips[index];
    // Heard or muted as before, so a detached voice never plays next to a second copy of itself.
    new.is_muted = old.is_muted;
    let (new_id, new_duration) = (new.clip_id, new.duration);
    let mut steps = vec![
        Operation::DeleteClip {
            video_id,
            clip_id: old_id,
        },
        Operation::InsertClip {
            video_id,
            index,
            clip: new,
        },
    ];

    let mut after = project.clone();
    Operation::Batch {
        operations: steps.clone(),
    }
    .apply(&mut after)
    .ok()?;
    let left = after.video(video_id)?;
    // The new clip may be shorter, and nothing is put back past the end of the video.
    let end = left.duration();

    for caption in &video.captions {
        let mut caption = caption.clone();
        caption.duration = caption.duration.min(end - caption.start);
        if caption.duration < 1 {
            continue;
        }
        let kept = left
            .captions
            .iter()
            .find(|k| k.caption_id == caption.caption_id);
        let is_kept = kept.is_some();
        if kept != Some(&caption) {
            steps.push(if is_kept {
                Operation::UpdateCaption { video_id, caption }
            } else {
                Operation::AddCaption { video_id, caption }
            });
        }
    }
    for title in &video.titles {
        let mut title = title.clone();
        title.duration = title.duration.min(end - title.start);
        if title.duration < 1 {
            continue;
        }
        let kept = left.titles.iter().find(|k| k.title_id == title.title_id);
        let is_kept = kept.is_some();
        if kept != Some(&title) {
            steps.push(if is_kept {
                Operation::UpdateTitle { video_id, title }
            } else {
                Operation::AddTitle { video_id, title }
            });
        }
    }
    for overlay in &video.overlays {
        let mut overlay = overlay.clone();
        overlay.duration = overlay.duration.min(end - overlay.start);
        if overlay.duration < 1 {
            continue;
        }
        let kept = left
            .overlays
            .iter()
            .find(|k| k.overlay_id == overlay.overlay_id);
        let is_kept = kept.is_some();
        if kept != Some(&overlay) {
            steps.push(if is_kept {
                Operation::UpdateOverlay { video_id, overlay }
            } else {
                Operation::AddOverlay { video_id, overlay }
            });
        }
    }
    for layer in &video.effects {
        let mut layer = layer.clone();
        layer.duration = layer.duration.min(end - layer.start);
        if layer.duration < 1 {
            continue;
        }
        let kept = left.effects.iter().find(|k| k.effect_id == layer.effect_id);
        let is_kept = kept.is_some();
        if kept != Some(&layer) {
            steps.push(if is_kept {
                Operation::SetEffectLayer { video_id, layer }
            } else {
                Operation::AddEffectLayer { video_id, layer }
            });
        }
    }
    for music in &video.music {
        let Some(anchor_id) = music.anchor_clip_id else {
            continue;
        };
        let kept = left.music.iter().find(|k| k.music_id == music.music_id);
        // A sound of another clip follows that clip if the new one has another length.
        let (start, track) = match kept {
            Some(kept) if kept.start != music.start => (kept.start, kept.track),
            _ => (music.start, music.track),
        };
        let mut duration = music.duration.min(end - start);
        if is_own_sound(old, music) {
            duration = duration.min(new_duration);
        }
        if duration < 1 {
            continue;
        }
        let mut music = music.clone();
        (music.start, music.duration, music.track) = (start, duration, track);
        if anchor_id == old_id {
            music.anchor_clip_id = Some(new_id);
        }
        if kept != Some(&music) {
            steps.push(if kept.is_some() {
                Operation::UpdateMusic { video_id, music }
            } else {
                Operation::AddMusic { video_id, music }
            });
        }
    }
    if let Some(previous) = index.checked_sub(1).map(|index| &video.clips[index]) {
        let is_changed = left.clips[index - 1].transition != previous.transition;
        if is_changed {
            steps.push(Operation::SetClipTransition {
                video_id,
                clip_id: previous.clip_id,
                transition: previous.transition,
            });
        }
    }

    Some(steps)
}
