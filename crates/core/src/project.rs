use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

use crate::animation::{Camera, Keyframe, Property, value_at};
use crate::group::Item;
use crate::look::TextLook;
use crate::operation::{Operation, OperationError, checked_look, checked_span, checked_text};
use crate::placement::{ClipBackground, GreenScreen, MAX_SCALE_PERCENT, Placement};
use crate::platform::{Platform, PlatformTable};
use crate::sticker::Sticker;
use crate::storage::{MAX_FRAME_SIDE, MIN_FRAME_SIDE};
use crate::style::{StyleOverride, VideoStyle};
use crate::text_animation::TextAnimation;
use crate::time::{FrameRate, TimeBase};
use crate::{DEFAULT_GREEN_STRENGTH, DEFAULT_OVERLAY_SCALE_PERCENT, DEFAULT_OVERLAY_VOLUME};

/// How many tracks of music or of text a video can have.
pub const MAX_TRACKS: u32 = 32;
pub const MAX_ACTIVE_EFFECT_LAYERS: usize = 8;
const MAX_EFFECT_LAYERS: usize = 1000;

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
    ProjectId, MediaId, VideoId, ClipId, MusicId, CaptionId, TitleId, OverlayId, MessageId,
    EffectId
);

const DEFAULT_WIDTH: u32 = 1080;
const DEFAULT_HEIGHT: u32 = 1920;
const CAPTION_CENTER_Y: i32 = 720;
const BAR_HEIGHT_PERCENT: u32 = 2;
/// From the edge of a frame with no platform, in thousandths of its height.
const BAR_MARGIN: i32 = 20;
pub const MAX_BRIEF_CHARS: usize = 300;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub project_id: ProjectId,
    pub name: String,
    pub media: Vec<Media>,
    pub videos: Vec<Video>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<Brief>,
}

/// For whom, why and in what tone the videos of the project are made, so that nobody is asked
/// again. Each text is one line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Brief {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audience: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tone: String,
}

impl Brief {
    pub fn is_valid(&self) -> bool {
        [&self.audience, &self.goal, &self.tone].iter().all(|text| {
            text.chars().count() <= MAX_BRIEF_CHARS && !text.chars().any(char::is_control)
        })
    }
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
    #[serde(default, skip_serializing_if = "is_default")]
    pub is_generated: bool,
    /// Taken out of the media list. A video that uses the file still lists and plays it.
    #[serde(default, skip_serializing_if = "is_default")]
    pub is_removed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeneratedVariant {
    pub media_id: MediaId,
    pub original: Clip,
    pub is_extension: bool,
    /// What lay on the original clip, so that going back to it can undo what a shorter result cut.
    #[serde(default, skip_serializing_if = "is_default")]
    pub layers: ClipLayers,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipLayers {
    /// Where the clip started when they were saved.
    pub start: i64,
    pub captions: Vec<Caption>,
    pub titles: Vec<Title>,
    pub overlays: Vec<Overlay>,
    pub effects: Vec<EffectLayer>,
}

pub(crate) const MAX_GENERATED_VARIANTS: usize = 100;
/// Of one kind, saved with a variant.
pub(crate) const MAX_SAVED_LAYERS: usize = 1000;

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
    /// The center of the captions, in thousandths of the frame height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption_center_y: Option<i32>,
    /// How key words stand out; empty leaves it to the style.
    #[serde(default, skip_serializing_if = "TextLook::is_empty")]
    pub caption_key_look: TextLook,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_bar: Option<ProgressBar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<VideoStyle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub style_overrides: BTreeMap<ClipId, StyleOverride>,
    pub titles: Vec<Title>,
    /// Drawn above the clips; a later one is on top.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<Overlay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectLayer>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tracks: Tracks,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<Platform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_media_id: Option<MediaId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated_variants: Vec<GeneratedVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_hashtags: Option<Vec<String>>,
    /// Frames the person marked, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgressBar {
    #[schemars(range(min = 0, max = 1000))]
    pub center_y: i32,
    #[schemars(range(min = 1, max = 100))]
    pub height_percent: u32,
    #[schemars(range(min = 0, max = 16777215))]
    pub color: u32,
}

impl ProgressBar {
    pub fn is_valid(self) -> bool {
        (0..=1000).contains(&self.center_y)
            && (1..=100).contains(&self.height_percent)
            && self.color <= 0xff_ffff
    }

    pub fn filled_width(frame: i64, duration: i64, width: u32) -> u32 {
        let last = duration.saturating_sub(1).max(0);
        if last == 0 {
            return width;
        }
        let frame = frame.clamp(0, last) as u128;
        (u128::from(width) * frame / last as u128) as u32
    }

    pub fn vertical_bounds(self, height: u32) -> (u32, u32) {
        let thick = (height * self.height_percent / 100).clamp(1, height.max(1));
        let center = height * self.center_y as u32 / 1000;
        let top = center
            .saturating_sub(thick / 2)
            .min(height.saturating_sub(thick));
        (top, thick)
    }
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
    #[serde(default, skip_serializing_if = "is_default")]
    pub effects: Track,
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
    Effects,
    Music,
    Text,
    Captions,
}

impl TrackKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Main => "main video",
            Self::Overlays => "overlay",
            Self::Effects => "effects",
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
            TrackKind::Effects => self.effects.clone(),
            TrackKind::Music => listed(&self.music),
            TrackKind::Text => listed(&self.text),
            TrackKind::Captions => self.captions.clone(),
        }
    }

    pub(crate) fn list_mut(&mut self, kind: TrackKind) -> Option<&mut Vec<Track>> {
        match kind {
            TrackKind::Music => Some(&mut self.music),
            TrackKind::Text => Some(&mut self.text),
            TrackKind::Main | TrackKind::Overlays | TrackKind::Captions | TrackKind::Effects => {
                None
            }
        }
    }

    pub(crate) fn set(&mut self, kind: TrackKind, index: u32, track: Track) {
        let index = index as usize;
        match kind {
            TrackKind::Main => self.main = track,
            TrackKind::Overlays => self.overlays = track,
            TrackKind::Effects => self.effects = track,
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
    /// Only what the cut-out model finds in the picture is shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_cut_out: bool,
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
    /// Steady noise is taken out of its sound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_denoised: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectLayer {
    pub effect_id: EffectId,
    pub start: i64,
    pub duration: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<EffectKind>,
    /// Of the effect only.
    pub strength_percent: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<Filter>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub color: ColorAdjustment,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
}

impl EffectLayer {
    pub fn end(&self) -> i64 {
        self.start + self.duration
    }

    pub fn effect_at(&self, frame: i64) -> Option<Effect> {
        self.kind.map(|kind| Effect {
            kind,
            strength_percent: self.strength_at(frame),
        })
    }

    pub fn strength_at(&self, frame: i64) -> u32 {
        value_at(
            &self.keyframes,
            Property::EffectStrengthPercent,
            frame - self.start,
            self.strength_percent as f32,
        )
        .round() as u32
    }

    pub fn with_span(&self, start: i64, duration: i64, head: i64) -> Self {
        let mut layer = Self {
            start,
            duration,
            ..self.clone()
        };
        for keyframe in &mut layer.keyframes {
            keyframe.at -= head;
        }
        layer
    }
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
    /// Quieter while a voice speaks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_ducked: bool,
    /// How loud it is along the way; only of the volume, in frames from its start. They take the
    /// place of `volume_percent`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
    /// The clip it travels with: it moves, is cut and goes away with that clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_clip_id: Option<ClipId>,
    /// Somebody speaks in it, so other music gets quieter under it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_voice: bool,
    /// Steady noise is taken out of its sound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_denoised: bool,
}

impl MusicClip {
    /// Whether its volume is zero all through these frames of the video.
    pub fn is_silent_over(&self, frames: Range<i64>) -> bool {
        let still = self.volume_percent as f32;
        let mut frames = frames.map(|frame| frame - self.start);

        frames.all(|at| value_at(&self.keyframes, Property::VolumePercent, at, still) == 0.0)
    }

    /// The volume points after the head moved by `head` frames: they stay on the same moments of
    /// the sound.
    pub fn keyframes_from(&self, head: i64) -> Vec<Keyframe> {
        self.keyframes
            .iter()
            .map(|point| Keyframe {
                at: point.at - head,
                ..*point
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionStyle {
    #[default]
    Plain,
    Outline,
    Plate,
    CurrentWord,
    Accent,
    Marker,
    OneWord,
    Typewriter,
    Handwriting,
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
    /// The style of this phrase when it is not the one of the track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<CaptionStyle>,
    /// When each word of `text` is heard. Empty for a caption written by hand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<CaptionWord>,
    /// The sound it was made for: it stays with that sound. Without one, also when that sound was
    /// deleted, it stays on the picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_music_id: Option<MusicId>,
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
    /// Only what the cut-out model finds in the picture is shown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_cut_out: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Placement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keyframes: Vec<Keyframe>,
    /// The sound comes up and dies away over these frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_in: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fade_out: i64,
    /// Steady noise is taken out of its sound.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_denoised: bool,
    /// Drawn in place of its media, which is then the sticker canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<Sticker>,
}

impl Overlay {
    pub fn new(media_id: MediaId, start: i64, duration: i64, has_green_screen: bool) -> Self {
        Self {
            overlay_id: OverlayId::new(),
            media_id,
            start,
            duration,
            source_start: 0,
            center_x: 500,
            center_y: 500,
            scale_percent: DEFAULT_OVERLAY_SCALE_PERCENT,
            volume_percent: DEFAULT_OVERLAY_VOLUME,
            green_screen: has_green_screen.then_some(GreenScreen::new(DEFAULT_GREEN_STRENGTH)),
            is_cut_out: false,
            placement: None,
            keyframes: Vec::new(),
            fade_in: 0,
            fade_out: 0,
            is_denoised: false,
            sticker: None,
        }
    }
}

/// A clip of the main track with its derived position.
#[derive(Clone, Copy, Debug)]
pub struct PlacedClip<'a> {
    pub index: usize,
    pub start: i64,
    pub clip: &'a Clip,
}

/// `spans` are the start and end of every effect layer of a video, by start.
pub(crate) fn check_layer_count(
    spans: impl Iterator<Item = (i64, i64)>,
) -> Result<(), &'static str> {
    let mut active = Vec::new();
    for (index, (start, end)) in spans.enumerate() {
        if index >= MAX_EFFECT_LAYERS {
            return Err("effect layer");
        }
        active.retain(|end| *end > start);
        active.push(end);
        if active.len() > MAX_ACTIVE_EFFECT_LAYERS {
            return Err("too many overlapping effect layers");
        }
    }

    Ok(())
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
        is_loop_file(&self.file)
    }

    /// Whether it was filmed, and so may cover a jump. A sticker or an animated meme was not: a
    /// photo counts only in a format a camera writes, which has nothing to see through.
    pub fn is_footage(&self) -> bool {
        is_footage_file(self.kind, &self.file)
    }
}

pub(crate) fn is_loop_file(file: &Path) -> bool {
    file.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
}

pub(crate) fn is_footage_file(kind: MediaKind, file: &Path) -> bool {
    match kind {
        MediaKind::Video => !is_loop_file(file),
        MediaKind::Image => file.extension().is_some_and(|extension| {
            ["jpg", "jpeg", "heic", "heif"]
                .iter()
                .any(|photo| extension.eq_ignore_ascii_case(photo))
        }),
        MediaKind::Audio => false,
    }
}

impl Media {
    pub(crate) fn frame(&self) -> (u32, u32) {
        frame_of((self.width, self.height))
    }
}

/// The frame of a video made from a source of this size.
fn frame_of((width, height): (u32, u32)) -> (u32, u32) {
    let longer = width.max(height).max(1);
    let capped = longer.min(MAX_FRAME_SIDE);
    let fit = |side: u32| {
        let scaled = u64::from(side) * u64::from(capped) / u64::from(longer);
        (scaled as u32 & !1).max(MIN_FRAME_SIDE)
    };
    (fit(width), fit(height))
}

impl Overlay {
    /// Makes it a shot over a jump: the whole frame, and silent so the speech below goes on.
    pub fn make_cover(&mut self, video: &Video, media: &Media) {
        // At 100 a picture only fits into the frame.
        let wide = u64::from(media.width) * u64::from(video.height);
        let tall = u64::from(media.height) * u64::from(video.width);
        let filling = (wide.max(tall) * 100).div_ceil(wide.min(tall).max(1));

        self.center_x = 500;
        self.center_y = 500;
        self.scale_percent = filling.min(u64::from(MAX_SCALE_PERCENT)) as u32;
        self.volume_percent = 0;
    }
}

impl Project {
    /// The frames where the main track jumps inside one source video: the person sees a jump
    /// there, unless a transition or a picture above hides it.
    pub fn joins(&self, video: &Video) -> Vec<i64> {
        video
            .placed_clips()
            .zip(video.placed_clips().skip(1))
            .filter(|(before, after)| {
                let (clip, next) = (before.clip, after.clip);
                let source = self
                    .media(clip.media_id)
                    .filter(|media| media.kind == MediaKind::Video);
                clip.media_id == next.media_id
                    && clip.transition.is_none()
                    && source.is_some_and(|media| {
                        let time_base = media.time_base;
                        let end = clip.source_ticks_at(clip.duration, video.frame_rate, time_base);
                        let one_frame = time_base.ticks_of_frames(1, video.frame_rate, 100);
                        (next.source_start - end).abs() > one_frame
                    })
            })
            .map(|(_, after)| after.start)
            .collect()
    }

    /// `None`: `video` keeps its frame when a source of this kind and size joins it.
    pub fn first_video_frame(
        &self,
        video: &Video,
        kind: MediaKind,
        size: (u32, u32),
    ) -> Option<(u32, u32)> {
        let is_first_video = kind == MediaKind::Video
            && video.has_default_frame()
            // A platform is a format somebody chose.
            && video.platform.is_none()
            && self.source_frame(video).is_none();

        is_first_video.then(|| frame_of(size))
    }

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
            brief: None,
        }
    }

    pub fn media(&self, media_id: MediaId) -> Option<&Media> {
        self.media.iter().find(|media| media.media_id == media_id)
    }

    pub fn is_media_used(&self, media_id: MediaId) -> bool {
        self.videos
            .iter()
            .any(|video| video.media_ids().any(|used| used == media_id))
    }

    /// The media of the project as a person and the agent see it: no canvas of the stickers.
    pub fn listed_media(&self) -> impl Iterator<Item = &Media> {
        self.media.iter().filter(|media| {
            !media.is_sticker_canvas() && (!media.is_removed || self.is_media_used(media.media_id))
        })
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

    /// The video to open: this one, or the first when the project no longer has it.
    pub fn video_or_first(&self, video_id: Option<VideoId>) -> &Video {
        video_id
            .and_then(|video_id| self.video(video_id))
            .unwrap_or(&self.videos[0])
    }

    pub fn video(&self, video_id: VideoId) -> Option<&Video> {
        self.videos.iter().find(|video| video.video_id == video_id)
    }
}

impl Video {
    /// Every file the video shows or plays, its cover and what its variants keep.
    pub fn media_ids(&self) -> impl Iterator<Item = MediaId> + '_ {
        let clips = self.clips.iter().flat_map(|clip| {
            let background = match clip.background {
                Some(ClipBackground::Image { media_id }) => Some(media_id),
                _ => None,
            };
            [Some(clip.media_id), background].into_iter().flatten()
        });
        let variants = self.generated_variants.iter().flat_map(|variant| {
            let overlays = variant.layers.overlays.iter();
            [variant.media_id, variant.original.media_id]
                .into_iter()
                .chain(overlays.map(|overlay| overlay.media_id))
        });

        clips
            .chain(self.music.iter().map(|music| music.media_id))
            .chain(self.overlays.iter().map(|overlay| overlay.media_id))
            .chain(variants)
            .chain(self.cover_media_id)
    }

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
            TrackKind::Main | TrackKind::Overlays | TrackKind::Captions | TrackKind::Effects => {
                return 1;
            }
        };

        (listed as u32)
            .max(last_used.map_or(0, |last| last + 1))
            .max(1)
    }

    /// Whether the track is unlocked and empty in these frames. The items of `except` do not
    /// count: they are the ones moved.
    pub fn is_free_track(
        &self,
        kind: TrackKind,
        track: u32,
        (start, duration): (i64, i64),
        except: &[Item],
    ) -> bool {
        let overlaps = |from: i64, length: i64| {
            from < start.saturating_add(duration) && start < from.saturating_add(length)
        };

        !self.tracks.get(kind, track).is_locked
            && match kind {
                TrackKind::Music => !self.music.iter().any(|music| {
                    music.track == track
                        && !except.contains(&Item::Music(music.music_id))
                        && overlaps(music.start, music.duration)
                }),
                TrackKind::Text => !self.titles.iter().any(|title| {
                    title.track == track
                        && !except.contains(&Item::Title(title.title_id))
                        && overlaps(title.start, title.duration)
                }),
                TrackKind::Main
                | TrackKind::Overlays
                | TrackKind::Captions
                | TrackKind::Effects => true,
            }
    }

    /// The `wanted` track when it is free in these frames, else the lowest one that is, else a
    /// new one on top.
    pub fn free_track(
        &self,
        kind: TrackKind,
        wanted: u32,
        span: (i64, i64),
        except: &[Item],
    ) -> u32 {
        let is_free = |track: &u32| self.is_free_track(kind, *track, span, except);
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

    /// The place in the main track of the cut nearest to `frame`.
    pub fn cut_near(&self, frame: i64) -> usize {
        self.placed_clips()
            .take_while(|placed| placed.start + placed.clip.duration / 2 < frame)
            .count()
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
            caption_center_y: None,
            caption_key_look: TextLook::default(),
            progress_bar: None,
            style: None,
            style_overrides: BTreeMap::new(),
            titles: Vec::new(),
            overlays: Vec::new(),
            effects: Vec::new(),
            tracks: Tracks::default(),
            platform: None,
            markers: Vec::new(),
            cover_ms: None,
            cover_media_id: None,
            generated_variants: Vec::new(),
            post_text: None,
            post_hashtags: None,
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
            if let Some(camera) = &mut clip.camera {
                if let Some(timing) = &mut camera.timing {
                    timing.offset = convert(timing.offset);
                    timing.length = convert(timing.length).max(1);
                }
                for shake in &mut camera.shakes {
                    *shake = convert(*shake);
                }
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
            for keyframe in &mut music.keyframes {
                keyframe.at = convert(keyframe.at);
            }
        }
        for caption in &mut self.captions {
            let old_start = caption.start;
            move_span(&mut caption.start, &mut caption.duration);
            // Each edge is rounded as a frame of the video, as the end of the caption is.
            for word in &mut caption.words {
                let end = convert(old_start + word.start + word.duration) - caption.start;
                word.start = convert(old_start + word.start) - caption.start;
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
            if let Some(sticker) = &mut overlay.sticker {
                sticker.appear_frames = convert(sticker.appear_frames);
            }
            move_span(&mut overlay.start, &mut overlay.duration);
            for keyframe in &mut overlay.keyframes {
                keyframe.at = convert(keyframe.at);
            }
            overlay.fade_in = convert(overlay.fade_in);
            overlay.fade_out = convert(overlay.fade_out);
        }
        for layer in &mut self.effects {
            move_span(&mut layer.start, &mut layer.duration);
            for keyframe in &mut layer.keyframes {
                keyframe.at = convert(keyframe.at);
            }
        }
        self.frame_rate = frame_rate;
    }

    /// In frames. Music never makes the video longer.
    pub fn duration(&self) -> i64 {
        self.clips.iter().map(|clip| clip.duration).sum()
    }

    pub fn is_clip_audible(&self, clip: &Clip) -> bool {
        !clip.is_muted
            && !clip.is_frozen
            && !self.tracks.main.is_silent()
            && self.tracks.main.volume_percent > 0
            && (clip.volume_percent > 0
                || clip
                    .keyframes
                    .iter()
                    .any(|key| key.property == Property::VolumePercent))
    }

    /// The sounds marked as a voice that are heard within the video.
    pub fn heard_voices(&self) -> impl Iterator<Item = &MusicClip> {
        let end = self.duration();

        self.music.iter().filter(move |music| {
            let track = self.tracks.get(TrackKind::Music, music.track);
            music.is_voice
                && music.start < end
                && !track.is_silent()
                && track.volume_percent > 0
                && (music.volume_percent > 0
                    || music
                        .keyframes
                        .iter()
                        .any(|key| key.property == Property::VolumePercent))
        })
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

    pub(crate) fn has_room_for_layer(&self, start: i64, duration: i64) -> bool {
        let span = |layer: &EffectLayer| (layer.start, layer.end());
        let (before, after) = self
            .effects
            .split_at(self.effects.partition_point(|layer| layer.start <= start));
        let spans = (before.iter().map(span))
            .chain([(start, start + duration)])
            .chain(after.iter().map(span));

        check_layer_count(spans).is_ok()
    }

    /// The two clips at the cut that is closest to `frame`. Of two as close, the earlier one.
    pub fn nearest_cut(&self, frame: i64) -> Option<(PlacedClip<'_>, PlacedClip<'_>)> {
        self.placed_clips()
            .zip(self.placed_clips().skip(1))
            .min_by_key(|(_, to)| (to.start - frame).abs())
    }

    pub fn clip_at(&self, frame: i64) -> Option<PlacedClip<'_>> {
        self.placed_clips()
            .find(|placed| (placed.start..placed.end()).contains(&frame))
    }

    /// Empty when `clip` is not on the video as it is here.
    pub(crate) fn layers_on(&self, clip: &Clip) -> ClipLayers {
        let Some(placed) = self.placed_clips().find(|placed| placed.clip == clip) else {
            return ClipLayers::default();
        };
        let (start, end) = (placed.start, placed.start + clip.duration);
        let is_on = |from: i64, duration: i64| from < end && from + duration > start;

        ClipLayers {
            start,
            // One made for a sound is not on the picture: a swap leaves it with its sound.
            captions: (self.captions_without_lost_sounds())
                .filter(|item| item.anchor_music_id.is_none())
                .filter(|item| is_on(item.start, item.duration))
                .take(MAX_SAVED_LAYERS)
                .collect(),
            titles: (self.titles.iter())
                .filter(|item| is_on(item.start, item.duration))
                .take(MAX_SAVED_LAYERS)
                .cloned()
                .collect(),
            overlays: (self.overlays.iter())
                .filter(|item| is_on(item.start, item.duration))
                .take(MAX_SAVED_LAYERS)
                .cloned()
                .collect(),
            effects: (self.effects.iter())
                .filter(|item| is_on(item.start, item.duration))
                .take(MAX_SAVED_LAYERS)
                .cloned()
                .collect(),
        }
    }

    pub fn placed_clip(&self, clip_id: ClipId) -> Option<PlacedClip<'_>> {
        self.placed_clips()
            .find(|placed| placed.clip.clip_id == clip_id)
    }

    pub fn caption_style_of(&self, caption: &Caption) -> CaptionStyle {
        caption.style.unwrap_or(self.caption_style)
    }

    /// What a phrase changes in its style: the look of the track with its own on top. A phrase
    /// with another style takes nothing of the track, as a new style of the track drops the look.
    pub fn caption_look_of(&self, caption: &Caption) -> TextLook {
        let own = caption.look.clone().unwrap_or_default();
        if self.caption_style_of(caption) == self.caption_style {
            self.caption_look.merged(&own)
        } else {
            own
        }
    }

    /// A new progress bar: at the edge the captions leave free, clear of the platform's buttons.
    pub fn default_progress_bar(&self) -> ProgressBar {
        let platform = self.platform.filter(|_| self.has_platform_buttons());
        let rules = platform.map(|platform| PlatformTable::default().rules(platform));
        let are_captions_on_top = self.caption_center_y.is_some_and(|center| center < 500);
        let covered = rules.map(|rules| {
            if are_captions_on_top {
                rules.bottom_percent
            } else {
                rules.top_percent
            }
        });
        let inset = covered.map_or(BAR_MARGIN, |percent| percent as i32 * 10);
        let from_edge = inset + BAR_HEIGHT_PERCENT as i32 * 5;

        ProgressBar {
            center_y: if are_captions_on_top {
                1000 - from_edge
            } else {
                from_edge
            },
            height_percent: BAR_HEIGHT_PERCENT,
            color: 0xff_ffff,
        }
    }

    /// Where new captions of a vertical video go: above the buttons of the platforms.
    pub fn default_caption_center_y(&self) -> Option<i32> {
        let is_free = self.caption_center_y.is_none() && self.height > self.width;

        is_free.then_some(CAPTION_CENTER_Y)
    }

    /// The first phrase of a video also moves the captions to their usual place.
    pub fn add_caption(&self, caption: Caption) -> Operation {
        let video_id = self.video_id;
        let added = Operation::AddCaption { video_id, caption };
        match self.default_caption_center_y() {
            Some(center_y) if self.captions.is_empty() => Operation::Batch {
                operations: vec![
                    added,
                    Operation::SetCaptionSettings {
                        video_id,
                        words_per_line: self.words_per_line,
                        center_y: Some(center_y),
                        key_look: self.caption_key_look.clone(),
                    },
                ],
            },
            _ => added,
        }
    }

    /// New captions in place of the old ones, as one step of the history.
    pub fn replace_captions(&self, captions: Vec<Caption>) -> Operation {
        let video_id = self.video_id;
        let deleted = self
            .captions
            .iter()
            .map(|caption| Operation::DeleteCaption {
                video_id,
                caption_id: caption.caption_id,
            });
        let added = captions
            .into_iter()
            .map(|caption| Operation::AddCaption { video_id, caption });
        let placed =
            self.default_caption_center_y()
                .map(|center_y| Operation::SetCaptionSettings {
                    video_id,
                    words_per_line: self.words_per_line,
                    center_y: Some(center_y),
                    key_look: self.caption_key_look.clone(),
                });

        Operation::Batch {
            operations: deleted.chain(added).chain(placed).collect(),
        }
    }

    /// Whether the video can take this phrase: its words, its look and its time.
    pub fn check_caption(&self, caption: &Caption) -> Result<(), OperationError> {
        checked_text(&caption.text)?;
        caption.look.as_ref().map_or(Ok(()), checked_look)?;
        checked_span(self, caption.start, caption.duration)
    }

    pub fn shown_key_look(&self) -> TextLook {
        if self.caption_key_look.is_empty() {
            self.caption_style.key_look()
        } else {
            self.caption_key_look.clone()
        }
    }

    pub fn caption_key_look_of(&self, caption: &Caption) -> TextLook {
        let style = self.caption_style_of(caption);
        if style == self.caption_style {
            self.shown_key_look()
        } else {
            style.key_look()
        }
    }

    /// The phrase shown at `frame`. Where a clip brought its speech under a voiceover, the one of
    /// the voiceover, as `captions_from_speech` has it.
    pub fn caption_at(&self, frame: i64) -> Option<&Caption> {
        let is_shown =
            |caption: &&Caption| (caption.start..caption.start + caption.duration).contains(&frame);
        let mut shown = self.captions.iter().filter(is_shown);

        shown
            .find(|caption| self.is_on_sound(caption))
            .or_else(|| self.captions.iter().find(is_shown))
    }

    /// The captions, where one whose sound was deleted names none.
    pub(crate) fn captions_without_lost_sounds(&self) -> impl Iterator<Item = Caption> {
        self.captions.iter().map(|caption| Caption {
            anchor_music_id: caption
                .anchor_music_id
                .filter(|_| self.is_on_sound(caption)),
            ..caption.clone()
        })
    }

    /// Whether the sound the caption was made for is still in the video.
    pub(crate) fn is_on_sound(&self, caption: &Caption) -> bool {
        caption
            .anchor_music_id
            .is_some_and(|id| self.music.iter().any(|music| music.music_id == id))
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
            is_denoised: false,
            color: ColorAdjustment::default(),
            filter: None,
            effect: None,
            transition: None,
            placement: None,
            green_screen: None,
            is_cut_out: false,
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
