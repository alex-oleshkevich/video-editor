use crate::project::{Clip, Project, Track, VideoId};

/// One clip as a model may get it: the range alone, with nothing over its picture.
pub struct SentRange {
    pub project: Project,
    /// Only a range that is heard on the timeline may leave the computer with its sound.
    pub is_heard: bool,
}

pub fn sent_range(project: &Project, video_id: VideoId, clip: &Clip) -> Option<SentRange> {
    let time_base = project.media(clip.media_id)?.time_base;
    let mut project = project.clone();
    let video = project
        .videos
        .iter_mut()
        .find(|video| video.video_id == video_id)?;
    let rate = video.frame_rate;
    // In ticks of the source.
    let shown = |clip: &Clip| {
        let frames = clip.duration * i64::from(clip.speed_percent) / 100;
        let length = time_base.micros_to_ticks(rate.frames_to_micros(frames));
        clip.source_start..clip.source_start + length
    };
    let range = shown(clip);
    // The range can be a part of a clip, or shown twice: one muted clip is enough. A freeze frame
    // has no sound to mute.
    let is_heard = video.is_clip_audible(clip)
        && video.clips.iter().all(|other| {
            let other_range = shown(other);
            other.media_id != clip.media_id
                || other.is_frozen
                || other_range.start >= range.end
                || range.start >= other_range.end
                || video.is_clip_audible(other)
        });
    video.captions.clear();
    video.titles.clear();
    video.overlays.clear();
    video.music.clear();
    // Nothing is muted here: the sound that stays on this computer goes back onto the result.
    video.tracks.main = Track::default();
    video.clips = vec![Clip {
        is_muted: false,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        transition: None,
        ..clip.clone()
    }];

    Some(SentRange { project, is_heard })
}
