use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

use crate::animation::{Camera, Keyframe};
use crate::group::Item;
use crate::look::TextLook;
use crate::placement::{ClipBackground, GreenScreen, Placement};
use crate::platform::Platform;
use crate::storage::{MAX_FRAME_SIDE, MIN_FRAME_SIDE};
use crate::text_animation::TextAnimation;
use crate::time::{FrameRate, TimeBase};

/// How many tracks of music or of text a video can have.
pub const MAX_TRACKS: u32 = 32;

/// Draft: version 0 can change without a migration until the owner approves the format.
pub const SCHEMA_VERSION: u32 = 0;

macro_rules! ids {
    ($($name:ident),+) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Ulid);

        impl $name {
            #[allow(clippy::new_without_default)]
            pub fn new() -> Self {
                Self(Ulid::generate())
            }
        }

        impl std::str::FromStr for $name {
            type Err = ulid::DecodeError;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                text.parse().map(Self)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    )+};
}

ids!(
    ProjectId, MediaId, VideoId, ClipId, MusicId, CaptionId, TitleId, OverlayId, MessageId
);

const DEFAULT_WIDTH: u32 = 1080;
const DEFAULT_HEIGHT: u32 = 1920;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub project_id: ProjectId,
    pub name: String,
    pub media: Vec<Media>,
    pub videos: Vec<Video>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Video,
    Audio,
    Image,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub media_id: MediaId,
    pub kind: MediaKind,
    pub name: String,
    /// Relative to the project folder.
    pub file: PathBuf,
    pub time_base: TimeBase,
    /// In ticks of `time_base`. A photo has no length: it is 0.
    pub duration: i64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub is_hdr: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub video_id: VideoId,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    /// The main track. Clips follow each other without gaps, so a clip has no start of its own.
    pub clips: Vec<Clip>,
    pub music: Vec<MusicClip>,
    pub captions: Vec<Caption>,
    pub caption_style: CaptionStyle,
    #[serde(default, skip_serializing_if = "TextLook::is_empty")]
    pub caption_look: TextLook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words_per_line: Option<u32>,
    pub titles: Vec<Title>,
    /// Drawn above the clips; a later one is on top.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<Overlay>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tracks: Tracks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    /// Frames the person marked, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<i64>,
}

/// The head of a track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// Out of the picture and the sound.
    #[serde(default, skip_serializing_if = "is_default")]
    pub is_hidden: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub is_muted: bool,
    /// The person cannot edit it by hand.
    #[serde(default, skip_serializing_if = "is_default")]
    pub is_locked: bool,
    /// Empty for the name the app gives it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Multiplies the volume of what is on a sound track.
    #[serde(default = "full_volume", skip_serializing_if = "is_full_volume")]
    pub volume_percent: u32,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            is_hidden: false,
            is_muted: false,
            is_locked: false,
            name: String::new(),
            volume_percent: full_volume(),
        }
    }
}

fn full_volume() -> u32 {
    100
}

fn is_full_volume(percent: &u32) -> bool {
    *percent == full_volume()
}

impl Track {
    pub fn is_silent(&self) -> bool {
        self.is_hidden || self.is_muted
    }
}

/// Music and text have several tracks; 0 is the lowest row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracks {
    #[serde(default, skip_serializing_if = "is_default")]
    pub main: Track,
    #[serde(default, skip_serializing_if = "is_default")]
    pub overlays: Track,
    // One track is written as an object, as files from before several tracks have it.
    #[serde(
        default,
        skip_serializing_if = "is_one_default_or_none",
        serialize_with = "one_or_many",
        deserialize_with = "from_one_or_many"
    )]
    pub music: Vec<Track>,
    #[serde(default, skip_serializing_if = "is_one_default_or_none")]
    pub text: Vec<Track>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub captions: Track,
}

fn is_one_default_or_none(tracks: &[Track]) -> bool {
    tracks.is_empty() || tracks == [Track::default()]
}

fn one_or_many<S: Serializer>(tracks: &[Track], serializer: S) -> Result<S::Ok, S::Error> {
    match tracks {
        [track] => track.serialize(serializer),
        _ => tracks.serialize(serializer),
    }
}

fn from_one_or_many<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Track>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<Track>),
        One(Track),
    }

    Ok(match OneOrMany::deserialize(deserializer)? {
        OneOrMany::Many(tracks) => tracks,
        OneOrMany::One(track) => vec![track],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Main,
    Overlays,
    Music,
    Text,
    Captions,
}

impl TrackKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "main video",
            Self::Overlays => "overlay",
            Self::Music => "music",
            Self::Text => "text",
            Self::Captions => "captions",
        }
    }
}

impl Tracks {
    /// A track nothing was set on is the default one.
    pub fn get(&self, kind: TrackKind, index: u32) -> Track {
        let listed = |tracks: &[Track]| tracks.get(index as usize).cloned().unwrap_or_default();
        match kind {
            TrackKind::Main => self.main.clone(),
            TrackKind::Overlays => self.overlays.clone(),
            TrackKind::Music => listed(&self.music),
            TrackKind::Text => listed(&self.text),
            TrackKind::Captions => self.captions.clone(),
        }
    }

    pub(crate) fn list_mut(&mut self, kind: TrackKind) -> Option<&mut Vec<Track>> {
        match kind {
            TrackKind::Music => Some(&mut self.music),
            TrackKind::Text => Some(&mut self.text),
            TrackKind::Main | TrackKind::Overlays | TrackKind::Captions => None,
        }
    }

    pub(crate) fn set(&mut self, kind: TrackKind, index: u32, track: Track) {
        let index = index as usize;
        match kind {
            TrackKind::Main => self.main = track,
            TrackKind::Overlays => self.overlays = track,
            TrackKind::Captions => self.captions = track,
            TrackKind::Music | TrackKind::Text => {
                if let Some(tracks) = self.list_mut(kind) {
                    if tracks.len() <= index {
                        tracks.resize_with(index + 1, Track::default);
                    }
                    tracks[index] = track;
                }
            }
        }
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub clip_id: ClipId,
    pub media_id: MediaId,
    /// In ticks of the source.
    pub source_start: i64,
    /// In frames on the timeline.
    pub duration: i64,
    pub speed_percent: u32,
    pub volume_percent: u32,
    /// Silent while set; the volume stays for when the sound is on again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_muted: bool,
    pub color: ColorAdjustment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
    /// Between this clip and the next one. On the last clip it waits for a next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub green_screen: Option<GreenScreen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<ClipBackground>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<Camera>,
    /// Shows one picture of the source and is silent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_frozen: bool,
    /// The sound comes up and dies away over these frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Film,
    Blur,
    Vignette,
    Grain,
    Vhs,
    Glow,
    Glitch,
    Mirror,
    ChannelSplit,
    Shake,
    Pulse,
    Flash,
    Pixels,
    Flare,
    Sharpen,
    Duotone,
}

impl EffectKind {
    pub const ALL: [Self; 16] = [
        Self::Film,
        Self::Blur,
        Self::Vignette,
        Self::Grain,
        Self::Vhs,
        Self::Glow,
        Self::Glitch,
        Self::Mirror,
        Self::ChannelSplit,
        Self::Shake,
        Self::Pulse,
        Self::Flash,
        Self::Pixels,
        Self::Flare,
        Self::Sharpen,
        Self::Duotone,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    Warm,
    Cool,
    Vivid,
    Soft,
    Mono,
    Noir,
    Vintage,
    Cinema,
}

impl FilterKind {
    pub const ALL: [Self; 8] = [
        Self::Warm,
        Self::Cool,
        Self::Vivid,
        Self::Soft,
        Self::Mono,
        Self::Noir,
        Self::Vintage,
        Self::Cinema,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    pub kind: FilterKind,
    pub strength_percent: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effect {
    pub kind: EffectKind,
    pub strength_percent: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Dissolve,
    ThroughBlack,
    ThroughWhite,
    SlideOver,
    // Saved as `slide` since the first projects.
    #[serde(rename = "slide")]
    Push,
    Wipe,
    Zoom,
    ZoomOut,
    Whip,
    Rotate,
    Blur,
    Flash,
    Glitch,
    Pixels,
    Circle,
}

impl TransitionKind {
    pub const ALL: [Self; 15] = [
        Self::Dissolve,
        Self::ThroughBlack,
        Self::ThroughWhite,
        Self::SlideOver,
        Self::Push,
        Self::Wipe,
        Self::Zoom,
        Self::ZoomOut,
        Self::Whip,
        Self::Rotate,
        Self::Blur,
        Self::Flash,
        Self::Glitch,
        Self::Pixels,
        Self::Circle,
    ];
}

/// It lies over the cut, half on each side, so it never changes the length of the video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedTransition")]
pub struct Transition {
    pub kind: TransitionKind,
    /// In frames on the timeline.
    pub duration: i64,
    /// Without one, the swoosh of its own kind plays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<TransitionSound>,
}

impl Transition {
    /// The kind whose swoosh plays at this cut.
    pub fn swoosh(&self) -> Option<TransitionKind> {
        match self.sound {
            None => Some(self.kind),
            Some(TransitionSound::Of(kind)) => Some(kind),
            Some(TransitionSound::Silent) => None,
        }
    }
}

/// Saved as `none` or the name of a transition kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionSound {
    Silent,
    Of(TransitionKind),
}

impl TransitionSound {
    pub fn parse(name: &str) -> Option<Self> {
        if name == "none" {
            return Some(Self::Silent);
        }
        serde_json::from_value(name.into()).ok().map(Self::Of)
    }
}

impl Serialize for TransitionSound {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Silent => serializer.serialize_str("none"),
            Self::Of(kind) => kind.serialize(serializer),
        }
    }
}

#[derive(Deserialize)]
struct SavedTransition {
    kind: TransitionKind,
    duration: i64,
    /// Any value: a sound this version does not know must not stop the project from opening.
    #[serde(default)]
    sound: Option<serde_json::Value>,
    /// The form before `sound`.
    #[serde(default)]
    has_sound: Option<bool>,
}

impl From<SavedTransition> for Transition {
    fn from(saved: SavedTransition) -> Self {
        let sound = match saved.sound {
            Some(value) => value.as_str().and_then(TransitionSound::parse),
            None => (saved.has_sound == Some(false)).then_some(TransitionSound::Silent),
        };

        Self {
            kind: saved.kind,
            duration: saved.duration,
            sound,
        }
    }
}

/// Every value is from -100 to 100, and 0 changes nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorAdjustment {
    pub brightness: i32,
    pub contrast: i32,
    pub saturation: i32,
    pub temperature: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub exposure: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub highlights: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub shadows: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub whites: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub blacks: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tint: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub vibrance: i32,
    #[serde(default, skip_serializing_if = "is_default")]
    pub fade: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MusicClip {
    pub music_id: MusicId,
    pub media_id: MediaId,
    /// In frames on the timeline.
    pub start: i64,
    pub duration: i64,
    pub source_start: i64,
    pub volume_percent: u32,
    /// The sound comes up and dies away over these frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: i64,
    #[serde(default, skip_serializing_if = "is_default")]
    pub track: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionStyle {
    #[default]
    Plain,
    Outline,
    Plate,
    CurrentWord,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Caption {
    pub caption_id: CaptionId,
    pub start: i64,
    pub duration: i64,
    pub text: String,
    /// What this phrase alone changes in the look of the track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<TextLook>,
    /// When each word of `text` is heard. Empty for a caption written by hand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<CaptionWord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptionWord {
    /// In frames from the start of the caption.
    pub start: i64,
    pub duration: i64,
    pub text: String,
    #[serde(default)]
    pub is_key: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleStyle {
    #[default]
    Large,
    Plate,
    Spaced,
    Outline,
    Step,
    Underline,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub title_id: TitleId,
    pub start: i64,
    pub duration: i64,
    pub text: String,
    pub style: TitleStyle,
    /// The center, in thousandths of the frame width and height.
    pub center_x: i32,
    pub center_y: i32,
    pub scale_percent: u32,
    #[serde(default, skip_serializing_if = "TextLook::is_empty")]
    pub look: TextLook,
    #[serde(default, skip_serializing_if = "is_default")]
    pub track: u32,
    #[serde(default, skip_serializing_if = "TextAnimation::is_empty")]
    pub animation: TextAnimation,
}

/// A video or a picture above the main track: a meme, a picture in picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Overlay {
    pub overlay_id: OverlayId,
    pub media_id: MediaId,
    pub start: i64,
    pub duration: i64,
    pub source_start: i64,
    /// The center, in thousandths of the frame width and height.
    pub center_x: i32,
    pub center_y: i32,
    /// At 100 the whole picture fits into the frame.
    pub scale_percent: u32,
    pub volume_percent: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub green_screen: Option<GreenScreen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
    /// The sound comes up and dies away over these frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: i64,
}

/// A clip of the main track with its derived position.
#[derive(Clone, Copy, Debug)]
pub struct PlacedClip<'a> {
    pub index: usize,
    pub start: i64,
    pub clip: &'a Clip,
}

/// A transition with its derived position. Short clips make it shorter than it was set.
#[derive(Clone, Copy, Debug)]
pub struct PlacedTransition<'a> {
    pub from: PlacedClip<'a>,
    pub to: PlacedClip<'a>,
    pub transition: Transition,
    pub start: i64,
    pub duration: i64,
}

impl PlacedTransition<'_> {
    pub fn contains(&self, frame: i64) -> bool {
        (self.start..self.start + self.duration).contains(&frame)
    }

    /// From 0 to 1, never exactly at an end: the first frame already shows the transition.
    pub fn progress(&self, frame: i64) -> f32 {
        (frame - self.start + 1) as f32 / (self.duration + 1) as f32
    }
}

impl PlacedClip<'_> {
    pub fn end(&self) -> i64 {
        self.start + self.clip.duration
    }
}

fn is_zero(frames: &i64) -> bool {
    *frames == 0
}

impl Media {
    /// An animation that starts over when it ends.
    pub fn is_loop(&self) -> bool {
        self.file
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
    }
}

impl Media {
    pub(crate) fn frame(&self) -> (u32, u32) {
        let longer = self.width.max(self.height).max(1);
        let capped = longer.min(MAX_FRAME_SIDE);
        let fit = |side: u32| {
            let scaled = u64::from(side) * u64::from(capped) / u64::from(longer);
            (scaled as u32 & !1).max(MIN_FRAME_SIDE)
        };
        (fit(self.width), fit(self.height))
    }
}

impl Project {
    pub fn source_frame(&self, video: &Video) -> Option<(u32, u32)> {
        let mut media = video
            .clips
            .iter()
            .filter_map(|clip| self.media(clip.media_id));
        media
            .find(|media| media.kind == MediaKind::Video)
            .map(Media::frame)
    }

    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();

        Self {
            schema_version: SCHEMA_VERSION,
            project_id: ProjectId::new(),
            videos: vec![Video::vertical(name.clone())],
            name,
            media: Vec::new(),
        }
    }

    pub fn media(&self, media_id: MediaId) -> Option<&Media> {
        self.media.iter().find(|media| media.media_id == media_id)
    }

    /// The same project with one video on another frame grid, for an export at another frame rate.
    pub fn with_frame_rate(&self, video_id: VideoId, frame_rate: FrameRate) -> Self {
        let mut project = self.clone();
        let video = project
            .videos
            .iter_mut()
            .find(|video| video.video_id == video_id && video.frame_rate != frame_rate);
        if let Some(video) = video {
            video.move_to_grid(frame_rate);
        }

        project
    }

    pub fn video(&self, video_id: VideoId) -> Option<&Video> {
        self.videos.iter().find(|video| video.video_id == video_id)
    }
}

impl Video {
    /// The rows of one kind: those that were added and those something is on.
    pub fn track_count(&self, kind: TrackKind) -> u32 {
        let (listed, last_used) = match kind {
            TrackKind::Music => (
                self.tracks.music.len(),
                self.music.iter().map(|music| music.track).max(),
            ),
            TrackKind::Text => (
                self.tracks.text.len(),
                self.titles.iter().map(|title| title.track).max(),
            ),
            TrackKind::Main | TrackKind::Overlays | TrackKind::Captions => return 1,
        };

        (listed as u32)
            .max(last_used.map_or(0, |last| last + 1))
            .max(1)
    }

    /// The `wanted` track when it is unlocked and empty in these frames, else the lowest one that
    /// is, else a new one on top. The items of `except` do not count: they are the ones moved.
    pub fn free_track(
        &self,
        kind: TrackKind,
        wanted: u32,
        (start, duration): (i64, i64),
        except: &[Item],
    ) -> u32 {
        let overlaps = |from: i64, length: i64| {
            from < start.saturating_add(duration) && start < from.saturating_add(length)
        };
        let is_free = |track: &u32| {
            !self.tracks.get(kind, *track).is_locked
                && match kind {
                    TrackKind::Music => !self.music.iter().any(|music| {
                        music.track == *track
                            && !except.contains(&Item::Music(music.music_id))
                            && overlaps(music.start, music.duration)
                    }),
                    TrackKind::Text => !self.titles.iter().any(|title| {
                        title.track == *track
                            && !except.contains(&Item::Title(title.title_id))
                            && overlaps(title.start, title.duration)
                    }),
                    TrackKind::Main | TrackKind::Overlays | TrackKind::Captions => true,
                }
        };
        let count = self.track_count(kind);
        if wanted < MAX_TRACKS && is_free(&wanted) {
            return wanted;
        }

        (0..count)
            .find(is_free)
            .unwrap_or(count.min(MAX_TRACKS - 1))
    }

    /// The titles from the lowest track up, the order they are drawn in.
    pub fn titles_by_track(&self) -> Vec<&Title> {
        let mut titles: Vec<&Title> = self.titles.iter().collect();
        titles.sort_by_key(|title| title.track);

        titles
    }

    /// Where new music of `length` frames goes from `from`: its start, its length cut to the
    /// video, and the track with room for it.
    pub fn place_for_music(&self, from: i64, length: i64) -> (i64, i64, u32) {
        let end = self.duration();
        let start = from.clamp(0, (end - 1).max(0));
        let duration = length.min(end - start);

        let track = self.free_track(TrackKind::Music, 0, (start, duration), &[]);

        (start, duration, track)
    }

    /// The first frame that shows a difference.
    pub fn first_change_since(&self, before: &Self) -> i64 {
        let clips = before.placed_clips().map(|placed| placed.clip);
        let clip = self
            .placed_clips()
            .zip(clips.map(Some).chain(std::iter::repeat(None)))
            .find(|(placed, before)| Some(placed.clip) != *before)
            .map(|(placed, _)| placed.start);
        let caption = self
            .captions
            .iter()
            .find(|caption| !before.captions.contains(caption))
            .map(|caption| caption.start);
        let title = self
            .titles
            .iter()
            .find(|title| !before.titles.contains(title))
            .map(|title| title.start);
        let overlay = self
            .overlays
            .iter()
            .find(|overlay| !before.overlays.contains(overlay))
            .map(|overlay| overlay.start);

        clip.or(caption).or(title).or(overlay).unwrap_or(0)
    }

    pub fn has_default_frame(&self) -> bool {
        (self.width, self.height) == (DEFAULT_WIDTH, DEFAULT_HEIGHT)
    }

    pub fn vertical(name: impl Into<String>) -> Self {
        Self {
            video_id: VideoId::new(),
            name: name.into(),
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            frame_rate: FrameRate::THIRTY,
            clips: Vec::new(),
            music: Vec::new(),
            captions: Vec::new(),
            caption_style: CaptionStyle::default(),
            caption_look: TextLook::default(),
            words_per_line: None,
            titles: Vec::new(),
            overlays: Vec::new(),
            tracks: Tracks::default(),
            platform: None,
            markers: Vec::new(),
        }
    }

    fn move_to_grid(&mut self, frame_rate: FrameRate) {
        let old_rate = self.frame_rate;
        let convert = |frame: i64| frame_rate.nearest_frame(old_rate.frames_to_micros(frame));
        let move_span = |start: &mut i64, duration: &mut i64| {
            let end = convert(*start + *duration);
            *start = convert(*start);
            *duration = (end - *start).max(1);
        };

        let mut clip_start = 0;
        for clip in &mut self.clips {
            let mut start = clip_start;
            clip_start += clip.duration;
            move_span(&mut start, &mut clip.duration);
            for keyframe in &mut clip.keyframes {
                keyframe.at = convert(keyframe.at);
            }
            clip.fade_in = convert(clip.fade_in);
            clip.fade_out = convert(clip.fade_out);
            if let Some(transition) = &mut clip.transition {
                transition.duration = convert(transition.duration).max(1);
            }
        }
        for music in &mut self.music {
            move_span(&mut music.start, &mut music.duration);
            music.fade_in = convert(music.fade_in);
            music.fade_out = convert(music.fade_out);
        }
        for caption in &mut self.captions {
            move_span(&mut caption.start, &mut caption.duration);
            for word in &mut caption.words {
                let end = convert(word.start + word.duration);
                word.start = convert(word.start);
                word.duration = end - word.start;
            }
        }
        for title in &mut self.titles {
            move_span(&mut title.start, &mut title.duration);
            for motion in title.animation.motions_mut() {
                motion.duration = convert(motion.duration).max(1);
            }
        }
        for overlay in &mut self.overlays {
            move_span(&mut overlay.start, &mut overlay.duration);
            for keyframe in &mut overlay.keyframes {
                keyframe.at = convert(keyframe.at);
            }
            overlay.fade_in = convert(overlay.fade_in);
            overlay.fade_out = convert(overlay.fade_out);
        }
        self.frame_rate = frame_rate;
    }

    /// In frames. Music never makes the video longer.
    pub fn duration(&self) -> i64 {
        self.clips.iter().map(|clip| clip.duration).sum()
    }

    pub fn placed_clips(&self) -> impl Iterator<Item = PlacedClip<'_>> {
        self.clips
            .iter()
            .enumerate()
            .scan(0, |next_start, (index, clip)| {
                let start = *next_start;
                *next_start += clip.duration;

                Some(PlacedClip { index, start, clip })
            })
    }

    pub fn placed_transitions(&self) -> impl Iterator<Item = PlacedTransition<'_>> {
        self.placed_clips()
            .zip(self.placed_clips().skip(1))
            .filter_map(|(from, to)| {
                let transition = from.clip.transition?;
                let duration = transition
                    .duration
                    .min(from.clip.duration)
                    .min(to.clip.duration);

                Some(PlacedTransition {
                    from,
                    to,
                    transition,
                    start: to.start - duration / 2,
                    duration,
                })
            })
    }

    pub fn clip_at(&self, frame: i64) -> Option<PlacedClip<'_>> {
        self.placed_clips()
            .find(|placed| (placed.start..placed.end()).contains(&frame))
    }

    pub fn placed_clip(&self, clip_id: ClipId) -> Option<PlacedClip<'_>> {
        self.placed_clips()
            .find(|placed| placed.clip.clip_id == clip_id)
    }

    /// What a phrase changes in its style: the look of the track with its own on top.
    pub fn caption_look_of(&self, caption: &Caption) -> TextLook {
        match &caption.look {
            Some(own) => self.caption_look.merged(own),
            None => self.caption_look.clone(),
        }
    }

    pub fn caption_at(&self, frame: i64) -> Option<&Caption> {
        self.captions
            .iter()
            .find(|caption| (caption.start..caption.start + caption.duration).contains(&frame))
    }
}

impl Clip {
    pub fn new(media_id: MediaId, source_start: i64, duration: i64) -> Self {
        Self {
            clip_id: ClipId::new(),
            media_id,
            source_start,
            duration,
            speed_percent: 100,
            volume_percent: 100,
            is_muted: false,
            color: ColorAdjustment::default(),
            filter: None,
            effect: None,
            transition: None,
            placement: None,
            green_screen: None,
            background: None,
            keyframes: Vec::new(),
            camera: None,
            is_frozen: false,
            fade_in: 0,
            fade_out: 0,
        }
    }

    /// The source position shown `frames` after the clip starts, in ticks.
    pub fn source_ticks_at(&self, frames: i64, frame_rate: FrameRate, time_base: TimeBase) -> i64 {
        if self.is_frozen {
            return self.source_start;
        }

        self.source_start + time_base.ticks_of_frames(frames, frame_rate, self.speed_percent)
    }
}
