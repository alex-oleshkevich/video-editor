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
    new: Clip,
) -> Option<Vec<Operation>> {
    let video = project.video(video_id)?;
    let index = video.clips.iter().position(|clip| clip.clip_id == old_id)?;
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

    for caption in &video.captions {
        let kept = left
            .captions
            .iter()
            .find(|k| k.caption_id == caption.caption_id);
        let (caption, is_kept) = (caption.clone(), kept.is_some());
        if kept != Some(&caption) {
            steps.push(if is_kept {
                Operation::UpdateCaption { video_id, caption }
            } else {
                Operation::AddCaption { video_id, caption }
            });
        }
    }
    for title in &video.titles {
        let kept = left.titles.iter().find(|k| k.title_id == title.title_id);
        let (title, is_kept) = (title.clone(), kept.is_some());
        if kept != Some(&title) {
            steps.push(if is_kept {
                Operation::UpdateTitle { video_id, title }
            } else {
                Operation::AddTitle { video_id, title }
            });
        }
    }
    for overlay in &video.overlays {
        let kept = left
            .overlays
            .iter()
            .find(|k| k.overlay_id == overlay.overlay_id);
        let (overlay, is_kept) = (overlay.clone(), kept.is_some());
        if kept != Some(&overlay) {
            steps.push(if is_kept {
                Operation::UpdateOverlay { video_id, overlay }
            } else {
                Operation::AddOverlay { video_id, overlay }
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
