use std::path::Path;

use editor_core::{Media, Project, VideoId, media_path};
use editor_media::UsedRange;
use editor_render::{clip_ticks, overlay_ticks};

/// The parts of the sources that the cut-out clips and overlays of a video show.
pub fn cut_out_ranges(folder: &Path, project: &Project, video_id: VideoId) -> Vec<UsedRange> {
    let Some(video) = project.video(video_id) else {
        return Vec::new();
    };
    // Under a transition a clip is shown past its cuts.
    let margin = video
        .clips
        .iter()
        .filter_map(|clip| clip.transition.as_ref())
        .map(|transition| transition.duration)
        .max()
        .unwrap_or(0);
    let range = |media: &Media, from, to| {
        Some(UsedRange {
            media_id: media.media_id,
            path: media_path(folder, &media.file)?,
            time_base: media.time_base,
            from,
            to,
        })
    };

    let clips = video.clips.iter().filter(|clip| clip.is_cut_out);
    let clips = clips.filter_map(|clip| {
        let media = project.media(clip.media_id)?;
        let at = |frames_in| clip_ticks(video, media, clip, frames_in);
        range(media, at(-margin), at(clip.duration - 1 + margin))
    });
    let overlays = video.overlays.iter().filter(|overlay| overlay.is_cut_out);
    let overlays = overlays.filter_map(|overlay| {
        let media = project.media(overlay.media_id)?;
        if media.is_loop() {
            return range(media, 0, (media.duration - 1).max(0));
        }
        let at = |frames_in| overlay_ticks(video, media, overlay, frames_in);
        range(media, at(0), at(overlay.duration - 1))
    });

    clips.chain(overlays).collect()
}
