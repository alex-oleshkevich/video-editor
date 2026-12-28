use crate::operation::{Edge, Operation, OperationError};
use crate::placement::{Crop, MAX_SCALE_PERCENT, MIN_SCALE_PERCENT, Placement, Target};
use crate::project::{ClipId, Overlay, Project, VideoId};

const THOUSANDTHS: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    /// The earlier clip above, the later one below.
    Stacked,
    /// The earlier clip on the left, the later one on the right.
    SideBySide,
}

/// Two clips of the main track on one screen, each filling its half: the later one lies over the
/// earlier one for as long as both have footage, and what is left of the longer one plays alone.
pub fn split_screen(
    project: &Project,
    video_id: VideoId,
    clip_ids: [ClipId; 2],
    split: Split,
) -> Result<Operation, OperationError> {
    let video = project
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))?;
    let mut placed: Vec<_> = video
        .placed_clips()
        .filter(|placed| clip_ids.contains(&placed.clip.clip_id))
        .collect();
    placed.sort_by_key(|placed| placed.start);
    let [first, second] = placed[..] else {
        return Err(OperationError::NotFound("clip"));
    };
    // An overlay has one pace and always moves.
    if second.clip.speed_percent != 100 || second.clip.is_frozen {
        return Err(OperationError::OutOfRange("speed"));
    }

    let (half, centers) = match split {
        Split::Stacked => (
            (video.width as f32, video.height as f32 / 2.0),
            [(500, 250), (500, 750)],
        ),
        Split::SideBySide => (
            (video.width as f32 / 2.0, video.height as f32),
            [(250, 500), (750, 500)],
        ),
    };
    let frame = (video.width as f32, video.height as f32);
    // The crop that gives the source the shape of a half, and the zoom that then fills it.
    let fitted = |media_id| {
        let media = project
            .media(media_id)
            .ok_or(OperationError::NotFound("media"))?;
        let source = (media.width.max(1) as f32, media.height.max(1) as f32);
        let kept = (half.0 / half.1) / (source.0 / source.1);
        let side = |share: f32| ((1.0 - share.min(1.0)) / 2.0 * THOUSANDTHS).round() as u32;
        let (across, down) = (side(kept), side(1.0 / kept));
        let crop = Crop {
            left: across,
            top: down,
            right: across,
            bottom: down,
        };
        let zoom = (half.0 / source.0).max(half.1 / source.1);

        Ok::<_, OperationError>((crop, source, zoom))
    };
    // Rounded up, so that no black line shows between the halves.
    let percent = |zoom: f32, whole: f32| {
        ((zoom / whole * 100.0 - 0.01).ceil() as u32).clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT)
    };

    let shared = first.clip.duration.min(second.clip.duration);
    let (crop, source, zoom) = fitted(first.clip.media_id)?;
    let filled = (frame.0 / source.0).max(frame.1 / source.1);
    let below = Placement {
        center_x: Some(centers[0].0),
        center_y: Some(centers[0].1),
        scale_percent: Some(percent(zoom, filled)),
        crop: Some(crop),
        is_fitted: false,
        ..first.clip.placement.unwrap_or_default()
    };

    let (crop, source, zoom) = fitted(second.clip.media_id)?;
    let fit = (frame.0 / source.0).min(frame.1 / source.1);
    let mut overlay = Overlay::new(second.clip.media_id, first.start, shared, false);
    overlay.source_start = second.clip.source_start;
    overlay.center_x = centers[1].0;
    overlay.center_y = centers[1].1;
    overlay.scale_percent = percent(zoom, fit);
    overlay.volume_percent = if second.clip.is_muted {
        0
    } else {
        second.clip.volume_percent
    };
    overlay.green_screen = second.clip.green_screen;
    overlay.is_cut_out = second.clip.is_cut_out;
    overlay.placement = Some(Placement {
        center_x: None,
        center_y: None,
        scale_percent: None,
        is_fitted: false,
        crop: Some(crop),
        ..second.clip.placement.unwrap_or_default()
    });
    overlay.fade_in = second.clip.fade_in.min(shared);
    overlay.fade_out = second.clip.fade_out.min(shared);
    overlay.is_denoised = second.clip.is_denoised;

    let mut operations = vec![Operation::AddOverlay { video_id, overlay }];
    // The later one in the list is drawn on top: stickers and memes stay over both halves.
    for above in &video.overlays {
        operations.push(Operation::DeleteOverlay {
            video_id,
            overlay_id: above.overlay_id,
        });
        operations.push(Operation::AddOverlay {
            video_id,
            overlay: above.clone(),
        });
    }
    // Cut before the frame changes, so the rest of the longer clip keeps the whole screen.
    if first.clip.duration > shared {
        operations.push(Operation::SplitClip {
            video_id,
            clip_id: first.clip.clip_id,
            at: shared,
        });
    }
    operations.push(Operation::SetPlacement {
        video_id,
        target: Target::ClipId(first.clip.clip_id),
        placement: below,
    });
    operations.push(if second.clip.duration > shared {
        Operation::TrimClip {
            video_id,
            clip_id: second.clip.clip_id,
            edge: Edge::Start,
            by: shared,
        }
    } else {
        Operation::DeleteClip {
            video_id,
            clip_id: second.clip.clip_id,
        }
    });

    Ok(Operation::Batch { operations })
}
