use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::animation::{Camera, Keyframe, Property};
use crate::caption::{captions_on_sounds, clamp_words, move_words, retimed_words};
use crate::chat::hidden;
use crate::cut::{cut_ranges, is_own_sound, sound_piece};
use crate::group::Item;
use crate::look::TextLook;
use crate::placement::{ClipBackground, GreenScreen, Placement, SoundItem, Target};
use crate::platform::Platform;
use crate::project::{
    Brief, Caption, CaptionId, CaptionStyle, CaptionWord, Clip, ClipId, ClipLayers,
    ColorAdjustment, Effect, EffectId, EffectLayer, Filter, MAX_TRACKS, Media, MediaId, MediaKind,
    MusicClip, MusicId, Overlay, OverlayId, ProgressBar, Project, Title, TitleId, Track, TrackKind,
    Transition, Video, VideoId,
};
use crate::project::{GeneratedVariant, MAX_GENERATED_VARIANTS};
use crate::storage::{MAX_FRAME_SIDE, MAX_FRAMES, MIN_FRAME_SIDE, validate};
use crate::style::VideoStyle;
use crate::text_animation::MAX_MOTION_SECONDS;
use crate::time::FrameRate;

pub(crate) const MIN_SPEED_PERCENT: u32 = 10;
pub(crate) const MAX_SPEED_PERCENT: u32 = 1000;
pub(crate) const MAX_VOLUME_PERCENT: u32 = 200;
const MAX_STRENGTH_PERCENT: u32 = 100;
const MAX_TRANSITION_MICROS: i64 = 3_000_000;
const COLOR_LIMIT: i32 = 100;
pub(crate) const MAX_MARKERS: usize = 1000;
const MAX_TRACK_NAME_CHARS: usize = 40;
pub(crate) const MAX_TEXT_CHARS: usize = 500;
pub const MAX_POST_CHARS: usize = 2200;
pub const MAX_HASHTAGS: usize = 30;
const MAX_HASHTAG_CHARS: usize = 64;
pub(crate) const MAX_COVER_MS: i64 = 24 * 60 * 60 * 1000;
const MICROS_PER_MILLI: i64 = 1000;
const MIN_TITLE_SCALE_PERCENT: u32 = 20;
const MAX_TITLE_SCALE_PERCENT: u32 = 400;
const CENTER_LIMIT: i32 = 1000;
pub(crate) const MAX_WORDS_PER_LINE: u32 = 20;
pub(crate) const MAX_KEYFRAMES: usize = 500;
/// The beats of the longest music a person cuts to, with room.
const MAX_SHAKES: usize = 2000;
/// A day at 60 frames a second, to either side of the start.
pub(crate) const MAX_KEYFRAME_AT: u64 = 24 * 60 * 60 * 60;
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
    /// Takes a file out of the media list or brings it back; the file stays in the project folder.
    SetMediaRemoved {
        media_id: MediaId,
        is_removed: bool,
    },
    AddVideo {
        video: Box<Video>,
        /// Where it goes; at the end without one.
        #[serde(default)]
        after: Option<VideoId>,
    },
    /// No undo brings it back: the history of a video goes with it.
    DeleteVideo {
        video_id: VideoId,
    },
    RestoreVideo {
        video: Box<Video>,
    },
    RememberVariant {
        video_id: VideoId,
        variant: Box<GeneratedVariant>,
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
    SetCover {
        video_id: VideoId,
        at_ms: i64,
    },
    SetCoverImage {
        video_id: VideoId,
        media_id: MediaId,
    },
    WritePost {
        video_id: VideoId,
        text: String,
        hashtags: Vec<String>,
    },
    /// The brief belongs to the project. The step stands in the history of this video, where
    /// undo takes it back.
    SetBrief {
        video_id: VideoId,
        brief: Brief,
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
    ReplaceClipSource {
        video_id: VideoId,
        clip_id: ClipId,
        media_id: MediaId,
        source_start: i64,
    },
    /// Puts `clip` in the place of the clip with its id. It has the same length, so nothing moves.
    ReplaceClip {
        video_id: VideoId,
        clip: Box<Clip>,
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
    AddEffectLayer {
        video_id: VideoId,
        layer: EffectLayer,
    },
    SetEffectLayer {
        video_id: VideoId,
        layer: EffectLayer,
    },
    DeleteEffectLayer {
        video_id: VideoId,
        effect_id: EffectId,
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
    /// How the captions of the track are laid out; `None` leaves it to the frame.
    SetCaptionSettings {
        video_id: VideoId,
        words_per_line: Option<u32>,
        center_y: Option<i32>,
        /// Empty leaves it to the style.
        key_look: TextLook,
    },
    SetProgressBar {
        video_id: VideoId,
        bar: Option<ProgressBar>,
    },
    SetLook {
        video_id: VideoId,
        /// `None` takes the style of the whole video off.
        style: Option<VideoStyle>,
        /// Frames of the video, the end left out. The clips are cut at its edges.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        range: Option<(i64, i64)>,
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
    SetCutOut {
        video_id: VideoId,
        target: Target,
        is_cut_out: bool,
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
    /// The sound of a clip becomes a piece of sound of its own that travels with the clip, and
    /// the clip goes silent. Only at normal speed: a sound has no speed.
    DetachSound {
        video_id: VideoId,
        clip_id: ClipId,
        music_id: MusicId,
    },
    SetDenoised {
        video_id: VideoId,
        item: SoundItem,
        is_denoised: bool,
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
    #[error("{0} is not in the project: read the project again for its ids")]
    NotFound(&'static str),
    #[error("{0} is outside the allowed range, so nothing was changed: give another value")]
    OutOfRange(&'static str),
    #[error("the edit would make the project unreadable, so try it another way: {0}")]
    InvalidProject(String),
    #[error("the new source is shorter than the clip: trim the clip first")]
    SourceTooShort,
    #[error("the media kind does not fit here: use media of a fitting kind")]
    WrongMediaKind,
    #[error(
        "the sound of this clip is detached and plays at normal speed only: delete that sound and \
         turn the clip's own sound back on, then change the speed"
    )]
    DetachedSound,
    #[error("one batch can change only one video")]
    SeveralVideos,
    #[error(
        "the {} track at index {} is locked, and only the person can unlock it: leave it and tell \
         them",
        .0.name(),
        .1
    )]
    LockedTrack(TrackKind, u32),
    #[error("too many returns in this reply: stop and tell the person what you tried")]
    TooManyReturns,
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
            Self::AddCaption { .. }
            | Self::UpdateCaption { .. }
            | Self::DeleteCaption { .. }
            | Self::SetCaptionStyle { .. }
            | Self::SetCaptionSettings { .. } => TrackKind::Captions,
            Self::SetProgressBar { .. } => TrackKind::Text,
            Self::SetLook { .. } => {
                return locked(TrackKind::Main, 0).or_else(|| locked(TrackKind::Captions, 0));
            }
            Self::AddEffectLayer { .. }
            | Self::SetEffectLayer { .. }
            | Self::DeleteEffectLayer { .. } => TrackKind::Effects,
            Self::CutRanges { .. }
            | Self::DetachSound { .. }
            | Self::InsertClip { .. }
            | Self::SplitClip { .. }
            | Self::TrimClip { .. }
            | Self::MoveClip { .. }
            | Self::DeleteClip { .. }
            | Self::SetClipSpeed { .. }
            | Self::ReplaceClipSource { .. }
            | Self::ReplaceClip { .. }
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
            | Self::SetCutOut { target, .. }
            | Self::SetKeyframes { target, .. } => of_target(target),
            Self::SetFade { item, .. } | Self::SetDenoised { item, .. } => match item {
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
            | Self::SetMediaRemoved { .. }
            | Self::AddVideo { .. }
            | Self::DeleteVideo { .. }
            | Self::RestoreVideo { .. }
            | Self::RememberVariant { .. }
            | Self::RenameVideo { .. }
            | Self::SetTrack { .. }
            | Self::AddTrack { .. }
            | Self::SetMarkers { .. }
            | Self::SetVideoFormat { .. }
            | Self::SetCover { .. }
            | Self::SetCoverImage { .. }
            | Self::WritePost { .. }
            | Self::SetBrief { .. } => return None,
        };

        locked(kind, 0)
    }

    /// The video this changes, or `None` when it only adds something to the project.
    pub fn video_id(&self) -> Result<Option<VideoId>, OperationError> {
        match self {
            Self::AddMedia { .. }
            | Self::SetMediaRemoved { .. }
            | Self::AddVideo { .. }
            | Self::DeleteVideo { .. } => Ok(None),
            Self::RestoreVideo { video } => Ok(Some(video.video_id)),
            Self::RenameVideo { video_id, .. }
            | Self::RememberVariant { video_id, .. }
            | Self::SetTrack { video_id, .. }
            | Self::AddTrack { video_id, .. }
            | Self::DeleteTrack { video_id, .. }
            | Self::UpdateMusic { video_id, .. }
            | Self::SetMarkers { video_id, .. }
            | Self::SetVideoFormat { video_id, .. }
            | Self::SetCover { video_id, .. }
            | Self::SetCoverImage { video_id, .. }
            | Self::WritePost { video_id, .. }
            | Self::SetBrief { video_id, .. }
            | Self::InsertClip { video_id, .. }
            | Self::SplitClip { video_id, .. }
            | Self::CutRanges { video_id, .. }
            | Self::TrimClip { video_id, .. }
            | Self::MoveClip { video_id, .. }
            | Self::DeleteClip { video_id, .. }
            | Self::SetClipSpeed { video_id, .. }
            | Self::ReplaceClipSource { video_id, .. }
            | Self::ReplaceClip { video_id, .. }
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
            | Self::SetCaptionSettings { video_id, .. }
            | Self::SetProgressBar { video_id, .. }
            | Self::SetLook { video_id, .. }
            | Self::AddEffectLayer { video_id, .. }
            | Self::SetEffectLayer { video_id, .. }
            | Self::DeleteEffectLayer { video_id, .. }
            | Self::AddTitle { video_id, .. }
            | Self::UpdateTitle { video_id, .. }
            | Self::DeleteTitle { video_id, .. }
            | Self::AddOverlay { video_id, .. }
            | Self::UpdateOverlay { video_id, .. }
            | Self::DeleteOverlay { video_id, .. }
            | Self::SetPlacement { video_id, .. }
            | Self::SetGreenScreen { video_id, .. }
            | Self::SetCutOut { video_id, .. }
            | Self::SetClipBackground { video_id, .. }
            | Self::SetKeyframes { video_id, .. }
            | Self::SetClipCamera { video_id, .. }
            | Self::SetFade { video_id, .. }
            | Self::SetDenoised { video_id, .. }
            | Self::DetachSound { video_id, .. } => Ok(Some(*video_id)),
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
        let mut changed = project.clone();
        self.apply_checked(&mut changed)?;
        *project = changed;
        Ok(())
    }

    pub(crate) fn apply_checked(&self, project: &mut Project) -> Result<(), OperationError> {
        self.apply_unvalidated(project)?;
        validated(project)
    }

    fn apply_unvalidated(&self, project: &mut Project) -> Result<(), OperationError> {
        let before = self
            .video_id()?
            .and_then(|video_id| project.video(video_id));
        if !matches!(self, Self::Batch { .. })
            && let Some((kind, index)) = before.and_then(|video| self.locked_track(video))
        {
            return Err(OperationError::LockedTrack(kind, index));
        }
        let before = before
            .filter(|_| {
                matches!(
                    self,
                    Self::CutRanges { .. }
                        | Self::InsertClip { .. }
                        | Self::MoveClip { .. }
                        | Self::DeleteClip { .. }
                        | Self::TrimClip { .. }
                        | Self::SetClipSpeed { .. }
                        | Self::UpdateMusic { .. }
                )
            })
            .cloned();

        let ending = self
            .video_id()?
            .filter(|_| {
                matches!(
                    self,
                    Self::CutRanges { .. }
                        | Self::DeleteClip { .. }
                        | Self::TrimClip { .. }
                        | Self::SetClipSpeed { .. }
                )
            })
            .and_then(|video_id| project.video(video_id))
            .map(|video| {
                let end = video.duration();
                (video.video_id, end, music_at_end(video), heard_music(video))
            });

        self.apply_edit(project)?;
        if let Some((video_id, end, ending_ids, heard_ids)) = ending {
            keep_music_in_video(project, video_id, end, &heard_ids)?;
            end_with_video(project, video_id, end, &ending_ids)?;
        }
        if let Some(before) = before {
            let captions = captions_on_sounds(project, &before, video(project, before.video_id)?);
            video_mut(project, before.video_id)?.captions = captions;
            let after = video(project, before.video_id)?;
            if let Some((kind, index)) = changed_locked_track(&before, after) {
                return Err(OperationError::LockedTrack(kind, index));
            }
        }

        Ok(())
    }

    fn apply_edit(&self, project: &mut Project) -> Result<(), OperationError> {
        match self {
            Self::AddMedia { media } => project.media.push(media.clone()),
            Self::SetMediaRemoved {
                media_id,
                is_removed,
            } => {
                let media = project
                    .media
                    .iter_mut()
                    .find(|media| media.media_id == *media_id)
                    .ok_or(OperationError::NotFound("media"))?;
                media.is_removed = *is_removed;
            }
            Self::AddVideo { video, after } => {
                let after = after.and_then(|after| {
                    project
                        .videos
                        .iter()
                        .position(|video| video.video_id == after)
                });
                let at = after.map_or(project.videos.len(), |at| at + 1);
                project.videos.insert(at, (**video).clone());
            }
            Self::DeleteVideo { video_id } => {
                video_mut(project, *video_id)?;
                project.videos.retain(|video| video.video_id != *video_id);
            }
            Self::RememberVariant { video_id, variant } => {
                let video = video_mut(project, *video_id)?;
                let variants = &mut video.generated_variants;
                if variants
                    .iter()
                    .all(|saved| saved.media_id != variant.media_id)
                {
                    let mut variant = GeneratedVariant::clone(variant);
                    variant.layers = ClipLayers::default();
                    if let Some(first) = variants.iter().find(|saved| {
                        !saved.is_extension && saved.original.clip_id == variant.original.clip_id
                    }) {
                        variant.original = first.original.clone();
                        variant.layers = first.layers.clone();
                    }
                    // An extension cuts nothing.
                    if !variant.is_extension && variant.layers == ClipLayers::default() {
                        variant.layers = video.layers_on(&variant.original);
                    }
                    let variants = &mut video.generated_variants;
                    if variants.len() == MAX_GENERATED_VARIANTS {
                        variants.remove(0);
                    }
                    variants.push(variant);
                }
            }
            Self::RestoreVideo { video } => {
                let current = video_mut(project, video.video_id)?;
                for kind in [
                    TrackKind::Main,
                    TrackKind::Overlays,
                    TrackKind::Captions,
                    TrackKind::Text,
                    TrackKind::Music,
                    TrackKind::Effects,
                ] {
                    for index in 0..MAX_TRACKS {
                        let track = current.tracks.get(kind, index);
                        if track.is_locked
                            && (track != video.tracks.get(kind, index)
                                || current.frame_rate != video.frame_rate
                                || kind == TrackKind::Main
                                    && (current.clips != video.clips
                                        || current.width != video.width
                                        || current.height != video.height
                                        || current.platform != video.platform
                                        || current.style != video.style
                                        || current.style_overrides != video.style_overrides)
                                || kind == TrackKind::Captions
                                    && (current.caption_style != video.caption_style
                                        || current.caption_look != video.caption_look
                                        || current.words_per_line != video.words_per_line
                                        || current.caption_center_y != video.caption_center_y
                                        || current.caption_key_look != video.caption_key_look)
                                || kind == TrackKind::Text
                                    && index == 0
                                    && current.progress_bar != video.progress_bar)
                        {
                            return Err(OperationError::LockedTrack(kind, index));
                        }
                    }
                }
                if let Some((kind, index)) = changed_locked_track(current, video) {
                    return Err(OperationError::LockedTrack(kind, index));
                }
                *current = Video::clone(video);
            }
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
            Self::SetCover { video_id, at_ms } => {
                let video = video_mut(project, *video_id)?;
                let duration = video.frame_rate.frames_to_micros(video.duration());
                if !(0..=MAX_COVER_MS).contains(at_ms) || at_ms * MICROS_PER_MILLI >= duration {
                    return Err(OperationError::OutOfRange("cover time"));
                }
                video.cover_ms = Some(*at_ms);
                video.cover_media_id = None;
            }
            Self::SetCoverImage { video_id, media_id } => {
                if media(project, *media_id)?.kind != MediaKind::Image {
                    return Err(OperationError::WrongMediaKind);
                }
                let video = video_mut(project, *video_id)?;
                video.cover_ms = None;
                video.cover_media_id = Some(*media_id);
            }
            Self::SetBrief { video_id, brief } => {
                video_mut(project, *video_id)?;
                let brief = Brief {
                    audience: brief.audience.trim().to_owned(),
                    goal: brief.goal.trim().to_owned(),
                    tone: brief.tone.trim().to_owned(),
                };
                if !brief.is_valid() {
                    return Err(OperationError::OutOfRange("brief"));
                }
                // As in the chat: a shared project and a model get no key or path of this computer.
                let brief = Brief {
                    audience: hidden(&brief.audience),
                    goal: hidden(&brief.goal),
                    tone: hidden(&brief.tone),
                };
                project.brief = (brief != Brief::default()).then_some(brief);
            }
            Self::WritePost {
                video_id,
                text,
                hashtags,
            } => {
                check_post(text, hashtags)?;
                let video = video_mut(project, *video_id)?;
                let text = text.trim();
                video.post_text = (!text.is_empty()).then(|| text.to_owned());
                video.post_hashtags = (!hashtags.is_empty()).then(|| {
                    hashtags
                        .iter()
                        .map(|tag| format!("#{}", tag.trim_start_matches('#')))
                        .collect()
                });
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
                video.style_overrides.remove(clip_id);
            }
            Self::ReplaceClipSource {
                video_id,
                clip_id,
                media_id,
                source_start,
            } => {
                let source = media(project, *media_id)?;
                let current = video(project, *video_id)?;
                let index = clip_index(current, *clip_id)?;
                let clip = Clip {
                    media_id: *media_id,
                    source_start: *source_start,
                    ..current.clips[index].clone()
                };
                let source_starts_in_bounds = match source.kind {
                    MediaKind::Image if source.is_sticker_canvas() => {
                        return Err(OperationError::WrongMediaKind);
                    }
                    MediaKind::Image => *source_start == 0,
                    MediaKind::Video => (0..source.duration).contains(source_start),
                    MediaKind::Audio => return Err(OperationError::WrongMediaKind),
                };
                if !source_starts_in_bounds {
                    return Err(OperationError::OutOfRange("replacement source"));
                }
                if !fits_source(current, source, &clip) {
                    return Err(OperationError::SourceTooShort);
                }
                video_mut(project, *video_id)?.clips[index] = clip;
            }
            Self::ReplaceClip { video_id, clip } => replace_clip(project, *video_id, clip)?,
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
                video_mut(project, *video_id)?
                    .style_overrides
                    .entry(*clip_id)
                    .or_default()
                    .color = true;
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
                video_mut(project, *video_id)?
                    .style_overrides
                    .entry(*clip_id)
                    .or_default()
                    .transition = true;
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
                let video = video_mut(project, *video_id)?;
                video.check_caption(caption)?;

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
                let is_of_text = caption
                    .words
                    .iter()
                    .map(|word| word.text.as_str())
                    .eq(text.split_whitespace());
                let words = if text == current.text {
                    // A run of typing that came back still holds the words of a step between.
                    let mut words = if is_of_text {
                        caption.words.clone()
                    } else {
                        current.words.clone()
                    };
                    // Words that came back with the old times are not new ones: they follow the
                    // phrase. A caller's own times stand.
                    let timing = |word: &CaptionWord| (word.start, word.duration);
                    if words
                        .iter()
                        .map(timing)
                        .eq(current.words.iter().map(timing))
                    {
                        current.follow_span(&mut words, caption.start, caption.duration);
                    }
                    words
                } else if is_of_text {
                    caption.words.clone()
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
                // Another style brings its own key words.
                if video.caption_style != *style {
                    video.caption_key_look = TextLook::default();
                }
                video.caption_style = *style;
                video.caption_look = look.clone();
            }
            Self::SetCaptionSettings {
                video_id,
                words_per_line,
                center_y,
                key_look,
            } => {
                checked_look(key_look)?;
                if words_per_line.is_some_and(|count| !(1..=MAX_WORDS_PER_LINE).contains(&count)) {
                    return Err(OperationError::OutOfRange("words per line"));
                }
                if center_y.is_some_and(|center| !(0..=CENTER_LIMIT).contains(&center)) {
                    return Err(OperationError::OutOfRange("caption position"));
                }
                let video = video_mut(project, *video_id)?;
                video.words_per_line = *words_per_line;
                video.caption_center_y = *center_y;
                video.caption_key_look = key_look.clone();
            }
            Self::SetProgressBar { video_id, bar } => {
                if bar.is_some_and(|bar| !bar.is_valid()) {
                    return Err(OperationError::OutOfRange("progress bar"));
                }
                video_mut(project, *video_id)?.progress_bar = *bar;
            }
            Self::SetLook {
                video_id,
                style,
                range: None,
            } => {
                let video = video_mut(project, *video_id)?;
                match style {
                    Some(style) => style.apply(video),
                    None => VideoStyle::remove(video),
                }
            }
            Self::SetLook {
                video_id,
                style,
                range: Some((from, to)),
            } => {
                let style = style.ok_or(OperationError::OutOfRange("style of a range"))?;
                let current = video(project, *video_id)?;
                if *from < 0 || from >= to || *to > current.duration() {
                    return Err(OperationError::OutOfRange("range"));
                }
                if let Some(cuts) = current.split_at_edges(*from, *to) {
                    cuts.apply_edit(project)?;
                }
                style.apply_to_range(video_mut(project, *video_id)?, *from, *to);
            }
            Self::AddEffectLayer { video_id, layer } => {
                checked_color(layer.color)?;
                checked_filter(layer.filter)?;
                let effects = &mut video_mut(project, *video_id)?.effects;
                let index = effects.partition_point(|other| other.start <= layer.start);
                effects.insert(index, layer.clone());
            }
            Self::SetEffectLayer { video_id, layer } => {
                checked_color(layer.color)?;
                checked_filter(layer.filter)?;
                let effects = &mut video_mut(project, *video_id)?.effects;
                let existing = effects
                    .iter_mut()
                    .find(|other| other.effect_id == layer.effect_id)
                    .ok_or(OperationError::NotFound("effect layer"))?;
                *existing = layer.clone();
                effects.sort_by_key(|layer| layer.start);
            }
            Self::DeleteEffectLayer {
                video_id,
                effect_id,
            } => {
                let effects = &mut video_mut(project, *video_id)?.effects;
                let index = effects
                    .iter()
                    .position(|layer| layer.effect_id == *effect_id)
                    .ok_or(OperationError::NotFound("effect layer"))?;
                effects.remove(index);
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
                let mut overlay = overlay.clone();
                fit_fades(
                    overlay.duration,
                    &mut overlay.fade_in,
                    &mut overlay.fade_out,
                );
                video_mut(project, *video_id)?.overlays[index] = overlay;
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
            Self::SetCutOut {
                video_id,
                target,
                is_cut_out,
            } => match *target {
                Target::ClipId(clip_id) => {
                    clip_mut(project, *video_id, clip_id)?.is_cut_out = *is_cut_out;
                }
                Target::OverlayId(overlay_id) => {
                    overlay_mut(project, *video_id, overlay_id)?.is_cut_out = *is_cut_out;
                }
            },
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
                let mut camera = camera.clone();
                if let Some(camera) = &mut camera {
                    if camera.strength_percent > MAX_STRENGTH_PERCENT {
                        return Err(OperationError::OutOfRange("camera strength"));
                    }
                    // A camera set by hand starts a fresh move.
                    camera.timing = None;
                    if bad_camera(camera) {
                        return Err(OperationError::OutOfRange("camera shakes"));
                    }
                }
                clip_mut(project, *video_id, *clip_id)?.camera = camera;
                video_mut(project, *video_id)?
                    .style_overrides
                    .entry(*clip_id)
                    .or_default()
                    .camera = true;
            }
            Self::SetFade {
                video_id,
                item,
                fade_in,
                fade_out,
            } => set_fade(project, *video_id, *item, (*fade_in, *fade_out))?,
            Self::DetachSound {
                video_id,
                clip_id,
                music_id,
            } => detach_sound(project, *video_id, *clip_id, *music_id)?,
            Self::SetDenoised {
                video_id,
                item,
                is_denoised,
            } => {
                let slot = match *item {
                    SoundItem::ClipId(clip_id) => {
                        &mut clip_mut(project, *video_id, clip_id)?.is_denoised
                    }
                    SoundItem::OverlayId(overlay_id) => {
                        &mut overlay_mut(project, *video_id, overlay_id)?.is_denoised
                    }
                    SoundItem::MusicId(music_id) => {
                        &mut video_mut(project, *video_id)?
                            .music
                            .iter_mut()
                            .find(|music| music.music_id == music_id)
                            .ok_or(OperationError::NotFound("music"))?
                            .is_denoised
                    }
                };
                *slot = *is_denoised;
            }
            Self::CutRanges { video_id, ranges } => {
                let mut changed = video(project, *video_id)?.clone();
                let shift = |clip: &mut Clip, by| {
                    move_keyframes(&mut clip.keyframes, (1, 1), by);
                    if let Some(camera) = &mut clip.camera {
                        camera.move_times((1, 1), by);
                    }
                };
                let before = clip_spans(&changed);
                if !cut_ranges(project, &mut changed, ranges, shift) {
                    return Err(OperationError::OutOfRange("cut"));
                }
                follow_new_pieces(&mut changed, &before);
                *video_mut(project, *video_id)? = changed;
            }
            Self::Batch { operations } => {
                // These check their own input and read nothing another one leaves unchecked, so
                // their batch is validated once: a check per operation is quadratic.
                let is_captions_only = operations.iter().all(|operation| {
                    matches!(
                        operation,
                        Self::AddCaption { .. }
                            | Self::DeleteCaption { .. }
                            | Self::SetCaptionSettings { .. }
                    )
                });
                for operation in operations {
                    if is_captions_only {
                        operation.apply_unvalidated(project)?;
                    } else {
                        operation.apply_checked(project)?;
                    }
                }
            }
        }

        Ok(())
    }
}

fn validated(project: &Project) -> Result<(), OperationError> {
    validate(project).map_err(|error| OperationError::InvalidProject(error.to_string()))
}

fn changed_locked_track(before: &Video, after: &Video) -> Option<(TrackKind, u32)> {
    if before.tracks.captions.is_locked && before.captions != after.captions {
        return Some((TrackKind::Captions, 0));
    }
    if before.tracks.overlays.is_locked && before.overlays != after.overlays {
        return Some((TrackKind::Overlays, 0));
    }
    if before.tracks.effects.is_locked && before.effects != after.effects {
        return Some((TrackKind::Effects, 0));
    }
    for index in 0..MAX_TRACKS {
        let title_at = |title: &&Title| title.track == index;
        if before.tracks.get(TrackKind::Text, index).is_locked
            && before
                .titles
                .iter()
                .filter(title_at)
                .ne(after.titles.iter().filter(title_at))
        {
            return Some((TrackKind::Text, index));
        }
        let music_at = |music: &&MusicClip| music.track == index;
        if before.tracks.get(TrackKind::Music, index).is_locked
            && before
                .music
                .iter()
                .filter(music_at)
                .ne(after.music.iter().filter(music_at))
        {
            return Some((TrackKind::Music, index));
        }
    }
    None
}

fn checked_clip(project: &Project, video: &Video, clip: &Clip) -> Result<(), OperationError> {
    let media = media(project, clip.media_id)?;
    if media.kind == MediaKind::Audio || media.is_sticker_canvas() {
        return Err(OperationError::WrongMediaKind);
    }
    if !(1..=MAX_FRAMES).contains(&clip.duration) || !fits_source(video, media, clip) {
        return Err(OperationError::OutOfRange("duration"));
    }
    checked_volume(clip.volume_percent)?;
    checked_color(clip.color)?;
    checked_effect(clip.effect)?;
    checked_transition(clip.transition, video.frame_rate)?;
    checked_placement(clip.placement, true)?;
    checked_green_screen(clip.green_screen)?;
    checked_background(project, clip.background)?;
    if let Some(name) = bad_keyframes(&clip.keyframes, Target::ClipId(clip.clip_id)) {
        return Err(OperationError::OutOfRange(name));
    }
    checked_fades((clip.fade_in, clip.fade_out), clip.duration)?;

    Ok(())
}

fn replace_clip(
    project: &mut Project,
    video_id: VideoId,
    clip: &Clip,
) -> Result<(), OperationError> {
    let current = video(project, video_id)?;
    let index = clip_index(current, clip.clip_id)?;
    if clip.duration != current.clips[index].duration {
        return Err(OperationError::OutOfRange("duration"));
    }
    checked_clip(project, current, clip)?;
    video_mut(project, video_id)?.clips[index] = clip.clone();

    Ok(())
}

fn insert_clip(
    project: &mut Project,
    video_id: VideoId,
    index: usize,
    clip: &Clip,
) -> Result<(), OperationError> {
    let video = video(project, video_id)?;
    if index > video.clips.len() {
        return Err(OperationError::OutOfRange("index"));
    }
    checked_clip(project, video, clip)?;

    let media = media(project, clip.media_id)?;
    let frame = project.first_video_frame(video, media.kind, (media.width, media.height));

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
    // The detached sound can come from another file than the clip shows now.
    let own_sounds: Vec<_> = video(project, video_id)?
        .music
        .iter()
        .filter_map(|music| {
            let sound = project.media(music.media_id)?;
            is_own_sound(&clip, music, sound).then_some((music.music_id, sound.time_base))
        })
        .collect();
    let video = video_mut(project, video_id)?;
    // Both halves keep every keyframe and the camera's timing, so moves go on across the cut.
    let mut camera = clip.camera.clone();
    if let Some(camera) = &mut camera {
        camera.keep_timing(clip.duration);
    }
    let mut second_half = Clip {
        clip_id: ClipId::new(),
        source_start: clip.source_ticks_at(at, video.frame_rate, time_base),
        duration: clip.duration - at,
        fade_in: 0,
        fade_out: clip.fade_out.min(clip.duration - at),
        camera: camera.clone(),
        ..clip.clone()
    };
    move_keyframes(&mut second_half.keyframes, (1, 1), at);
    if let Some(camera) = &mut second_half.camera {
        camera.move_times((1, 1), at);
    }

    video.clips[index].camera = camera;
    video.clips[index].duration = at;
    // A fade ends at the cut at the latest, so the volume does not jump there.
    video.clips[index].fade_in = clip.fade_in.min(at);
    video.clips[index].fade_out = 0;
    video.clips[index].transition = None;
    if let Some(custom) = video.style_overrides.get(&clip_id).copied() {
        video.style_overrides.insert(second_half.clip_id, custom);
    }
    let second_clip_id = second_half.clip_id;
    video.clips.insert(index + 1, second_half);
    let cut = video
        .placed_clip(second_clip_id)
        .map_or(0, |placed| placed.start);
    let mut second_sounds = Vec::new();
    for music in &mut video.music {
        // The detached sound is split with its clip, or deleting one half would silence the other.
        let head = cut - music.start;
        let own_sound = own_sounds.iter().find(|(id, _)| *id == music.music_id);
        if let Some(&(_, time_base)) = own_sound
            && (1..music.duration).contains(&head)
        {
            if video.tracks.get(TrackKind::Music, music.track).is_locked {
                return Err(OperationError::LockedTrack(TrackKind::Music, music.track));
            }
            let mut second =
                sound_piece(music, (head, music.duration), time_base, video.frame_rate);
            second.music_id = MusicId::new();
            second.anchor_clip_id = Some(second_clip_id);
            second_sounds.push(second);
            *music = sound_piece(music, (0, head), time_base, video.frame_rate);
        }

        if music.anchor_clip_id == Some(clip_id) && music.start >= cut {
            music.anchor_clip_id = Some(second_clip_id);
        }
    }
    video.music.extend(second_sounds);

    Ok(())
}

/// The clip as `TrimClip` leaves it, or `None` where the clip or its source refuses the trim. The
/// rest of the project can still refuse it, as a locked track does.
pub fn trimmed_clip(
    video: &Video,
    media: &Media,
    clip: &Clip,
    edge: Edge,
    by: i64,
) -> Option<Clip> {
    if by.unsigned_abs() > MAX_FRAMES as u64 {
        return None;
    }
    let mut clip = clip.clone();

    match edge {
        Edge::Start => {
            move_keyframes(&mut clip.keyframes, (1, 1), by);
            if let Some(camera) = &mut clip.camera {
                camera.move_times((1, 1), by);
            }
            if media.kind != MediaKind::Image && !clip.is_frozen {
                clip.source_start = clip.source_ticks_at(by, video.frame_rate, media.time_base);
            }
            clip.duration -= by;
        }
        Edge::End => clip.duration += by,
    }
    let is_possible =
        clip.duration >= 1 && clip.source_start >= 0 && fits_source(video, media, &clip);

    is_possible.then_some(clip)
}

fn trim_clip(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    edge: Edge,
    by: i64,
) -> Result<(), OperationError> {
    let video = video(project, video_id)?;
    let index = clip_index(video, clip_id)?;
    let current = &video.clips[index];
    let media = media(project, current.media_id)?;
    let clip =
        trimmed_clip(video, media, current, edge, by).ok_or(OperationError::OutOfRange("trim"))?;

    let head_trim = match edge {
        Edge::Start => by,
        Edge::End => 0,
    };
    if head_trim > 0 {
        cut_heads(project, video_id, clip_id, head_trim)?;
    }
    let video = video_mut(project, video_id)?;
    edit_clips_with_head_trim(video, Some((clip_id, head_trim)), |clips| {
        clips[index] = clip;
    });

    Ok(())
}

/// What starts inside the trimmed head of its clip loses the same from its own head.
fn cut_heads(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    by: i64,
) -> Result<(), OperationError> {
    let time_bases: Vec<_> = project
        .media
        .iter()
        .filter(|media| media.kind != MediaKind::Image)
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
    video.music.retain_mut(|music| {
        let cut = start + by - music.start;
        if music.anchor_clip_id != Some(clip_id) || !(1..=by).contains(&cut) {
            return true;
        }
        if let Some((_, time_base)) = time_bases
            .iter()
            .find(|(media_id, _)| *media_id == music.media_id)
        {
            music.source_start += time_base.ticks_of_frames(cut, frame_rate, 100);
        }
        music.keyframes = music.keyframes_from(cut);
        music.duration -= cut;
        music.duration > 0
    });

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
    // A detached sound plays at 100 percent, so the clip stays in step with it only there.
    let has_detached_sound = video(project, video_id)?.music.iter().any(|music| {
        let sound = project.media(music.media_id);
        sound.is_some_and(|sound| is_own_sound(&clip, music, sound))
    });
    if has_detached_sound && speed_percent != 100 && speed_percent != clip.speed_percent {
        return Err(OperationError::DetachedSound);
    }

    let duration = clip.duration * i64::from(clip.speed_percent) / i64::from(speed_percent);
    let video = video_mut(project, video_id)?;
    edit_clips(video, |clips| {
        let clip = &mut clips[index];
        let stretch = (duration.max(1), clip.duration);
        move_keyframes(&mut clip.keyframes, stretch, 0);
        if let Some(camera) = &mut clip.camera {
            camera.move_times(stretch, 0);
        }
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
    if let Some(name) = bad_volume_points(&music.keyframes) {
        return Err(OperationError::OutOfRange(name));
    }

    Ok(())
}

fn checked_anchor(video: &Video, music: &MusicClip) -> Result<(), OperationError> {
    match music.anchor_clip_id {
        Some(clip_id) if video.placed_clip(clip_id).is_none() => {
            Err(OperationError::NotFound("clip"))
        }
        _ => Ok(()),
    }
}

fn add_music(
    project: &mut Project,
    video_id: VideoId,
    music: &MusicClip,
) -> Result<(), OperationError> {
    checked_music(project, music)?;

    let video = video_mut(project, video_id)?;
    checked_span(video, music.start, music.duration)?;
    checked_anchor(video, music)?;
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
    checked_anchor(video, music)?;
    let changed = video
        .music
        .iter_mut()
        .find(|old| old.music_id == music.music_id)
        .ok_or(OperationError::NotFound("the music"))?;
    *changed = music.clone();
    fit_fades(
        changed.duration,
        &mut changed.fade_in,
        &mut changed.fade_out,
    );

    Ok(())
}

fn edit_clips(video: &mut Video, edit: impl FnOnce(&mut Vec<Clip>)) {
    edit_clips_with_head_trim(video, None, edit);
}

/// Captions, titles, overlays and effects stay on the picture they were put on: they move with their
/// clip and go away with it. Captions made for a sound are put back on it after.
fn edit_clips_with_head_trim(
    video: &mut Video,
    head_trim: Option<(ClipId, i64)>,
    edit: impl FnOnce(&mut Vec<Clip>),
) {
    let before = clip_spans(video);
    edit(&mut video.clips);
    for clip in &mut video.clips {
        fit_fades(clip.duration, &mut clip.fade_in, &mut clip.fade_out);
    }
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
        let length = caption.duration;
        let Some((numerator, denominator, cut)) =
            move_span(moved, end, &mut caption.start, &mut caption.duration)
        else {
            return false;
        };
        move_words(&mut caption.words, numerator, denominator, cut);
        // A caption this edit left as long keeps its words as they were.
        if caption.duration != length {
            clamp_words(&mut caption.words, caption.duration);
        }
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
        fit_fades(
            overlay.duration,
            &mut overlay.fade_in,
            &mut overlay.fade_out,
        );
        true
    });
    move_effects(video, &before, &after, head_trim);
    move_anchored(video, &before, &after, head_trim);
}

/// An effect can lie on several clips. It keeps all their pictures that are left, so when the clips
/// are moved apart it covers what is between them too.
fn move_effects(
    video: &mut Video,
    before: &[ClipSpan],
    after: &[ClipSpan],
    head_trim: Option<(ClipId, i64)>,
) {
    let landed = |old: &ClipSpan, new: &ClipSpan, frame: i64| {
        let mut offset = frame - old.start;
        if old.speed_percent != new.speed_percent {
            offset = offset * new.duration / old.duration;
        }
        if let Some((_, by)) = head_trim.filter(|(clip_id, _)| *clip_id == old.clip_id) {
            offset -= by;
        }

        new.start + offset.clamp(0, new.duration)
    };

    video.effects.retain_mut(|layer| {
        let under: Vec<(&ClipSpan, &ClipSpan)> = before
            .iter()
            .filter(|old| layer.start < old.end() && old.start < layer.end())
            .filter_map(|old| {
                let new = after.iter().find(|new| new.clip_id == old.clip_id)?;
                Some((old, new))
            })
            .collect();
        let spans = under.iter().map(|(old, new)| {
            let start = landed(old, new, layer.start);
            let end = landed(old, new, layer.end());
            let shortest = i64::from(old.speed_percent != new.speed_percent);
            (start, end.max(start + shortest))
        });
        let Some((start, end)) = spans
            .filter(|(start, end)| start < end)
            .reduce(|all, span| (all.0.min(span.0), all.1.max(span.1)))
        else {
            return false;
        };

        let duration = end - start;
        for point in &mut layer.keyframes {
            // A split leaves keys before and after the layer, and they shape its strength too.
            if point.at < 0 {
                continue;
            }
            if point.at > layer.duration {
                point.at += duration - layer.duration;
                continue;
            }

            let frame = layer.start + point.at;
            let clip = under.iter().find(|(old, _)| frame < old.end());
            if let Some((old, new)) = clip.or(under.last()) {
                point.at = landed(old, new, frame) - start;
            }
        }
        layer.start = start;
        layer.duration = duration;
        true
    });
    video.effects.sort_by_key(|layer| layer.start);
}

/// An anchored sound keeps its length and its distance from the start of its clip.
fn move_anchored(
    video: &mut Video,
    before: &[ClipSpan],
    after: &[ClipSpan],
    head_trim: Option<(ClipId, i64)>,
) {
    let end = video.duration();
    let mut moved = Vec::new();
    video.music.retain_mut(|music| {
        let Some(clip_id) = music.anchor_clip_id else {
            return true;
        };
        let Some(new) = after.iter().find(|span| span.clip_id == clip_id) else {
            return false;
        };
        let Some(old) = before.iter().find(|span| span.clip_id == clip_id) else {
            return true;
        };
        let trimmed = head_trim
            .filter(|(trimmed_id, _)| *trimmed_id == clip_id)
            .map_or(0, |(_, by)| by);
        let mut offset = music.start - old.start;
        if offset > 0 {
            offset = (offset - trimmed).max(0);
            if old.speed_percent != new.speed_percent {
                offset = offset * new.duration / old.duration;
            }
        }
        let start = (new.start + offset).max(0);
        if start != music.start {
            moved.push(music.music_id);
        }
        music.start = start;
        music.duration = music.duration.min(end - start);
        fit_fades(music.duration, &mut music.fade_in, &mut music.fade_out);
        music.duration > 0
    });

    // A sound that landed on another goes to a free track.
    for music_id in moved {
        let Some(index) = video
            .music
            .iter()
            .position(|music| music.music_id == music_id)
        else {
            continue;
        };
        let music = &video.music[index];
        let span = (music.start, music.duration);
        let track = video.free_track(
            TrackKind::Music,
            music.track,
            span,
            &[Item::Music(music_id)],
        );
        video.music[index].track = track;
    }
}

/// A sound that now lies over a piece that a cut made from its clip travels with that piece.
fn follow_new_pieces(video: &mut Video, before: &[ClipSpan]) {
    let pieces = clip_spans(video);
    video.music.retain_mut(|music| {
        let Some(clip_id) = music.anchor_clip_id else {
            return true;
        };
        let under = pieces.iter().find(|piece| piece.contains(music.start));
        if let Some(piece) = under
            && before.iter().all(|span| span.clip_id != piece.clip_id)
        {
            music.anchor_clip_id = Some(piece.clip_id);
            return true;
        }
        pieces.iter().any(|piece| piece.clip_id == clip_id)
    });
}

fn detach_sound(
    project: &mut Project,
    video_id: VideoId,
    clip_id: ClipId,
    music_id: MusicId,
) -> Result<(), OperationError> {
    let (_, clip) = find_clip(project, video_id, clip_id)?;
    if !media(project, clip.media_id)?.has_audio || clip.is_muted || clip.is_frozen {
        return Err(OperationError::WrongMediaKind);
    }
    if clip.speed_percent != 100 {
        return Err(OperationError::OutOfRange("speed of a clip to detach"));
    }
    let video = video_mut(project, video_id)?;
    let start = video
        .placed_clip(clip_id)
        .ok_or(OperationError::NotFound("clip"))?
        .start;
    let level = video.tracks.main.volume_percent;
    let is_silent = video.tracks.main.is_silent();
    // The main track has a volume of its own, the new track has none yet.
    let heard = |volume: u32| (volume * level / 100).min(MAX_VOLUME_PERCENT);
    let track = (0..MAX_TRACKS)
        .find(|&track| {
            !video.tracks.get(TrackKind::Music, track).is_locked
                && video.music.iter().all(|music| music.track != track)
        })
        .ok_or(OperationError::OutOfRange("track"))?;
    let keyframes = clip
        .keyframes
        .iter()
        .filter(|keyframe| keyframe.property == Property::VolumePercent)
        .map(|keyframe| Keyframe {
            value: heard(keyframe.value.max(0) as u32) as i32,
            ..*keyframe
        })
        .collect();

    // A mute the person set never ends by itself.
    if is_silent {
        let mut muted = video.tracks.get(TrackKind::Music, track);
        muted.is_muted = true;
        video.tracks.set(TrackKind::Music, track, muted);
    }
    video.music.push(MusicClip {
        music_id,
        media_id: clip.media_id,
        start,
        duration: clip.duration,
        source_start: clip.source_start,
        volume_percent: heard(clip.volume_percent),
        fade_in: clip.fade_in,
        fade_out: clip.fade_out,
        track,
        keyframes,
        anchor_clip_id: Some(clip_id),
        is_ducked: false,
        is_voice: true,
        is_denoised: clip.is_denoised,
    });
    clip_mut(project, video_id, clip_id)?.is_muted = true;

    Ok(())
}

/// Whether the timing or the shakes of a camera are more than a video can hold.
pub(crate) fn bad_camera(camera: &Camera) -> bool {
    let times = -MAX_FRAMES..=MAX_FRAMES;

    camera.timing.is_some_and(|timing| {
        !times.contains(&timing.offset) || !(1..=MAX_FRAMES).contains(&timing.length)
    }) || camera.shakes.len() > MAX_SHAKES
        || camera.shakes.iter().any(|shake| !times.contains(shake))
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
    fn end(&self) -> i64 {
        self.start + self.duration
    }

    fn contains(&self, frame: i64) -> bool {
        (self.start..self.end()).contains(&frame)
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

/// Whether `media` from its start is long enough to take the place of the clip's source.
pub fn can_replace_source(video: &Video, media: &Media, clip: &Clip) -> bool {
    let replaced = Clip {
        source_start: 0,
        ..clip.clone()
    };

    fits_source(video, media, &replaced)
}

pub(crate) fn fits_source(video: &Video, media: &Media, clip: &Clip) -> bool {
    if media.kind == MediaKind::Image {
        return true;
    }

    let last_frame = clip.source_ticks_at(clip.duration - 1, video.frame_rate, media.time_base);
    clip.source_start >= 0 && last_frame < media.duration
}

pub(crate) fn media(project: &Project, media_id: MediaId) -> Result<&Media, OperationError> {
    project
        .media(media_id)
        .ok_or(OperationError::NotFound("media"))
}

pub fn check_post(text: &str, hashtags: &[String]) -> Result<(), OperationError> {
    if text.chars().count() > MAX_POST_CHARS || text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(OperationError::OutOfRange("post text"));
    }
    if hashtags.len() > MAX_HASHTAGS
        || hashtags.iter().any(|tag| {
            let tag = tag.strip_prefix('#').unwrap_or(tag);
            tag.is_empty()
                || tag.chars().count() > MAX_HASHTAG_CHARS
                || !tag.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
    {
        return Err(OperationError::OutOfRange("hashtags"));
    }
    Ok(())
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

pub(crate) fn checked_color(color: ColorAdjustment) -> Result<ColorAdjustment, OperationError> {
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
    // Not `abs`: a project file can hold `i32::MIN`.
    if values
        .iter()
        .any(|value| value.unsigned_abs() > COLOR_LIMIT.unsigned_abs())
    {
        return Err(OperationError::OutOfRange("color"));
    }
    Ok(color)
}

pub(crate) fn checked_filter(filter: Option<Filter>) -> Result<(), OperationError> {
    if filter.is_some_and(|filter| filter.strength_percent > MAX_STRENGTH_PERCENT) {
        return Err(OperationError::OutOfRange("filter strength"));
    }
    Ok(())
}

pub(crate) fn checked_effect(effect: Option<Effect>) -> Result<(), OperationError> {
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

pub(crate) fn checked_text(text: &str) -> Result<String, OperationError> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT_CHARS {
        return Err(OperationError::OutOfRange("text"));
    }
    Ok(text.to_owned())
}

pub(crate) fn checked_look(look: &TextLook) -> Result<(), OperationError> {
    match look.bad_value() {
        Some(name) => Err(OperationError::OutOfRange(name)),
        None => Ok(()),
    }
}

pub(crate) fn checked_span(video: &Video, start: i64, duration: i64) -> Result<(), OperationError> {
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
    // A sticker and the canvas go together.
    if media.kind == MediaKind::Audio || overlay.sticker.is_some() != media.is_sticker_canvas() {
        return Err(OperationError::WrongMediaKind);
    }
    if overlay.sticker.is_some_and(|sticker| !sticker.is_valid()) {
        return Err(OperationError::OutOfRange("sticker"));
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
    checked_placement(overlay.placement, false)?;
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
    checked_placement(Some(placement), matches!(target, Target::ClipId(_)))?;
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
        } else if !keyframe
            .property
            .range_for(target)
            .contains(&keyframe.value)
        {
            Some("keyframe value")
        } else if keyframe.property == Property::EffectStrengthPercent {
            Some("keyframe property of a picture")
        } else if is_overlay && is_color(keyframe.property) {
            Some("keyframe property of an overlay")
        } else {
            None
        }
    })
}

/// The keyframes of music move only its volume.
pub(crate) fn bad_volume_points(points: &[Keyframe]) -> Option<&'static str> {
    if points.len() > MAX_KEYFRAMES {
        return Some("number of keyframes");
    }
    let fits = |point: &Keyframe| {
        point.property == Property::VolumePercent
            && point.at.unsigned_abs() <= MAX_KEYFRAME_AT
            && point.property.range().contains(&point.value)
    };

    (!points.iter().all(fits)).then_some("volume point")
}

/// Music an edit of the video may move: not the sound of a clip, not on a locked track.
fn free_music(video: &Video) -> impl Iterator<Item = &MusicClip> {
    video
        .music
        .iter()
        .filter(|music| music.anchor_clip_id.is_none())
        .filter(|music| {
            let track = video.tracks.music.get(music.track as usize);
            !track.is_some_and(|track| track.is_locked)
        })
}

fn music_at_end(video: &Video) -> Vec<MusicId> {
    let end = video.duration();

    free_music(video)
        .filter(|music| music.start + music.duration == end)
        .map(|music| music.music_id)
        .collect()
}

/// Music that starts inside the video, the earliest first.
fn heard_music(video: &Video) -> Vec<MusicId> {
    let end = video.duration();
    let mut heard: Vec<_> = free_music(video)
        .filter(|music| music.start < end)
        .collect();
    heard.sort_by_key(|music| music.start);

    heard.iter().map(|music| music.music_id).collect()
}

/// Heard music that a shorter video leaves past its end moves back by what the video lost, or to
/// the nearest free place of its track.
fn keep_music_in_video(
    project: &mut Project,
    video_id: VideoId,
    old_end: i64,
    music_ids: &[MusicId],
) -> Result<(), OperationError> {
    let video = video_mut(project, video_id)?;
    let end = video.duration();

    for &music_id in music_ids {
        let Some(index) = video
            .music
            .iter()
            .position(|music| music.music_id == music_id && end < old_end && music.start >= end)
        else {
            continue;
        };
        let music = &video.music[index];
        let (length, wanted) = (music.duration, (music.start - (old_end - end)).max(0));

        let mut taken: Vec<_> = video
            .music
            .iter()
            .filter(|other| other.track == music.track && other.music_id != music_id)
            .map(|other| (other.start, other.start + other.duration))
            .collect();
        taken.sort_unstable();
        let froms = std::iter::once(0).chain(taken.iter().map(|&(_, to)| to));
        let tos = taken.iter().map(|&(from, _)| from).chain([i64::MAX]);
        let place = froms
            .zip(tos)
            .filter(|&(from, to)| from < to && from < end)
            .map(|(from, to)| (wanted.min(to - length).max(from), to))
            .min_by_key(|&(start, to)| (to - start < length, start.abs_diff(wanted)));

        if let Some((start, to)) = place {
            let music = &mut video.music[index];
            music.start = start;
            music.duration = length.min(to - start);
            fit_fades(music.duration, &mut music.fade_in, &mut music.fade_out);
        }
    }

    Ok(())
}

/// After the length of the video changed, the music that ended with it ends with it again, with
/// its fade, as far as its source and the next music on its track allow.
fn end_with_video(
    project: &mut Project,
    video_id: VideoId,
    old_end: i64,
    music_ids: &[MusicId],
) -> Result<(), OperationError> {
    let found = video(project, video_id)?;
    let end = found.duration();
    if end == old_end {
        return Ok(());
    }
    let lengths: Vec<(MusicId, i64)> = found
        .music
        .iter()
        .filter(|music| music_ids.contains(&music.music_id) && music.start < end)
        .filter_map(|music| {
            let media = project.media(music.media_id)?;
            let left = media
                .time_base
                .ticks_to_micros(media.duration - music.source_start);
            let next = found
                .music
                .iter()
                .filter(|other| other.track == music.track && other.start > music.start)
                .map(|other| other.start)
                .min()
                .unwrap_or(end);
            let longest = found.frame_rate.micros_to_frames(left);

            Some((music.music_id, longest.min(next.min(end) - music.start)))
        })
        .collect();

    for music in &mut video_mut(project, video_id)?.music {
        let length = lengths.iter().find(|(id, _)| *id == music.music_id);
        if let Some(&(_, length)) = length.filter(|(_, length)| *length > 0) {
            music.duration = length;
            fit_fades(length, &mut music.fade_in, &mut music.fade_out);
        }
    }

    Ok(())
}

/// A fade is never longer than what it fades.
pub(crate) fn fit_fades(duration: i64, fade_in: &mut i64, fade_out: &mut i64) {
    *fade_in = (*fade_in).min(duration);
    *fade_out = (*fade_out).min(duration);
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

fn checked_placement(placement: Option<Placement>, is_main: bool) -> Result<(), OperationError> {
    match placement.and_then(|placement| placement.bad_value(is_main)) {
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
