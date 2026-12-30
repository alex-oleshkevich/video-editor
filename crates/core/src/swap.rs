use crate::cut::{cut_caption, cut_silent_overlay, cuts, is_own_sound};
use crate::{Clip, ClipId, MediaKind, MusicClip, Operation, Project, TrackKind, VideoId};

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
    let end = left.duration();
    let old_end: i64 = video.clips[..=index].iter().map(|clip| clip.duration).sum();
    let new_end = old_end - old.duration + new_duration;
    // What a shorter new clip loses is cut out for what lay on the picture. Nothing is cut for
    // one that is not shorter.
    let cuts = cuts(&[(new_end, old_end)], video.duration());
    let map = |frame: i64| cuts.as_ref().map_or(frame, |cuts| cuts.map(frame));
    // What starts after the old clip moves with the later clips. The rest is put back.
    let put_back = |start: i64, duration: i64| {
        let from = map(start);
        let duration = map(start + duration).min(end) - from;
        (start < old_end && duration > 0).then_some((from, duration))
    };

    for caption in video.captions.iter().filter(|c| c.start < old_end) {
        let mut caption = caption.clone();
        // One the cut does not touch keeps every word, also a word of no length.
        let is_left = cuts
            .as_ref()
            .filter(|_| caption.start + caption.duration > new_end)
            .is_none_or(|cuts| cut_caption(&mut caption, cuts));
        caption.duration = caption.duration.min(end - caption.start);
        let kept = left
            .captions
            .iter()
            .find(|k| k.caption_id == caption.caption_id);
        let is_kept = kept.is_some();
        if !is_left || caption.duration < 1 {
            if is_kept {
                steps.push(Operation::DeleteCaption {
                    video_id,
                    caption_id: caption.caption_id,
                });
            }
        } else if kept != Some(&caption) {
            steps.push(if is_kept {
                Operation::UpdateCaption { video_id, caption }
            } else {
                Operation::AddCaption { video_id, caption }
            });
        }
    }
    for title in &video.titles {
        let Some((start, duration)) = put_back(title.start, title.duration) else {
            continue;
        };
        let mut title = title.clone();
        (title.start, title.duration) = (start, duration);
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
    // AddOverlay puts on top, so once one comes back, all that lay above it are added again.
    let mut is_restacked = false;
    for overlay in &video.overlays {
        let kept = left
            .overlays
            .iter()
            .find(|k| k.overlay_id == overlay.overlay_id);
        let back = put_back(overlay.start, overlay.duration).map(|(start, duration)| {
            let mut overlay = overlay.clone();
            if let Some(cuts) = &cuts {
                let media = project.media(overlay.media_id);
                let source = media.filter(|media| media.kind != MediaKind::Image);
                cut_silent_overlay(&mut overlay, source, cuts, video.frame_rate);
            }
            (overlay.start, overlay.duration) = (start, duration);
            overlay
        });
        // What starts after the old clip is already where the operations moved it.
        let Some(overlay) = back.or_else(|| kept.cloned()) else {
            continue;
        };
        match kept {
            Some(kept) if !is_restacked => {
                if *kept != overlay {
                    steps.push(Operation::UpdateOverlay { video_id, overlay });
                }
            }
            Some(_) => {
                let overlay_id = overlay.overlay_id;
                steps.push(Operation::DeleteOverlay {
                    video_id,
                    overlay_id,
                });
                steps.push(Operation::AddOverlay { video_id, overlay });
            }
            None => {
                steps.push(Operation::AddOverlay { video_id, overlay });
                is_restacked = true;
            }
        }
    }
    for layer in &video.effects {
        let Some((start, duration)) = put_back(layer.start, layer.duration) else {
            continue;
        };
        let mut layer = layer.clone();
        for point in &mut layer.keyframes {
            point.at = map(layer.start + point.at) - start;
        }
        (layer.start, layer.duration) = (start, duration);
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
        let kept = left.music.iter().find(|k| k.music_id == music.music_id);
        let Some(anchor_id) = music.anchor_clip_id else {
            // DeleteClip cuts and moves free music as if the video stayed shorter. Music the
            // steps did not touch stays as it is if it already ran past the end or is locked.
            let ran_past = music.start + music.duration > video.duration();
            let is_locked = video.tracks.get(TrackKind::Music, music.track).is_locked;
            let is_left = kept == Some(music) && (ran_past || is_locked);
            let duration = music.duration.min(end - music.start);
            if !is_left && duration > 0 {
                let music = MusicClip {
                    duration,
                    fade_in: music.fade_in.min(duration),
                    fade_out: music.fade_out.min(duration),
                    ..music.clone()
                };
                if kept != Some(&music) {
                    steps.push(Operation::UpdateMusic { video_id, music });
                }
            }
            continue;
        };
        // A sound of another clip follows that clip if the new one has another length.
        let (start, track) = match kept {
            Some(kept) if kept.start != music.start => (kept.start, kept.track),
            _ => (music.start, music.track),
        };
        let mut duration = music.duration.min(end - start);
        let is_own = project
            .media(music.media_id)
            .is_some_and(|sound| is_own_sound(old, music, sound));
        if is_own {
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
