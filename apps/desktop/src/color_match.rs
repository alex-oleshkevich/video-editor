use std::path::Path;

use anyhow::{Context, Result, ensure};
use editor_core::{ClipId, Operation, PlacedClip, Project, Video, VideoId};
use editor_media::{PictureMeasures, auto_color, matched_color, measure_picture};

// Where in a clip its pictures are measured, in quarters of its length.
const MEASURED_QUARTERS: [i64; 3] = [1, 2, 3];

/// The "Auto" button: the color values of a clip from its own pictures. It reads the disk.
pub fn auto(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
) -> Result<Operation> {
    let video = project.video(video_id).context("the video is gone")?;
    let measured = measures(folder, project, video, placed(video, clip_id)?)?;

    Ok(Operation::SetClipColor {
        video_id,
        clip_id,
        color: auto_color(&measured),
    })
}

/// The color and the filter that make a clip look like another one. It reads the disk.
pub fn like(
    folder: &Path,
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
    like_clip_id: ClipId,
) -> Result<Operation> {
    ensure!(clip_id != like_clip_id, "give two different clips");
    let video = project.video(video_id).context("the video is gone")?;
    let like = placed(video, like_clip_id)?;
    let from = measures(folder, project, video, placed(video, clip_id)?)?;
    let target = measures(folder, project, video, like)?;

    Ok(Operation::Batch {
        operations: vec![
            Operation::SetClipColor {
                video_id,
                clip_id,
                color: matched_color(&from, &target, like.clip.color),
            },
            Operation::SetClipFilter {
                video_id,
                clip_id,
                filter: like.clip.filter,
            },
        ],
    })
}

fn placed(video: &Video, clip_id: ClipId) -> Result<PlacedClip<'_>> {
    video
        .placed_clip(clip_id)
        .context("the clip is not in the video: get_project lists the clips")
}

fn measures(
    folder: &Path,
    project: &Project,
    video: &Video,
    placed: PlacedClip,
) -> Result<PictureMeasures> {
    let clip = placed.clip;
    let media = project
        .media(clip.media_id)
        .context("the file is gone: tell the person")?;
    let path = editor_core::media_path(folder, &media.file)
        .context("the file leads outside the project: tell the person")?;
    let ticks = MEASURED_QUARTERS.map(|quarter| {
        let frames = clip.duration * quarter / 4;
        clip.source_ticks_at(frames, video.frame_rate, media.time_base)
    });

    measure_picture(&path, &ticks)
}
