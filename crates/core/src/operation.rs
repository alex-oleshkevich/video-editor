use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::animation::{Camera, Keyframe, Property};
use crate::caption::{move_words, retimed_words};
use crate::cut::cut_ranges;
use crate::look::TextLook;
use crate::placement::{ClipBackground, GreenScreen, Placement, SoundItem, Target};
use crate::platform::Platform;
use crate::project::{
    Caption, CaptionId, CaptionStyle, Clip, ClipId, ColorAdjustment, Effect, Filter, MAX_TRACKS,
    Media, MediaId, MediaKind, MusicClip, MusicId, Overlay, OverlayId, Project, Title, TitleId,
    Track, TrackKind, Transition, Video, VideoId,
};
use crate::storage::{MAX_FRAME_SIDE, MIN_FRAME_SIDE};
use crate::text_animation::MAX_MOTION_SECONDS;
use crate::time::FrameRate;

pub(crate) const MIN_SPEED_PERCENT: u32 = 10;
pub(crate) const MAX_SPEED_PERCENT: u32 = 1000;
pub(crate) const MAX_VOLUME_PERCENT: u32 = 200;
const MAX_STRENGTH_PERCENT: u32 = 100;
const MAX_TRANSITION_MICROS: i64 = 3_000_000;
const COLOR_LIMIT: i32 = 100;
const MAX_MARKERS: usize = 1000;
const MAX_TRACK_NAME_CHARS: usize = 40;
const MAX_TEXT_CHARS: usize = 500;
const MIN_TITLE_SCALE_PERCENT: u32 = 20;
const MAX_TITLE_SCALE_PERCENT: u32 = 400;
const CENTER_LIMIT: i32 = 1000;
const MAX_KEYFRAMES: usize = 500;
/// A day at 60 frames a second, to either side of the start.
const MAX_KEYFRAME_AT: u64 = 24 * 60 * 60 * 60;
const MIN_OVERLAY_SCALE_PERCENT: u32 = 10;
const MAX_OVERLAY_SCALE_PERCENT: u32 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Start,
    End,
}

/// Everything a person or an agent can do to a project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Operation {
    AddMedia {
        media: Media,
    },
    AddVideo {
        video: Video,
    },
    RenameVideo {
        video_id: VideoId,
        name: String,
    },
    SetTrack {
        video_id: VideoId,
        kind: TrackKind,
        #[serde(default)]
        index: u32,
        track: Track,
    },
    /// An empty track of music or text above the others.
    AddTrack {
        video_id: VideoId,
        kind: TrackKind,
    },
    /// Takes a track of music or text away with what is on it.
    DeleteTrack {
        video_id: VideoId,
        kind: TrackKind,
        index: u32,
    },
    SetMarkers {
        video_id: VideoId,
        markers: Vec<i64>,
    },
    SetVideoFormat {
        video_id: VideoId,
        width: u32,
        height: u32,
        platform: Option<Platform>,
    },
    InsertClip {
        video_id: VideoId,
        index: usize,
        clip: Clip,
    },
    SplitClip {
        video_id: VideoId,
        clip_id: ClipId,
        /// Counted from the start of the clip.
        at: i64,
    },
    TrimClip {
        video_id: VideoId,
        clip_id: ClipId,
        edge: Edge,
        /// A positive number moves the edge to the right.
        by: i64,
    },
    MoveClip {
        video_id: VideoId,
        clip_id: ClipId,
        to_index: usize,
    },
    DeleteClip {
        video_id: VideoId,
        clip_id: ClipId,
    },
    SetClipSpeed {
        video_id: VideoId,
        clip_id: ClipId,
        speed_percent: u32,
    },
    SetClipVolume {
        video_id: VideoId,
        clip_id: ClipId,
        volume_percent: u32,
    },
    SetClipMuted {
        video_id: VideoId,
        clip_id: ClipId,
        is_muted: bool,
    },
    SetClipColor {
        video_id: VideoId,
        clip_id: ClipId,
        color: ColorAdjustment,
    },
    SetClipFilter {
        video_id: VideoId,
        clip_id: ClipId,
        filter: Option<Filter>,
    },
    SetClipEffect {
        video_id: VideoId,
        clip_id: ClipId,
        effect: Option<Effect>,
    },
    SetClipTransition {
        video_id: VideoId,
        clip_id: ClipId,
        transition: Option<Transition>,
    },
    AddMusic {
        video_id: VideoId,
        music: MusicClip,
    },
    UpdateMusic {
        video_id: VideoId,
        music: MusicClip,
    },
    SetMusicVolume {
        video_id: VideoId,
        music_id: MusicId,
        volume_percent: u32,
    },
    DeleteMusic {
        video_id: VideoId,
        music_id: MusicId,
    },
    AddCaption {
        video_id: VideoId,
        caption: Caption,
    },
    UpdateCaption {
        video_id: VideoId,
        caption: Caption,
    },
    DeleteCaption {
        video_id: VideoId,
        caption_id: CaptionId,
    },
    SetCaptionStyle {
        video_id: VideoId,
        style: CaptionStyle,
        /// Choosing a style drops the old look; this is the new one.
        look: TextLook,
    },
    AddTitle {
        video_id: VideoId,
        title: Title,
    },
    UpdateTitle {
        video_id: VideoId,
        title: Title,
    },
    DeleteTitle {
        video_id: VideoId,
        title_id: TitleId,
    },
    AddOverlay {
        video_id: VideoId,
        overlay: Overlay,
    },
    UpdateOverlay {
        video_id: VideoId,
        overlay: Overlay,
    },
    DeleteOverlay {
        video_id: VideoId,
        overlay_id: OverlayId,
    },
    /// For an overlay the center and size go to its own fields; a value left out stays.
    SetPlacement {
        video_id: VideoId,
        target: Target,
        placement: Placement,
    },
    SetGreenScreen {
        video_id: VideoId,
        target: Target,
        green_screen: Option<GreenScreen>,
    },
    SetClipBackground {
        video_id: VideoId,
        clip_id: ClipId,
        background: Option<ClipBackground>,
    },
    /// All the keyframes of a clip or an overlay, in place of the ones it had.
    SetKeyframes {
        video_id: VideoId,
        target: Target,
        keyframes: Vec<Keyframe>,
    },
    SetClipCamera {
        video_id: VideoId,
        clip_id: ClipId,
        camera: Option<Camera>,
    },
    SetFade {
        video_id: VideoId,
        item: SoundItem,
        fade_in: i64,
        fade_out: i64,
    },
    /// Takes stretches of the video out, each `(from, to)` in frames as the video is now.
    CutRanges {
        video_id: VideoId,
        ranges: Vec<(i64, i64)>,
    },
    /// Several operations as one step of the history. All of them are done, or none.
    Batch {
        operations: Vec<Operation>,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OperationError {
    #[error("{0} is not in the project")]
    NotFound(&'static str),
    #[error("{0} is outside the allowed range")]
    OutOfRange(&'static str),
    #[error("the media kind does not fit here")]
    WrongMediaKind,
    #[error("one batch can change only one video")]
    SeveralVideos,
    #[error("the {} track number {} is locked, and only the person can unlock it", .0.name(), .1 + 1)]
    LockedTrack(TrackKind, u32),
}

impl Operation {
    /// The locked track this would change, if any.
    pub fn locked_track(&self, video: &Video) -> Option<(TrackKind, u32)> {
        let of_target = |target: &Target| match target {
            Target::ClipId(_) => TrackKind::Main,
            Target::OverlayId(_) => TrackKind::Overlays,
        };
        let locked = |kind: TrackKind, index: u32| {
            let is_locked = video.tracks.get(kind, index).is_locked;
            is_locked.then_some((kind, index))
        };
        let of_music = |music_id: &MusicId| {
            let music = video.music.iter().find(|music| music.music_id == *music_id);
            music.and_then(|music| locked(TrackKind::Music, music.track))
        };
        let of_title = |title_id: &TitleId| {
            let title = video
                .titles
                .iter()
                .find(|title| title.title_id == *title_id);
            title.and_then(|title| locked(TrackKind::Text, title.track))
        };
        let kind = match self {
            Self::AddMusic { music, .. } => return locked(TrackKind::Music, music.track),
            Self::UpdateMusic { music, .. } => {
                return locked(TrackKind::Music, music.track).or_else(|| of_music(&music.music_id));
            }
            Self::SetMusicVolume { music_id, .. } | Self::DeleteMusic { music_id, .. } => {
                return of_music(music_id);
            }
            Self::AddTitle { title, .. } => return locked(TrackKind::Text, title.track),
            Self::UpdateTitle { title, .. } => {
                return locked(TrackKind::Text, title.track).or_else(|| of_title(&title.title_id));
            }
            Self::DeleteTitle { title_id, .. } => return of_title(title_id),
            Self::DeleteTrack { kind, index, .. } => return locked(*kind, *index),
            // A cut also moves or trims what sits on the other tracks after its first range.
            Self::CutRanges { ranges, .. } => {
                let from = ranges.iter().map(|&(start, _)| start).min()?;
                let music = video.music.iter();
                let titles = video.titles.iter();
                let overlays = video.overlays.iter();
                let captions = video.captions.iter();
                let mut items = music
                    .map(|m| (TrackKind::Music, m.track, m.start + m.duration))
                    .chain(titles.map(|t| (TrackKind::Text, t.track, t.start + t.duration)))
                    .chain(overlays.map(|o| (TrackKind::Overlays, 0, o.start + o.duration)))
                    .chain(captions.map(|c| (TrackKind::Captions, 0, c.start + c.duration)));
                return locked(TrackKind::Main, 0).or_else(|| {
                    items.find_map(|(kind, index, end)| locked(kind, index).filter(|_| end > from))
                });
            }
            Self::AddCaption { .. }
            | Self::UpdateCaption { .. }
            | Self::DeleteCaption { .. }
            | Self::SetCaptionStyle { .. } => TrackKind::Captions,
            Self::InsertClip { .. }
            | Self::SplitClip { .. }
            | Self::TrimClip { .. }
            | Self::MoveClip { .. }
            | Self::DeleteClip { .. }
            | Self::SetClipSpeed { .. }
            | Self::SetClipVolume { .. }
            | Self::SetClipMuted { .. }
            | Self::SetClipColor { .. }
            | Self::SetClipFilter { .. }
            | Self::SetClipEffect { .. }
            | Self::SetClipTransition { .. }
            | Self::SetClipBackground { .. }
            | Self::SetClipCamera { .. } => TrackKind::Main,
            Self::AddOverlay { .. } | Self::UpdateOverlay { .. } | Self::DeleteOverlay { .. } => {
                TrackKind::Overlays
            }
            Self::SetPlacement { target, .. }
            | Self::SetGreenScreen { target, .. }
            | Self::SetKeyframes { target, .. } => of_target(target),
            Self::SetFade { item, .. } => match item {
                SoundItem::ClipId(_) => TrackKind::Main,
                SoundItem::OverlayId(_) => TrackKind::Overlays,
                SoundItem::MusicId(music_id) => return of_music(music_id),
            },
            Self::Batch { operations } => {
                return operations
                    .iter()
                    .find_map(|operation| operation.locked_track(video));
            }
            Self::AddMedia { .. }
            | Self::AddVideo { .. }
            | Self::RenameVideo { .. }
            | Self::SetTrack { .. }
            | Self::AddTrack { .. }
            | Self::SetMarkers { .. }
            | Self::SetVideoFormat { .. } => return None,
        };

        locked(kind, 0)
    }

    /// The video this changes, or `None` when it only adds something to the project.
    pub fn video_id(&self) -> Result<Option<VideoId>, OperationError> {
        match self {
            Self::AddMedia { .. } | Self::AddVideo { .. } => Ok(None),
            Self::RenameVideo { video_id, .. }
            | Self::SetTrack { video_id, .. }
            | Self::AddTrack { video_id, .. }
            | Self::DeleteTrack { video_id, .. }
            | Self::UpdateMusic { video_id, .. }
            | Self::SetMarkers { video_id, .. }
            | Self::SetVideoFormat { video_id, .. }
            | Self::InsertClip { video_id, .. }
            | Self::SplitClip { video_id, .. }
            | Self::CutRanges { video_id, .. }
            | Self::TrimClip { video_id, .. }
            | Self::MoveClip { video_id, .. }
            | Self::DeleteClip { video_id, .. }
            | Self::SetClipSpeed { video_id, .. }
            | Self::SetClipVolume { video_id, .. }
            | Self::SetClipMuted { video_id, .. }
            | Self::SetClipColor { video_id, .. }
            | Self::SetClipFilter { video_id, .. }
            | Self::SetClipEffect { video_id, .. }
            | Self::SetClipTransition { video_id, .. }
            | Self::AddMusic { video_id, .. }
            | Self::SetMusicVolume { video_id, .. }
            | Self::DeleteMusic { video_id, .. }
            | Self::AddCaption { video_id, .. }
            | Self::UpdateCaption { video_id, .. }
            | Self::DeleteCaption { video_id, .. }
            | Self::SetCaptionStyle { video_id, .. }
            | Self::AddTitle { video_id, .. }
            | Self::UpdateTitle { video_id, .. }
            | Self::DeleteTitle { video_id, .. }
            | Self::AddOverlay { video_id, .. }
            | Self::UpdateOverlay { video_id, .. }
            | Self::DeleteOverlay { video_id, .. }
            | Self::SetPlacement { video_id, .. }
            | Self::SetGreenScreen { video_id, .. }
            | Self::SetClipBackground { video_id, .. }
            | Self::SetKeyframes { video_id, .. }
            | Self::SetClipCamera { video_id, .. }
            | Self::SetFade { video_id, .. } => Ok(Some(*video_id)),
            Self::Batch { operations } => {
                let mut only = None;
                for operation in operations {
                    let video_id = operation.video_id()?;
                    if only.is_some() && video_id.is_some() && video_id != only {
                        return Err(OperationError::SeveralVideos);
                    }
                    only = only.or(video_id);
                }
                Ok(only)
            }
        }
    }

    pub fn apply(&self, project: &mut Project) -> Result<(), OperationError> {
        match self {
            Self::AddMedia { media } => project.media.push(media.clone()),
            Self::AddVideo { video } => project.videos.push(video.clone()),
            Self::RenameVideo { video_id, name } => {
                video_mut(project, *video_id)?.name = checked_text(name)?;
            }
            Self::SetMarkers { video_id, markers } => {
                if markers.len() > MAX_MARKERS || markers.iter().any(|frame| *frame < 0) {
                    return Err(OperationError::OutOfRange("markers"));
                }
                let mut markers = markers.clone();
                markers.sort_unstable();
                markers.dedup();
                video_mut(project, *video_id)?.markers = markers;
            }
            Self::SetTrack {
                video_id,
                kind,
                index,
                track,
            } => set_track(video_mut(project, *video_id)?, *kind, *index, track)?,
            Self::AddTrack { video_id, kind } => add_track(video_mut(project, *video_id)?, *kind)?,
            Self::DeleteTrack {
                video_id,
                kind,
                index,
            } => delete_track(video_mut(project, *video_id)?, *kind, *index)?,
            Self::UpdateMusic { video_id, music } => update_music(project, *video_id, music)?,
            Self::SetVideoFormat {
                video_id,
                width,
                height,
                platform,
            } => {
                // Encoders take even sides only.
                let is_valid = |side: u32| {
                    (MIN_FRAME_SIDE..=MAX_FRAME_SIDE).contains(&side) && side.is_multiple_of(2)
                };
                if !is_valid(*width) || !is_valid(*height) {
                    return Err(OperationError::OutOfRange("frame size"));
                }
                let video = video_mut(project, *video_id)?;
                (video.width, video.height, video.platform) = (*width, *height, *platform);
            }
            Self::InsertClip {
                video_id,
                index,
                clip,
            } => insert_clip(project, *video_id, *index, clip)?,
            Self::SplitClip {
                video_id,
                clip_id,
                at,
            } => split_clip(project, *video_id, *clip_id, *at)?,
            Self::TrimClip {
                video_id,
                clip_id,
                edge,
                by,
            } => trim_clip(project, *video_id, *clip_id, *edge, *by)?,
            Self::MoveClip {
                video_id,
                clip_id,
                to_index,
            } => {
                let video = video_mut(project, *video_id)?;
                let index = clip_index(video, *clip_id)?;
                if *to_index >= video.clips.len() {
                    return Err(OperationError::OutOfRange("index"));
                }

                edit_clips(video, |clips| {
                    let clip = clips.remove(index);
                    clips.insert(*to_index, clip);
                });
            }
            Self::DeleteClip { video_id, clip_id } => {
                let video = video_mut(project, *video_id)?;
                let index = clip_index(video, *clip_id)?;

                edit_clips(video, |clips| {
                    clips.remove(index);
                });
            }
            Self::SetClipSpeed {
                video_id,
                clip_id,
                speed_percent,
            } => set_clip_speed(project, *video_id, *clip_id, *speed_percent)?,
            Self::SetClipVolume {
                video_id,
                clip_id,
                volume_percent,
            } => {
                clip_mut(project, *video_id, *clip_id)?.volume_percent =
                    checked_volume(*volume_percent)?;
            }
            Self::SetClipMuted {
                video_id,
                clip_id,
                is_muted,
            } => clip_mut(project, *video_id, *clip_id)?.is_muted = *is_muted,
            Self::SetClipColor {
                video_id,
                clip_id,
                color,
            } => {
                clip_mut(project, *video_id, *clip_id)?.color = checked_color(*color)?;
            }
            Self::SetClipFilter {
                video_id,
                clip_id,
                filter,
            } => {
                checked_filter(*filter)?;
                clip_mut(project, *video_id, *clip_id)?.filter = *filter;
            }
            Self::SetClipEffect {
                video_id,
                clip_id,
                effect,
            } => {
                checked_effect(*effect)?;
                clip_mut(project, *video_id, *clip_id)?.effect = *effect;
            }
            Self::SetClipTransition {
                video_id,
                clip_id,
                transition,
            } => {
                checked_transition(*transition, video(project, *video_id)?.frame_rate)?;
                clip_mut(project, *video_id, *clip_id)?.transition = *transition;
            }
            Self::AddMusic { video_id, music } => add_music(project, *video_id, music)?,
            Self::SetMusicVolume {
                video_id,
                music_id,
                volume_percent,
            } => {
                let video = video_mut(project, *video_id)?;
                let music = video
                    .music
                    .iter_mut()
                    .find(|music| music.music_id == *music_id)
                    .ok_or(OperationError::NotFound("music"))?;
                music.volume_percent = checked_volume(*volume_percent)?;
            }
            Self::DeleteMusic { video_id, music_id } => {
                let music = &mut video_mut(project, *video_id)?.music;
                remove_first(music, "music", |music| music.music_id == *music_id)?;
            }
            Self::AddCaption { video_id, caption } => {
                checked_text(&caption.text)?;
                caption.look.as_ref().map_or(Ok(()), checked_look)?;
                let video = video_mut(project, *video_id)?;
                checked_span(video, caption.start, caption.duration)?;

                let index = video
                    .captions
                    .partition_point(|other| other.start < caption.start);
                video.captions.insert(index, caption.clone());
            }
            Self::UpdateCaption { video_id, caption } => {
                let text = checked_text(&caption.text)?;
                caption.look.as_ref().map_or(Ok(()), checked_look)?;
                let video = video_mut(project, *video_id)?;
                checked_span(video, caption.start, caption.duration)?;

                let current = video
                    .captions
                    .iter_mut()
                    .find(|current| current.caption_id == caption.caption_id)
                    .ok_or(OperationError::NotFound("caption"))?;
                let words = if text == current.text {
                    let mut words = caption.words.clone();
                    // A start moved alone leaves the sound where it was.
                    let end = |caption: &Caption| caption.start + caption.duration;
                    if end(current) == end(caption) {
                        move_words(&mut words, 1, 1, caption.start - current.start);
                    }
                    words
                } else {
                    retimed_words(&current.words, &text)
                };
                *current = Caption {
                    text,
                    words,
                    ..caption.clone()
                };
                video.captions.sort_by_key(|caption| caption.start);
            }
            Self::DeleteCaption {
                video_id,
                caption_id,
            } => {
                let captions = &mut video_mut(project, *video_id)?.captions;
                remove_first(captions, "caption", |caption| {
                    caption.caption_id == *caption_id
                })?;
            }
            Self::SetCaptionStyle {
                video_id,
                style,
                look,
            } => {
                checked_look(look)?;
                let video = video_mut(project, *video_id)?;
                video.caption_style = *style;
                video.caption_look = look.clone();
            }
            Self::AddTitle { video_id, title } => {
                let video = video_mut(project, *video_id)?;
                checked_title(video, title)?;
                video.titles.push(title.clone());
            }
            Self::UpdateTitle { video_id, title } => {
                let video = video_mut(project, *video_id)?;
                checked_title(video, title)?;

                let current = video
                    .titles
                    .iter_mut()
                    .find(|current| current.title_id == title.title_id)
                    .ok_or(OperationError::NotFound("title"))?;
                *current = title.clone();
            }
            Self::DeleteTitle { video_id, title_id } => {
                let titles = &mut video_mut(project, *video_id)?.titles;
                remove_first(titles, "title", |title| title.title_id == *title_id)?;
            }
            Self::AddOverlay { video_id, overlay } => {
                let media = media(project, overlay.media_id)?;
                checked_overlay(video(project, *video_id)?, media, overlay)?;
                checked_overlay_source(video(project, *video_id)?, media, overlay)?;
                video_mut(project, *video_id)?
                    .overlays
                    .push(overlay.clone());
            }
            Self::UpdateOverlay { video_id, overlay } => {
                let media = media(project, overlay.media_id)?;
                let video = video(project, *video_id)?;
                let index = video
                    .overlays
                    .iter()
                    .position(|current| current.overlay_id == overlay.overlay_id)
                    .ok_or(OperationError::NotFound("overlay"))?;
                checked_overlay(video, media, overlay)?;

                // A slower clip can stretch an overlay past its source; it can still be moved.
                let current = &video.overlays[index];
                if (current.media_id, current.duration, current.source_start)
                    != (overlay.media_id, overlay.duration, overlay.source_start)
                {
                    checked_overlay_source(video, media, overlay)?;
                }
                video_mut(project, *video_id)?.overlays[index] = overlay.clone();
            }
            Self::DeleteOverlay {
                video_id,
                overlay_id,
            } => {
                let overlays = &mut video_mut(project, *video_id)?.overlays;
                remove_first(overlays, "overlay", |overlay| {
                    overlay.overlay_id == *overlay_id
                })?;
            }
            Self::SetPlacement {
                video_id,
                target,
                placement,
            } => set_placement(project, *video_id, *target, *placement)?,
            Self::SetGreenScreen {
                video_id,
                target,
                green_screen,
            } => {
                checked_green_screen(*green_screen)?;
                match *target {
                    Target::ClipId(clip_id) => {
                        clip_mut(project, *video_id, clip_id)?.green_screen = *green_screen;
                    }
                    Target::OverlayId(overlay_id) => {
                        overlay_mut(project, *video_id, overlay_id)?.green_screen = *green_screen;
                    }
                }
            }
            Self::SetClipBackground {
                video_id,
                clip_id,
                background,
            } => {
                checked_background(project, *background)?;
                clip_mut(project, *video_id, *clip_id)?.background = *background;
            }
            Self::SetKeyframes {
                video_id,
                target,
                keyframes,
            } => {
                if let Some(name) = bad_keyframes(keyframes, *target) {
                    return Err(OperationError::OutOfRange(name));
                }
                match *target {
                    Target::ClipId(clip_id) => {
                        clip_mut(project, *video_id, clip_id)?.keyframes = keyframes.clone();
                    }
                    Target::OverlayId(overlay_id) => {
                        overlay_mut(project, *video_id, overlay_id)?.keyframes = keyframes.clone();
                    }
                }
            }
            Self::SetClipCamera {
                video_id,
                clip_id,
                camera,
            } => {
                if camera.is_some_and(|camera| camera.strength_percent > MAX_STRENGTH_PERCENT) {
                    return Err(OperationError::OutOfRange("camera strength"));
                }
                clip_mut(project, *video_id, *clip_id)?.camera = *camera;
            }
            Self::SetFade {
                video_id,
                item,
                fade_in,
                fade_out,
            } => set_fade(project, *video_id, *item, (*fade_in, *fade_out))?,
            Self::CutRanges { video_id, ranges } => {
                let mut changed = video(project, *video_id)?.clone();
                let shift = |clip: &mut Clip, by| move_keyframes(&mut clip.keyframes, (1, 1), by);
                if !cut_ranges(project, &mut changed, ranges, shift) {
                    return Err(OperationError::OutOfRange("cut"));
                }
                *video_mut(project, *video_id)? = changed;
            }
            Self::Batch { operations } => {
                let mut changed = project.clone();
                for operation in operations {
                    operation.apply(&mut changed)?;
                }
                *project = changed;
            }
        }

        Ok(())
    }
}

fn insert_clip(
    project: &mut Project,
    video_id: VideoId,
    index: usize,
    clip: &Clip,
) -> Result<(), OperationError> {
    let media = media(project, clip.media_id)?;
    if media.kind == MediaKind::Audio {
        return Err(OperationError::WrongMediaKind);
    }

    let video = video(project, video_id)?;
    if index > video.clips.len() {
        return Err(OperationError::OutOfRange("index"));
    }
    if clip.duration < 1 || !fits_source(video, media, clip) {
        return Err(OperationError::OutOfRange("duration"));
    }
    checked_volume(clip.volume_percent)?;
    checked_color(clip.color)?;
    checked_effect(clip.effect)?;
    checked_transition(clip.transition, video.frame_rate)?;
    checked_placement(clip.placement)?;
    checked_green_screen(clip.green_screen)?;
    checked_background(project, clip.background)?;
    if let Some(name) = bad_keyframes(&clip.keyframes, Target::ClipId(clip.clip_id)) {
        return Err(OperationError::OutOfRange(name));
    }
    checked_fades((clip.fade_in, clip.fade_out), clip.duration)?;

    let is_first_video = media.kind == MediaKind::Video
        && video.has_default_frame()
        && project.source_frame(video).is_none();
    let frame = is_first_video.then(|| media.frame());

    let video = video_mut(project, video_id)?;
    if let Some((width, height)) = frame {
        (video.width, video.height) = (width, height);
    }
    edit_clips(video, |clips| clips.insert(index, clip.clone()));

    Ok(())
}

fn split_clip(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    at: i64,
) -> Result<(), OperationError> {
    let (index, clip) = find_clip(project, video_id, clip_id)?;
    if at < 1 || at >= clip.duration {
        return Err(OperationError::OutOfRange("split position"));
    }

    let time_base = media(project, clip.media_id)?.time_base;
    let video = video_mut(project, video_id)?;
    let second_half = Clip {
        clip_id: ClipId::new(),
        source_start: clip.source_ticks_at(at, video.frame_rate, time_base),
        duration: clip.duration - at,
        fade_in: 0,
        ..clip
    };
    let mut second_half = second_half;
    // Both halves keep every keyframe, so the move goes on across the cut as it did.
    move_keyframes(&mut second_half.keyframes, (1, 1), at);

    video.clips[index].duration = at;
    video.clips[index].fade_out = 0;
    video.clips[index].transition = None;
    video.clips.insert(index + 1, second_half);

    Ok(())
}

fn trim_clip(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    edge: Edge,
    by: i64,
) -> Result<(), OperationError> {
    let (index, mut clip) = find_clip(project, video_id, clip_id)?;
    let media = media(project, clip.media_id)?;
    let video = video(project, video_id)?;

    match edge {
        Edge::Start => {
            move_keyframes(&mut clip.keyframes, (1, 1), by);
            if media.kind != MediaKind::Image && !clip.is_frozen {
                clip.source_start = clip.source_ticks_at(by, video.frame_rate, media.time_base);
            }
            clip.duration -= by;
        }
        Edge::End => clip.duration += by,
    }
    if clip.duration < 1 || clip.source_start < 0 || !fits_source(video, media, &clip) {
        return Err(OperationError::OutOfRange("trim"));
    }

    let head_trim = match edge {
        Edge::Start => by,
        Edge::End => 0,
    };
    if head_trim > 0 {
        cut_overlay_heads(project, video_id, clip_id, head_trim)?;
    }
    let video = video_mut(project, video_id)?;
    edit_clips_with_head_trim(video, Some((clip_id, head_trim)), |clips| {
        clips[index] = clip;
    });

    Ok(())
}

/// An overlay that starts in the cut part of a clip loses its start, so its source moves on.
fn cut_overlay_heads(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    by: i64,
) -> Result<(), OperationError> {
    let time_bases: Vec<_> = project
        .media
        .iter()
        .filter(|media| media.kind == MediaKind::Video)
        .map(|media| (media.media_id, media.time_base))
        .collect();
    let video = video_mut(project, video_id)?;
    let start = video
        .placed_clip(clip_id)
        .ok_or(OperationError::NotFound("clip"))?
        .start;
    let frame_rate = video.frame_rate;

    for overlay in &mut video.overlays {
        let time_base = time_bases
            .iter()
            .find(|(media_id, _)| *media_id == overlay.media_id);
        if let Some((_, time_base)) = time_base
            && (start..start + by).contains(&overlay.start)
        {
            let cut = start + by - overlay.start;
            overlay.source_start += time_base.ticks_of_frames(cut, frame_rate, 100);
        }
    }

    Ok(())
}

fn set_clip_speed(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    speed_percent: u32,
) -> Result<(), OperationError> {
    if !(MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT).contains(&speed_percent) {
        return Err(OperationError::OutOfRange("speed"));
    }

    let (index, clip) = find_clip(project, video_id, clip_id)?;
    if media(project, clip.media_id)?.kind == MediaKind::Image {
        return Err(OperationError::WrongMediaKind);
    }

    let duration = clip.duration * i64::from(clip.speed_percent) / i64::from(speed_percent);
    let video = video_mut(project, video_id)?;
    edit_clips(video, |clips| {
        let clip = &mut clips[index];
        let stretch = (duration.max(1), clip.duration);
        move_keyframes(&mut clip.keyframes, stretch, 0);
        clip.speed_percent = speed_percent;
        clip.duration = duration.max(1);
    });

    Ok(())
}

fn set_track(
    video: &mut Video,
    kind: TrackKind,
    index: u32,
    track: &Track,
) -> Result<(), OperationError> {
    let has_several = matches!(kind, TrackKind::Music | TrackKind::Text);
    if index >= if has_several { MAX_TRACKS } else { 1 } {
        return Err(OperationError::OutOfRange("track"));
    }
    if track.name.chars().count() > MAX_TRACK_NAME_CHARS {
        return Err(OperationError::OutOfRange("track name"));
    }
    if track.volume_percent != 100 && kind != TrackKind::Music {
        return Err(OperationError::OutOfRange("track volume"));
    }
    checked_volume(track.volume_percent)?;
    video.tracks.set(kind, index, track.clone());

    Ok(())
}

fn add_track(video: &mut Video, kind: TrackKind) -> Result<(), OperationError> {
    let count = video.track_count(kind);
    let tracks = video
        .tracks
        .list_mut(kind)
        .filter(|_| count < MAX_TRACKS)
        .ok_or(OperationError::OutOfRange("track"))?;
    tracks.resize_with(count as usize + 1, Track::default);

    Ok(())
}

/// The tracks above move down a row.
fn delete_track(video: &mut Video, kind: TrackKind, index: u32) -> Result<(), OperationError> {
    if index >= video.track_count(kind) {
        return Err(OperationError::NotFound("the track"));
    }
    let tracks = video
        .tracks
        .list_mut(kind)
        .ok_or(OperationError::OutOfRange("track"))?;
    if (index as usize) < tracks.len() {
        tracks.remove(index as usize);
    }

    let below = |track: &mut u32| {
        if *track > index {
            *track -= 1;
        }
    };
    if kind == TrackKind::Music {
        video.music.retain(|music| music.track != index);
        video
            .music
            .iter_mut()
            .for_each(|music| below(&mut music.track));
    } else {
        video.titles.retain(|title| title.track != index);
        video
            .titles
            .iter_mut()
            .for_each(|title| below(&mut title.track));
    }

    Ok(())
}

fn checked_music(project: &Project, music: &MusicClip) -> Result<(), OperationError> {
    if !media(project, music.media_id)?.has_audio {
        return Err(OperationError::WrongMediaKind);
    }
    if music.track >= MAX_TRACKS {
        return Err(OperationError::OutOfRange("track"));
    }
    checked_volume(music.volume_percent)?;

    Ok(())
}

fn add_music(
    project: &mut Project,
    video_id: VideoId,
    music: &MusicClip,
) -> Result<(), OperationError> {
    checked_music(project, music)?;

    let video = video_mut(project, video_id)?;
    checked_span(video, music.start, music.duration)?;
    video.music.push(music.clone());

    Ok(())
}

fn update_music(
    project: &mut Project,
    video_id: VideoId,
    music: &MusicClip,
) -> Result<(), OperationError> {
    checked_music(project, music)?;
    if music.source_start < 0 {
        return Err(OperationError::OutOfRange("music start"));
    }

    let video = video_mut(project, video_id)?;
    checked_span(video, music.start, music.duration)?;
    let changed = video
        .music
        .iter_mut()
        .find(|old| old.music_id == music.music_id)
        .ok_or(OperationError::NotFound("the music"))?;
    *changed = music.clone();

    Ok(())
}

fn edit_clips(video: &mut Video, edit: impl FnOnce(&mut Vec<Clip>)) {
    edit_clips_with_head_trim(video, None, edit);
}

/// Captions, titles and overlays stay on the picture they were put on: they move with their clip and go
/// away with it.
fn edit_clips_with_head_trim(
    video: &mut Video,
    head_trim: Option<(ClipId, i64)>,
    edit: impl FnOnce(&mut Vec<Clip>),
) {
    let before = clip_spans(video);
    edit(&mut video.clips);
    let after = clip_spans(video);

    let moved = |start: i64, duration: i64| -> Option<Moved> {
        let old = before.iter().find(|span| span.contains(start))?;
        let new = after.iter().find(|span| span.clip_id == old.clip_id)?;

        if old.speed_percent != new.speed_percent {
            let offset = (start - old.start) * new.duration / old.duration;
            return Some(Moved {
                start: new.start + offset,
                duration: (duration * new.duration / old.duration).max(1),
                stretch: (new.duration, old.duration),
                cut: 0,
            });
        }

        let trimmed = head_trim
            .filter(|(clip_id, _)| *clip_id == old.clip_id)
            .map_or(0, |(_, by)| by);
        let offset = start - old.start - trimmed;
        let cut = (-offset).max(0);
        if offset >= new.duration || duration <= cut {
            return None;
        }

        Some(Moved {
            start: new.start + offset.max(0),
            duration: duration - cut,
            stretch: (1, 1),
            cut,
        })
    };

    let end = video.duration();
    video.captions.retain_mut(|caption| {
        let Some((numerator, denominator, cut)) =
            move_span(moved, end, &mut caption.start, &mut caption.duration)
        else {
            return false;
        };
        move_words(&mut caption.words, numerator, denominator, cut);
        true
    });
    video.captions.sort_by_key(|caption| caption.start);
    video
        .titles
        .retain_mut(|title| move_span(moved, end, &mut title.start, &mut title.duration).is_some());
    video.overlays.retain_mut(|overlay| {
        let Some((numerator, denominator, cut)) =
            move_span(moved, end, &mut overlay.start, &mut overlay.duration)
        else {
            return false;
        };
        move_keyframes(&mut overlay.keyframes, (numerator, denominator), cut);
        true
    });
}

/// Times inside an item are stretched with it, and then lose what was cut off its head.
fn move_keyframes(keyframes: &mut [Keyframe], (numerator, denominator): (i64, i64), cut: i64) {
    for keyframe in keyframes {
        keyframe.at = keyframe.at.saturating_mul(numerator) / denominator.max(1) - cut;
    }
}

struct Moved {
    start: i64,
    duration: i64,
    /// What the times inside the span are stretched by, and then how much of its head is cut.
    stretch: (i64, i64),
    cut: i64,
}

/// `None` when the span has nothing left to stay on.
fn move_span(
    moved: impl Fn(i64, i64) -> Option<Moved>,
    end: i64,
    start: &mut i64,
    duration: &mut i64,
) -> Option<(i64, i64, i64)> {
    let new = moved(*start, *duration)?;

    *start = new.start;
    *duration = new.duration.min(end - new.start);
    Some((new.stretch.0, new.stretch.1, new.cut))
}

struct ClipSpan {
    clip_id: ClipId,
    start: i64,
    duration: i64,
    speed_percent: u32,
}

impl ClipSpan {
    fn contains(&self, frame: i64) -> bool {
        (self.start..self.start + self.duration).contains(&frame)
    }
}

fn clip_spans(video: &Video) -> Vec<ClipSpan> {
    video
        .placed_clips()
        .map(|placed| ClipSpan {
            clip_id: placed.clip.clip_id,
            start: placed.start,
            duration: placed.clip.duration,
            speed_percent: placed.clip.speed_percent,
        })
        .collect()
}

fn fits_source(video: &Video, media: &Media, clip: &Clip) -> bool {
    if media.kind == MediaKind::Image {
        return true;
    }

    let last_frame = clip.source_ticks_at(clip.duration - 1, video.frame_rate, media.time_base);
    clip.source_start >= 0 && last_frame < media.duration
}

fn media(project: &Project, media_id: MediaId) -> Result<&Media, OperationError> {
    project
        .media(media_id)
        .ok_or(OperationError::NotFound("media"))
}

fn video(project: &Project, video_id: VideoId) -> Result<&Video, OperationError> {
    project
        .video(video_id)
        .ok_or(OperationError::NotFound("video"))
}

fn video_mut(project: &mut Project, video_id: VideoId) -> Result<&mut Video, OperationError> {
    project
        .videos
        .iter_mut()
        .find(|video| video.video_id == video_id)
        .ok_or(OperationError::NotFound("video"))
}

fn clip_index(video: &Video, clip_id: ClipId) -> Result<usize, OperationError> {
    video
        .clips
        .iter()
        .position(|clip| clip.clip_id == clip_id)
        .ok_or(OperationError::NotFound("clip"))
}

fn find_clip(
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
) -> Result<(usize, Clip), OperationError> {
    let video = video(project, video_id)?;
    let index = clip_index(video, clip_id)?;

    Ok((index, video.clips[index].clone()))
}

fn clip_mut(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
) -> Result<&mut Clip, OperationError> {
    let video = video_mut(project, video_id)?;
    let index = clip_index(video, clip_id)?;

    Ok(&mut video.clips[index])
}

fn overlay_mut(
    project: &mut Project,
    video_id: VideoId,
    overlay_id: OverlayId,
) -> Result<&mut Overlay, OperationError> {
    video_mut(project, video_id)?
        .overlays
        .iter_mut()
        .find(|overlay| overlay.overlay_id == overlay_id)
        .ok_or(OperationError::NotFound("overlay"))
}

fn remove_first<T>(
    items: &mut Vec<T>,
    what: &'static str,
    matches: impl Fn(&T) -> bool,
) -> Result<(), OperationError> {
    let index = items
        .iter()
        .position(matches)
        .ok_or(OperationError::NotFound(what))?;
    items.remove(index);

    Ok(())
}

fn checked_volume(volume_percent: u32) -> Result<u32, OperationError> {
    if volume_percent > MAX_VOLUME_PERCENT {
        return Err(OperationError::OutOfRange("volume"));
    }
    Ok(volume_percent)
}

fn checked_color(color: ColorAdjustment) -> Result<ColorAdjustment, OperationError> {
    let values = [
        color.brightness,
        color.contrast,
        color.saturation,
        color.temperature,
        color.exposure,
        color.highlights,
        color.shadows,
        color.whites,
        color.blacks,
        color.tint,
        color.vibrance,
        color.fade,
    ];
    if values.iter().any(|value| value.abs() > COLOR_LIMIT) {
        return Err(OperationError::OutOfRange("color"));
    }
    Ok(color)
}

fn checked_filter(filter: Option<Filter>) -> Result<(), OperationError> {
    if filter.is_some_and(|filter| filter.strength_percent > MAX_STRENGTH_PERCENT) {
        return Err(OperationError::OutOfRange("filter strength"));
    }
    Ok(())
}

fn checked_effect(effect: Option<Effect>) -> Result<(), OperationError> {
    if effect.is_some_and(|effect| effect.strength_percent > MAX_STRENGTH_PERCENT) {
        return Err(OperationError::OutOfRange("effect strength"));
    }
    Ok(())
}

fn checked_transition(
    transition: Option<Transition>,
    frame_rate: FrameRate,
) -> Result<(), OperationError> {
    let longest = frame_rate.micros_to_frames(MAX_TRANSITION_MICROS);
    if transition.is_some_and(|transition| !(1..=longest).contains(&transition.duration)) {
        return Err(OperationError::OutOfRange("transition length"));
    }
    Ok(())
}

fn checked_text(text: &str) -> Result<String, OperationError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return Err(OperationError::OutOfRange("text"));
    }
    Ok(text.to_owned())
}

fn checked_look(look: &TextLook) -> Result<(), OperationError> {
    match look.bad_value() {
        Some(name) => Err(OperationError::OutOfRange(name)),
        None => Ok(()),
    }
}

fn checked_span(video: &Video, start: i64, duration: i64) -> Result<(), OperationError> {
    if start < 0 || duration < 1 || start.saturating_add(duration) > video.duration() {
        return Err(OperationError::OutOfRange("position"));
    }
    Ok(())
}

fn checked_title(video: &Video, title: &Title) -> Result<(), OperationError> {
    checked_text(&title.text)?;
    checked_look(&title.look)?;
    checked_span(video, title.start, title.duration)?;
    if title.track >= MAX_TRACKS {
        return Err(OperationError::OutOfRange("track"));
    }

    let center = 0..=CENTER_LIMIT;
    if !center.contains(&title.center_x) || !center.contains(&title.center_y) {
        return Err(OperationError::OutOfRange("title position"));
    }
    if !(MIN_TITLE_SCALE_PERCENT..=MAX_TITLE_SCALE_PERCENT).contains(&title.scale_percent) {
        return Err(OperationError::OutOfRange("title size"));
    }
    let longest = video
        .frame_rate
        .micros_to_frames(MAX_MOTION_SECONDS * 1_000_000);
    let mut animation = title.animation;
    if animation
        .motions_mut()
        .any(|motion| !(1..=longest).contains(&motion.duration))
    {
        return Err(OperationError::OutOfRange("animation length"));
    }
    Ok(())
}

fn checked_overlay(video: &Video, media: &Media, overlay: &Overlay) -> Result<(), OperationError> {
    if media.kind == MediaKind::Audio {
        return Err(OperationError::WrongMediaKind);
    }
    checked_span(video, overlay.start, overlay.duration)?;
    checked_volume(overlay.volume_percent)?;

    let center = 0..=CENTER_LIMIT;
    if !center.contains(&overlay.center_x) || !center.contains(&overlay.center_y) {
        return Err(OperationError::OutOfRange("overlay position"));
    }
    if !(MIN_OVERLAY_SCALE_PERCENT..=MAX_OVERLAY_SCALE_PERCENT).contains(&overlay.scale_percent) {
        return Err(OperationError::OutOfRange("overlay size"));
    }
    checked_green_screen(overlay.green_screen)?;
    checked_placement(overlay.placement)?;
    if let Some(name) = bad_keyframes(&overlay.keyframes, Target::OverlayId(overlay.overlay_id)) {
        return Err(OperationError::OutOfRange(name));
    }
    if overlay.placement.is_some_and(|placement| {
        placement.center_x.is_some()
            || placement.center_y.is_some()
            || placement.scale_percent.is_some()
    }) {
        return Err(OperationError::OutOfRange("overlay position"));
    }
    Ok(())
}

fn set_placement(
    project: &mut Project,
    video_id: VideoId,
    target: Target,
    mut placement: Placement,
) -> Result<(), OperationError> {
    checked_placement(Some(placement))?;
    match target {
        Target::ClipId(clip_id) => {
            let clip = clip_mut(project, video_id, clip_id)?;
            clip.placement = (placement != Placement::default()).then_some(placement);
        }
        Target::OverlayId(overlay_id) => {
            let overlay = overlay_mut(project, video_id, overlay_id)?;
            overlay.center_x = placement.center_x.take().unwrap_or(overlay.center_x);
            overlay.center_y = placement.center_y.take().unwrap_or(overlay.center_y);
            overlay.scale_percent = placement
                .scale_percent
                .take()
                .unwrap_or(overlay.scale_percent);
            overlay.placement = (placement != Placement::default()).then_some(placement);
        }
    }

    Ok(())
}

/// The name of what is wrong with the keyframes of this target.
pub(crate) fn bad_keyframes(keyframes: &[Keyframe], target: Target) -> Option<&'static str> {
    if keyframes.len() > MAX_KEYFRAMES {
        return Some("number of keyframes");
    }
    let is_color = |property| {
        matches!(
            property,
            Property::Brightness
                | Property::Contrast
                | Property::Saturation
                | Property::Temperature
        )
    };
    let is_overlay = matches!(target, Target::OverlayId(_));

    keyframes.iter().find_map(|keyframe| {
        if keyframe.at.unsigned_abs() > MAX_KEYFRAME_AT {
            Some("keyframe time")
        } else if !keyframe.property.range().contains(&keyframe.value) {
            Some("keyframe value")
        } else if is_overlay && is_color(keyframe.property) {
            Some("keyframe property of an overlay")
        } else {
            None
        }
    })
}

fn checked_fades((fade_in, fade_out): (i64, i64), duration: i64) -> Result<(), OperationError> {
    let fits = 0..=duration;
    if !fits.contains(&fade_in) || !fits.contains(&fade_out) {
        return Err(OperationError::OutOfRange("fade length"));
    }
    Ok(())
}

fn set_fade(
    project: &mut Project,
    video_id: VideoId,
    item: SoundItem,
    (fade_in, fade_out): (i64, i64),
) -> Result<(), OperationError> {
    let (duration, slots) = match item {
        SoundItem::ClipId(clip_id) => {
            let clip = clip_mut(project, video_id, clip_id)?;
            (clip.duration, (&mut clip.fade_in, &mut clip.fade_out))
        }
        SoundItem::OverlayId(overlay_id) => {
            let overlay = overlay_mut(project, video_id, overlay_id)?;
            (
                overlay.duration,
                (&mut overlay.fade_in, &mut overlay.fade_out),
            )
        }
        SoundItem::MusicId(music_id) => {
            let music = video_mut(project, video_id)?
                .music
                .iter_mut()
                .find(|music| music.music_id == music_id)
                .ok_or(OperationError::NotFound("music"))?;
            (music.duration, (&mut music.fade_in, &mut music.fade_out))
        }
    };
    checked_fades((fade_in, fade_out), duration)?;
    (*slots.0, *slots.1) = (fade_in, fade_out);

    Ok(())
}

fn checked_placement(placement: Option<Placement>) -> Result<(), OperationError> {
    match placement.and_then(|placement| placement.bad_value()) {
        Some(name) => Err(OperationError::OutOfRange(name)),
        None => Ok(()),
    }
}

fn checked_green_screen(green_screen: Option<GreenScreen>) -> Result<(), OperationError> {
    match green_screen.and_then(|green_screen| green_screen.bad_value()) {
        Some(name) => Err(OperationError::OutOfRange(name)),
        None => Ok(()),
    }
}

fn checked_background(
    project: &Project,
    background: Option<ClipBackground>,
) -> Result<(), OperationError> {
    if let Some(ClipBackground::Image { media_id }) = background
        && media(project, media_id)?.kind != MediaKind::Image
    {
        return Err(OperationError::WrongMediaKind);
    }
    Ok(())
}

fn checked_overlay_source(
    video: &Video,
    media: &Media,
    overlay: &Overlay,
) -> Result<(), OperationError> {
    let is_endless = media.kind == MediaKind::Image || media.is_loop();
    let played = media
        .time_base
        .ticks_of_frames(overlay.duration - 1, video.frame_rate, 100);
    let last_tick = overlay.source_start.saturating_add(played);
    if overlay.source_start < 0 || (!is_endless && last_tick >= media.duration) {
        return Err(OperationError::OutOfRange("duration"));
    }
    Ok(())
}
