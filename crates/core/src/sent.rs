use crate::project::{Clip, Project, Track, VideoId};

/// One clip as a model may get it: the range alone, with nothing over its picture.
pub struct SentRange {
    pub project: Project,
    /// Only a range that is heard on the timeline may leave the computer with its sound.
    pub is_heard: bool,
}

pub fn sent_range(project: &Project, video_id: VideoId, clip: &Clip) -> Option<SentRange> {
    let mut project = project.clone();
    let video = project
        .videos
        .iter_mut()
        .find(|video| video.video_id == video_id)?;
    let is_heard = video.is_clip_audible(clip);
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
