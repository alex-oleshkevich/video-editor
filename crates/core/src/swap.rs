use crate::cut::{cut_ranges, is_own_sound};
use crate::operation::{fits_source, keep_captions_with_voice, media};
use crate::{
    Clip, ClipId, ClipLayers, Edge, GeneratedVariant, Item, MusicClip, Operation, OperationError,
    Overlay, Project, TrackKind, Video, VideoId,
};

/// Whether a result made from `sent` may take its place with no newer edit lost.
pub fn is_as_sent(project: &Project, video_id: VideoId, sent: &Clip) -> bool {
    project
        .video(video_id)
        .is_some_and(|video| video.clips.contains(sent))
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

/// The steps that show another saved file, a result or the original, where the clip `old` is.
/// What was trimmed off its head stays trimmed.
pub fn swap_clip(
    project: &Project,
    video_id: VideoId,
    old_id: ClipId,
    new: Clip,
) -> Result<Vec<Operation>, OperationError> {
    swap(project, video_id, old_id, new, true)
}

/// The steps that put `new`, made from the clip `old` as it is now, in its place. Its file starts
/// where the clip starts.
pub fn place_result(
    project: &Project,
    video_id: VideoId,
    old_id: ClipId,
    new: Clip,
) -> Result<Vec<Operation>, OperationError> {
    swap(project, video_id, old_id, new, false)
}

/// A shorter clip is cut to its length first and a longer one stretched after, so what lies on
/// the picture stays on it.
fn swap(
    project: &Project,
    video_id: VideoId,
    old_id: ClipId,
    mut new: Clip,
    is_switch: bool,
) -> Result<Vec<Operation>, OperationError> {
    let video = project
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))?;
    let placed = video
        .placed_clip(old_id)
        .ok_or(OperationError::NotFound("clip"))?;
    let (start, old) = (placed.start, placed.clip);
    // Heard or muted as before, so a detached voice never plays next to a second copy of itself.
    (new.clip_id, new.is_muted) = (old_id, old.is_muted);
    let is_result = |media_id| {
        video
            .generated_variants
            .iter()
            .any(|variant| !variant.is_extension && variant.media_id == media_id)
    };
    // A result that was cut or trimmed since keeps its length and its end.
    let is_cut_result =
        is_switch && is_result(old.media_id) && !shows_whole_file(project, video, old);
    if is_cut_result {
        new.duration = new.duration.min(old.duration);
        new.transition = old.transition;
        new.fade_in = new.fade_in.min(new.duration);
        new.fade_out = old.fade_out.min(new.duration);
    }
    // The new file starts as much later as the head was trimmed, or footage would show twice.
    // The trim is counted in the time of a result, which plays at the speed of its clip.
    let shown = media(project, old.media_id)?.time_base;
    let trimmed = if is_cut_result {
        shown.ticks_to_micros(old.source_start)
    } else {
        saved_variant(video, old_id)
            .map(|variant| &variant.original)
            .filter(|original| {
                is_switch && original.media_id == old.media_id && is_result(new.media_id)
            })
            .map_or(0, |original| {
                let ticks = (old.source_start - original.source_start).max(0);
                shown.ticks_to_micros(ticks) * 100 / i64::from(original.speed_percent)
            })
    };
    if trimmed > 0 {
        let file = media(project, new.media_id)?;
        let trimmed = trimmed * i64::from(new.speed_percent) / 100;
        new.source_start += file.time_base.micros_to_ticks(trimmed);
        if !fits_source(video, file, &new) {
            return Err(OperationError::SourceTooShort);
        }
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
    .apply(&mut after)?;
    let left = after
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))?;

    if longer < 0 {
        steps.extend(kept_music(project, video, left, video_id, old, start));
        steps.extend(kept_voice_captions(project, video, video_id, &steps)?);
    } else if longer > 0
        && let Some(variant) = saved_variant(video, old_id)
        && new.duration <= variant.original.duration
    {
        let lengths = [old.duration, new.duration, variant.original.duration];
        let restored = restored_layers(project, video_id, old_id, &variant.layers, lengths, left)
            .ok_or(OperationError::NotFound("clip"))?;
        Operation::Batch {
            operations: restored.clone(),
        }
        .apply(&mut after)?;
        steps.extend(restored);
    }

    Ok(steps)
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

    let kept = |id| left.music.iter().find(|k| k.music_id == id);
    let mut wanted = Vec::new();
    for music in staying {
        let kept = kept(music.music_id);
        // Music the cut did not touch stays as it is if it already ran past the end or is locked.
        let ran_past = music.start + music.duration > video.duration();
        let is_locked = video.tracks.get(TrackKind::Music, music.track).is_locked;
        let duration = music.duration.min(end - music.start);
        if (kept == Some(music) && (ran_past || is_locked)) || duration < 1 {
            continue;
        }
        wanted.push(MusicClip {
            duration,
            fade_in: music.fade_in.min(duration),
            fade_out: music.fade_out.min(duration),
            ..music.clone()
        });
    }

    // Every sound that stays is at its final place before any of them is looked at.
    let mut placed = left.clone();
    placed
        .music
        .retain(|o| wanted.iter().all(|music| music.music_id != o.music_id));
    placed.music.extend(wanted.iter().cloned());

    let mut steps = Vec::new();
    for mut music in wanted {
        let id = music.music_id;
        let kept = kept(id);
        if kept == Some(&music) {
            continue;
        }
        // What moved up with its clip may lie where this one stays.
        let span = (music.start, music.duration);
        let next_on = |track: u32| {
            placed
                .music
                .iter()
                .filter(|o| o.track == track && o.music_id != id)
                .filter(|o| o.start < span.0 + span.1 && span.0 < o.start + o.duration)
                .map(|o| o.start)
                .min()
        };
        let free = placed.free_track(TrackKind::Music, music.track, span, &[Item::Music(id)]);
        if next_on(free).is_none() {
            music.track = free;
        } else if let Some(next) = next_on(music.track) {
            music.duration = (next - music.start).max(1);
            music.fade_in = music.fade_in.min(music.duration);
            music.fade_out = music.fade_out.min(music.duration);
        }
        placed.music.retain(|o| o.music_id != id);
        placed.music.push(music.clone());

        match kept {
            Some(kept) if *kept == music => {}
            Some(_) => steps.push(Operation::UpdateMusic { video_id, music }),
            None => steps.push(Operation::AddMusic { video_id, music }),
        }
    }

    steps
}

/// The cut takes a voiceover and its captions along, and `steps` put only the sound back.
fn kept_voice_captions(
    project: &Project,
    video: &Video,
    video_id: VideoId,
    steps: &[Operation],
) -> Result<Vec<Operation>, OperationError> {
    let mut after = project.clone();
    Operation::Batch {
        operations: steps.to_vec(),
    }
    .apply(&mut after)?;
    let left = after
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))?;
    let mut wanted = left.clone();
    keep_captions_with_voice(video, &mut wanted);

    let moved = wanted
        .captions
        .into_iter()
        .filter(|caption| !left.captions.contains(caption));
    Ok(moved
        .flat_map(|caption| {
            // An update would move the words along with the start.
            let delete = left
                .captions
                .iter()
                .any(|other| other.caption_id == caption.caption_id)
                .then_some(Operation::DeleteCaption {
                    video_id,
                    caption_id: caption.caption_id,
                });
            delete
                .into_iter()
                .chain([Operation::AddCaption { video_id, caption }])
        })
        .collect())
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
    let overlays = [
        &was.overlays,
        &video.overlays,
        &will.overlays,
        &after.overlays,
    ];
    let back = wanted(&saved.overlays, overlays, |o| o.overlay_id);
    steps.extend(restored_overlays(video_id, &back, &after.overlays));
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

/// The overlays that are there keep their order. One that comes back goes right before the next
/// saved one that is there, else right after the previous one, else on top.
fn restored_overlays(
    video_id: VideoId,
    back: &[(Option<Overlay>, Overlay)],
    after: &[Overlay],
) -> Vec<Operation> {
    let at = |order: &[Overlay], (_, item): &(Option<Overlay>, Overlay)| {
        order.iter().position(|o| o.overlay_id == item.overlay_id)
    };
    let mut order = after.to_vec();
    for (index, item) in back.iter().enumerate() {
        if let Some(position) = at(&order, item) {
            order[position] = item.1.clone();
            continue;
        }
        let next = back[index + 1..].iter().find_map(|item| at(&order, item));
        let previous = back[..index].iter().rev().find_map(|item| at(&order, item));
        let position = next.or(previous.map(|position| position + 1));
        order.insert(position.unwrap_or(order.len()), item.1.clone());
    }

    // AddOverlay puts on top: from the first one that comes back, all are added again.
    let find = |overlay: &Overlay| after.iter().find(|o| o.overlay_id == overlay.overlay_id);
    let first = order.iter().position(|overlay| find(overlay).is_none());
    let first = first.unwrap_or(order.len());
    let mut steps = Vec::new();
    for (index, overlay) in order.into_iter().enumerate() {
        let is = find(&overlay);
        if index < first {
            if is != Some(&overlay) {
                steps.push(Operation::UpdateOverlay { video_id, overlay });
            }
            continue;
        }
        if is.is_some() {
            let overlay_id = overlay.overlay_id;
            steps.push(Operation::DeleteOverlay {
                video_id,
                overlay_id,
            });
        }
        steps.push(Operation::AddOverlay { video_id, overlay });
    }

    steps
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
