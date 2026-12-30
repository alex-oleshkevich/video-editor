use crate::{Clip, ClipId, Edge, MusicClip, Operation, Project, TrackKind, Video, VideoId};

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
