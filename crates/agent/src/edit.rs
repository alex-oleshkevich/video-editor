use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    Border, Camera, Caption, CaptionId, CaptionStyle, Clip, ClipBackground, ClipId,
    ColorAdjustment, Crop, Edge, Effect, EffectId, EffectKind, EffectLayer, FONT_FAMILIES, Filter,
    FilterKind, Framing, GreenScreen, Item, Keyframe, MAX_BRIEF_CHARS, Media, MediaId, MediaKind,
    Motion, MusicClip, MusicId, Operation, OperationError, Overlay, OverlayId, PORTRAIT_FRAME,
    PlacedClip, Placement, Platform, PlatformTable, Project, Property, SQUARE_FRAME, SoundItem,
    StickerKind, TALL_FRAME, Target, TextAnimation, TextEffect, TextLook, Title, TitleId,
    TitleStyle, TrackKind, Transition, TransitionKind, TransitionSound, Video, VideoId, VideoStyle,
    WIDE_FRAME, framed, sound_of_caption, value_at,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

pub(crate) const MAX_TIME_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_DELETED: usize = 100;
const MAX_SET_MARKERS: usize = 1000;
const MAX_REPLACED_CAPTIONS: usize = 1000;
const MICROS_PER_MS: i64 = 1000;
const MAX_VIDEO_NAME_CHARS: usize = 80;
const TITLE_SCALE_PERCENT: u32 = 100;
/// Letters of a title of this size, in the units of `TextLook`, are read at a glance on a phone.
const READABLE_TITLE_SIZE: u32 = 24;

/// An edit in the units of the tools. `operation` turns it into the units of the project.
const CAPTION_STYLES: [&str; 9] = [
    "plain",
    "outline",
    "plate",
    "current_word",
    "accent",
    "marker",
    "one_word",
    "typewriter",
    "handwriting",
];

#[derive(Clone, Debug, PartialEq)]
pub enum EditRequest {
    SetLook(SetLook),
    SetProgressBar(SetProgressBar),
    AddClip(AddClip),
    SplitClip(SplitClip),
    TrimClip(TrimClip),
    MoveClip(MoveClip),
    DeleteClips(DeleteClips),
    DuplicateClips(DuplicateClips),
    SetMarkers(SetMarkers),
    SetTrack(SetTrack),
    AddTrack(AddTrack),
    DeleteTrack(DeleteTrack),
    RenameVideo(RenameVideo),
    ReplaceClipSource(ReplaceClipSource),
    CopyClipSettings(CopyClipSettings),
    DetachAudio(DetachAudio),
    SetSpeed(SetSpeed),
    SetColor(SetColor),
    SetEffect(SetEffect),
    AddEffectLayer(AddEffectLayer),
    SetEffectLayer(SetEffectLayer),
    DeleteEffectLayer(DeleteEffectLayer),
    SetTransition(SetTransition),
    AddText(AddText),
    SetText(SetText),
    DeleteText(DeleteText),
    SetCaptions(SetCaptions),
    AddCaption(AddCaption),
    ReplaceCaptions(ReplaceCaptions),
    SetCaption(SetCaption),
    DeleteCaptions(DeleteCaptions),
    SetAudio(SetAudio),
    SetPlacement(SetPlacement),
    SetBackground(SetBackground),
    SetFormat(SetFormat),
    SetCover(SetCover),
    WritePost(WritePost),
    SetBrief(SetBrief),
    SetOverlay(SetOverlay),
    DeleteOverlay(DeleteOverlay),
    DeleteSound(DeleteSound),
    Animate(Animate),
    FreezeFrame(FreezeFrame),
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceClipSource {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(with = "String")]
    pub media_id: MediaId,
    #[schemars(description = "Start in the new source, in ms")]
    pub from_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyClipSettings {
    #[schemars(with = "String")]
    pub from_clip_id: ClipId,
    #[schemars(with = "Vec<String>")]
    pub to_clip_ids: Vec<ClipId>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DuplicateClips {
    #[schemars(with = "Vec<String>")]
    pub clip_ids: Vec<ClipId>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetMarkers {
    #[schemars(description = "Ms from the start of the video")]
    pub at_ms: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetTrack {
    kind: TrackKindArgument,
    pub index: u32,
    pub name: Option<String>,
    pub is_hidden: Option<bool>,
    pub is_muted: Option<bool>,
    pub volume_percent: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TrackKindArgument {
    Main,
    Overlays,
    Music,
    Text,
    Captions,
    Effects,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SequenceKind {
    Music,
    Text,
}

impl SequenceKind {
    fn kind(self) -> TrackKind {
        match self {
            Self::Music => TrackKind::Music,
            Self::Text => TrackKind::Text,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddTrack {
    kind: SequenceKind,
}

impl AddTrack {
    pub fn index_in(&self, video: &Video) -> u32 {
        video.track_count(self.kind.kind())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteTrack {
    kind: SequenceKind,
    pub index: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameVideo {
    #[schemars(with = "String", description = "Id from list_videos")]
    pub video_id: VideoId,
    #[schemars(length(min = 1, max = 80))]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetProgressBar {
    pub is_enabled: bool,
    #[schemars(range(min = 0, max = 1000))]
    pub center_y: Option<i32>,
    #[schemars(range(min = 1, max = 100))]
    pub height_percent: Option<u32>,
    #[schemars(range(min = 0, max = 16777215))]
    pub color: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StyleChoice {
    Calm,
    Upbeat,
    Film,
    Clean,
    None,
}

impl StyleChoice {
    fn style(self) -> Option<VideoStyle> {
        match self {
            Self::Calm => Some(VideoStyle::Calm),
            Self::Upbeat => Some(VideoStyle::Upbeat),
            Self::Film => Some(VideoStyle::Film),
            Self::Clean => Some(VideoStyle::Clean),
            Self::None => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetLook {
    #[schemars(description = "none takes the style of the whole video off")]
    pub style: StyleChoice,
    #[schemars(description = "Start of the range, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "End of the range, ms from the start of the video")]
    pub to_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddClip {
    #[schemars(
        with = "Option<String>",
        description = "Id of a video or a photo of the project. Give this or library_id, not both"
    )]
    pub media_id: Option<MediaId>,
    #[schemars(description = "Id from search_library. Give this or media_id, not both")]
    pub library_id: Option<String>,
    #[schemars(description = "Place on the main track, 0 is first")]
    pub index: usize,
    #[schemars(description = "Start in the source file, ms")]
    pub from_ms: i64,
    #[schemars(description = "End in the source file, ms, after from_ms")]
    pub to_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitClip {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(description = "Cut point, ms from the start of the video (not of the clip)")]
    pub at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrimClip {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(with = "String", extend("enum" = ["start", "end"]))]
    pub edge: Edge,
    #[schemars(description = "How far to move the edge, ms of the video; positive moves it right")]
    pub by_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveClip {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(description = "New place on the main track, 0 is first")]
    pub to_index: usize,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteClips {
    #[schemars(with = "Vec<String>", length(min = 1, max = 100))]
    pub clip_ids: Vec<ClipId>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DetachAudio {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum FrameFormat {
    #[serde(rename = "9:16")]
    Tall,
    #[serde(rename = "4:5")]
    Portrait,
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "16:9")]
    Wide,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetFormat {
    pub format: FrameFormat,
    pub fit: Option<FormatFit>,
    pub platform: Option<Platform>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FormatFit {
    Fill,
    Fit,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCover {
    #[schemars(
        range(min = 0, max = 86400000),
        description = "A frame of the video, ms from its start"
    )]
    pub at_ms: Option<i64>,
    #[schemars(
        with = "Option<String>",
        description = "Id of a picture from the project sources"
    )]
    pub media_id: Option<MediaId>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WritePost {
    #[schemars(length(max = 2200))]
    pub text: String,
    #[schemars(length(max = 30))]
    pub hashtags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetBrief {
    #[schemars(
        length(max = MAX_BRIEF_CHARS),
        description = "Who the videos are for, in one line"
    )]
    pub audience: Option<String>,
    #[schemars(
        length(max = MAX_BRIEF_CHARS),
        description = "What the videos must get from them, in one line"
    )]
    pub goal: Option<String>,
    #[schemars(length(max = MAX_BRIEF_CHARS), description = "How they sound, in one line")]
    pub tone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetSpeed {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(range(min = 10, max = 1000), description = "100 is normal speed")]
    pub speed_percent: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MatchColor {
    #[schemars(with = "String", description = "The clip to change")]
    pub clip_id: ClipId,
    #[schemars(with = "String", description = "The clip whose look to copy")]
    pub like_clip_id: ClipId,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilterChoice {
    #[schemars(
        with = "String",
        extend("enum" = [
            "warm", "cool", "vivid", "soft", "mono", "noir", "vintage", "cinema", "none"
        ]),
        description = "none removes the filter"
    )]
    pub kind: FilterName,
    #[schemars(range(min = 0, max = 100), description = "100 when left out")]
    pub strength_percent: Option<u32>,
}

impl FilterChoice {
    fn filter(self) -> Option<Filter> {
        match self.kind {
            FilterName::Filter(kind) => Some(Filter {
                kind,
                strength_percent: self.strength_percent.unwrap_or(100),
            }),
            FilterName::Without(NoFilter::None) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(untagged, expecting = "there is no such filter")]
pub enum FilterName {
    Filter(FilterKind),
    Without(NoFilter),
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoFilter {
    None,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetColor {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub brightness: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub contrast: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub saturation: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive is warmer, 0 changes nothing")]
    pub temperature: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub exposure: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub highlights: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub shadows: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub whites: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub blacks: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive is more magenta, 0 changes nothing")]
    pub tint: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub vibrance: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive lifts blacks and softens whites, 0 changes nothing")]
    pub fade: Option<i32>,
    pub filter: Option<FilterChoice>,
}

/// The color values of an effect layer, named as in `SetColor`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ColorValues {
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub brightness: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub contrast: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub saturation: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive is warmer, 0 changes nothing")]
    pub temperature: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub exposure: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub highlights: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub shadows: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub whites: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub blacks: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive is more magenta, 0 changes nothing")]
    pub tint: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "0 changes nothing")]
    pub vibrance: Option<i32>,
    #[schemars(range(min = -100, max = 100), description = "Positive lifts blacks and softens whites, 0 changes nothing")]
    pub fade: Option<i32>,
}

impl ColorValues {
    /// A value left out stays as `color` has it.
    fn over(self, color: ColorAdjustment) -> ColorAdjustment {
        ColorAdjustment {
            brightness: self.brightness.unwrap_or(color.brightness),
            contrast: self.contrast.unwrap_or(color.contrast),
            saturation: self.saturation.unwrap_or(color.saturation),
            temperature: self.temperature.unwrap_or(color.temperature),
            exposure: self.exposure.unwrap_or(color.exposure),
            highlights: self.highlights.unwrap_or(color.highlights),
            shadows: self.shadows.unwrap_or(color.shadows),
            whites: self.whites.unwrap_or(color.whites),
            blacks: self.blacks.unwrap_or(color.blacks),
            tint: self.tint.unwrap_or(color.tint),
            vibrance: self.vibrance.unwrap_or(color.vibrance),
            fade: self.fade.unwrap_or(color.fade),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetEffect {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(
        with = "Option<String>",
        extend("enum" = [
            "film", "blur", "vignette", "grain", "vhs", "glow", "glitch", "mirror",
            "channel_split", "shake", "pulse", "flash", "pixels", "flare", "sharpen", "duotone", null
        ]),
        description = "null removes the effect"
    )]
    pub kind: Option<EffectKind>,
    #[schemars(range(min = 0, max = 100))]
    pub strength_percent: u32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetTransition {
    #[schemars(with = "String", description = "The clip before the cut")]
    pub clip_id: ClipId,
    #[schemars(
        with = "Option<String>",
        extend("enum" = [
            "dissolve", "through_black", "through_white", "slide_over", "slide", "wipe", "zoom",
            "zoom_out", "whip", "rotate", "blur", "flash", "glitch", "pixels", "circle", null
        ]),
        description = "null removes the transition"
    )]
    pub kind: Option<TransitionKind>,
    #[schemars(range(min = 1, max = 3000), description = "Length, ms of the video")]
    pub duration_ms: i64,
    #[schemars(
        with = "Option<String>",
        extend("enum" = [
            "none", "dissolve", "through_black", "through_white", "slide_over", "slide", "wipe",
            "zoom", "zoom_out", "whip", "rotate", "blur", "flash", "glitch", "pixels", "circle", null
        ]),
        description = "Left out: the sound of this kind. none is silent, a kind plays its sound"
    )]
    pub sound: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddText {
    #[schemars(length(min = 1, max = 500))]
    pub text: String,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: i64,
    #[schemars(
        with = "String",
        extend("enum" = ["large", "plate", "spaced", "outline", "step", "underline"])
    )]
    pub style: TitleStyle,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center of the text in thousandths of the frame width: 0 left, 500 middle"
    )]
    pub center_x: i32,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center of the text in thousandths of the frame height: 0 top, 500 middle. \
                       Keep a title off faces and the thing the shot shows, often 150-250. \
                       In a Stories video put it below the place for a poll or a link that \
                       the view names"
    )]
    pub center_y: i32,
    #[schemars(
        description = "Text track, 0 is the first. A busy one gives the lowest free one instead"
    )]
    pub track: Option<u32>,
    #[serde(flatten)]
    pub look: TextLook,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetText {
    #[schemars(with = "String")]
    pub title_id: TitleId,
    #[schemars(length(min = 1, max = 500))]
    pub text: Option<String>,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: Option<i64>,
    #[schemars(
        with = "Option<String>",
        extend("enum" = ["large", "plate", "spaced", "outline", "step", "underline", null])
    )]
    pub style: Option<TitleStyle>,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center of the text in thousandths of the frame width: 0 left, 500 middle"
    )]
    pub center_x: Option<i32>,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center of the text in thousandths of the frame height: 0 top, 500 middle"
    )]
    pub center_y: Option<i32>,
    #[schemars(
        description = "How the title comes, leaves and moves meanwhile. It replaces the whole animation; {} removes it"
    )]
    pub animation: Option<SetAnimation>,
    #[schemars(
        description = "Text track, 0 is the first. A busy one gives the lowest free one instead"
    )]
    pub track: Option<u32>,
    #[serde(flatten)]
    pub look: TextLook,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAnimation {
    #[serde(rename = "in")]
    pub enter: Option<SetMotion>,
    #[serde(rename = "out")]
    pub leave: Option<SetMotion>,
    #[serde(rename = "loop")]
    pub repeat: Option<TextEffect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetMotion {
    pub kind: TextEffect,
    #[schemars(range(min = 1, max = 10000), description = "Length, ms of the video")]
    pub duration_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteText {
    #[schemars(with = "String")]
    pub title_id: TitleId,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddCaption {
    #[schemars(length(min = 1, max = 500))]
    pub text: String,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaceCaptions {
    #[schemars(length(min = 1, max = 1000))]
    pub captions: Vec<AddCaption>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCaption {
    #[schemars(with = "String")]
    pub caption_id: CaptionId,
    #[schemars(length(min = 1, max = 500))]
    pub text: Option<String>,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: Option<i64>,
    #[schemars(
        length(max = 20),
        description = "The key words: numbers of the words of the text from 0; [] is none"
    )]
    pub key_word_indices: Option<Vec<usize>>,
    #[schemars(
        with = "Option<String>",
        extend("enum" = CAPTION_STYLES),
        description = "For this phrase only; drops its own look. The track's style returns it"
    )]
    pub style: Option<CaptionStyle>,
    #[schemars(description = "Look of this phrase only, over the track's")]
    pub look: Option<TextLook>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteCaptions {
    #[schemars(with = "Vec<String>", length(min = 1, max = 100))]
    pub caption_ids: Vec<CaptionId>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetCaptions {
    #[schemars(with = "String", extend("enum" = CAPTION_STYLES))]
    pub style: CaptionStyle,
    #[schemars(
        range(min = 0, max = 20),
        description = "Words in a line; 0 lets the line fill"
    )]
    pub words_per_line: Option<u32>,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center, thousandths of the height; 720 clears the platforms' buttons"
    )]
    pub center_y: Option<i32>,
    #[schemars(
        description = "How key words stand out: color, background or size; {} is the style's own"
    )]
    pub key_look: Option<TextLook>,
    #[serde(flatten)]
    pub look: TextLook,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAudio {
    #[schemars(
        with = "Option<String>",
        description = "Give this or music_id, not both"
    )]
    pub clip_id: Option<ClipId>,
    #[schemars(
        with = "Option<String>",
        description = "Give this or clip_id, not both"
    )]
    pub music_id: Option<MusicId>,
    #[schemars(with = "Option<String>", description = "For its fades only")]
    pub overlay_id: Option<OverlayId>,
    #[schemars(
        range(min = 0, max = 200),
        description = "0 is silent, 100 is as recorded"
    )]
    pub volume_percent: Option<u32>,
    #[schemars(description = "The sound comes up over this long, ms of the video; 0 is at once")]
    pub fade_in_ms: Option<i64>,
    #[schemars(description = "The sound dies away over this long, ms of the video; 0 is at once")]
    pub fade_out_ms: Option<i64>,
    #[schemars(
        description = "Music only: a quarter as loud while somebody speaks, so keep its volume at 40 or more"
    )]
    pub is_ducked: Option<bool>,
    #[schemars(
        description = "Music only: somebody speaks in it, so ducked music gets quieter under it"
    )]
    pub is_voice: Option<bool>,
    #[schemars(description = "Steady noise is taken out of its sound")]
    pub is_denoised: Option<bool>,
    #[schemars(description = "Clips only: the sound of the clip is off")]
    pub is_muted: Option<bool>,
    #[schemars(
        description = "Music only: it starts here, ms from the start of the video. Alone it cuts \
                       or brings back the beginning; with to_ms it moves the sound"
    )]
    pub from_ms: Option<i64>,
    #[schemars(
        description = "Music only: it ends here, ms from the start of the video. Alone it \
                       moves the end"
    )]
    pub to_ms: Option<i64>,
    #[schemars(description = "Music only: where its source file starts to play, ms")]
    pub source_from_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetPlacement {
    #[schemars(
        with = "Option<String>",
        description = "Give this or overlay_id, not both"
    )]
    pub clip_id: Option<ClipId>,
    #[schemars(
        with = "Option<String>",
        description = "Give this or clip_id, not both"
    )]
    pub overlay_id: Option<OverlayId>,
    #[schemars(
        range(min = -2000, max = 3000),
        description = "Center in thousandths of the frame width: 0 left, 500 middle. Overlays allow 0 to 1000."
    )]
    pub center_x: Option<i32>,
    #[schemars(
        range(min = -2000, max = 3000),
        description = "Center in thousandths of the frame height: 0 top, 500 middle. Overlays allow 0 to 1000."
    )]
    pub center_y: Option<i32>,
    #[schemars(
        range(min = 10, max = 400),
        description = "100 uses the clip's fill or fit mode. An overlay fits at 100."
    )]
    pub scale_percent: Option<u32>,
    #[schemars(range(min = -360, max = 360), description = "Clockwise")]
    pub rotation_degrees: Option<i32>,
    pub is_mirrored: Option<bool>,
    #[schemars(description = "Cut off each side; all zeros cut nothing")]
    pub crop: Option<Crop>,
    #[schemars(
        description = "Clips only: true fits the whole picture, false fills the frame. It sets \
                       center and scale itself and takes away a blurred background"
    )]
    pub is_fitted: Option<bool>,
    #[schemars(range(min = 0, max = 100))]
    pub opacity_percent: Option<u32>,
    #[schemars(range(min = 0, max = 100), description = "100 is as round as can be")]
    pub corner_percent: Option<u32>,
    #[schemars(description = "A width of 0 takes the border away")]
    pub border: Option<Border>,
    pub has_shadow: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetBackground {
    #[schemars(
        with = "Option<String>",
        description = "Give this or overlay_id, not both"
    )]
    pub clip_id: Option<ClipId>,
    #[schemars(
        with = "Option<String>",
        description = "Give this or clip_id, not both"
    )]
    pub overlay_id: Option<OverlayId>,
    #[serde(default, deserialize_with = "given")]
    #[schemars(
        with = "Option<GreenScreen>",
        description = "Removes a green or blue screen; null brings it back"
    )]
    pub green_screen: Option<Option<GreenScreen>>,
    #[serde(default, deserialize_with = "given")]
    #[schemars(
        with = "Option<ClipBackground>",
        description = "Behind a clip that does not fill the frame; null is black"
    )]
    pub background: Option<Option<ClipBackground>>,
}

/// Tells a `null` from a value that is left out.
fn given<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetOverlay {
    #[schemars(with = "String")]
    pub overlay_id: OverlayId,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: Option<i64>,
    #[schemars(
        range(min = 0, max = 200),
        description = "0 is silent, 100 is as recorded"
    )]
    pub volume_percent: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteSound {
    #[schemars(with = "String")]
    pub music_id: MusicId,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteOverlay {
    #[schemars(with = "String")]
    pub overlay_id: OverlayId,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ToolKeyframe {
    #[schemars(description = "Ms from the start of that clip, overlay, music or effect layer")]
    pub at_ms: i64,
    pub property: Property,
    #[schemars(
        description = "In the units of the property: thousandths of the frame for \
                              center_x and center_y, degrees, or percent"
    )]
    pub value: i32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Animate {
    #[schemars(with = "Option<String>", description = "Effect layer to animate")]
    pub effect_id: Option<EffectId>,
    #[schemars(
        with = "Option<String>",
        description = "Give one of clip_id, overlay_id, music_id and effect_id"
    )]
    pub clip_id: Option<ClipId>,
    #[schemars(with = "Option<String>")]
    pub overlay_id: Option<OverlayId>,
    #[schemars(
        with = "Option<String>",
        description = "For points of its volume only; they take the place of volume_percent"
    )]
    pub music_id: Option<MusicId>,
    #[schemars(description = "An empty list stops them")]
    pub keyframes: Option<Vec<ToolKeyframe>>,
    #[serde(default, deserialize_with = "given")]
    #[schemars(
        with = "Option<Camera>",
        description = "A move of the camera over a clip; null stops it"
    )]
    pub camera: Option<Option<Camera>>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FreezeFrame {
    #[schemars(with = "String")]
    pub clip_id: ClipId,
    #[schemars(description = "The picture to hold, ms from the start of the video")]
    pub at_ms: i64,
    #[schemars(description = "How long to hold it, ms of the video")]
    pub duration_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddSticker {
    pub kind: StickerKind,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: i64,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Thousandths of the frame width; a clear place when left out"
    )]
    pub center_x: Option<i32>,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Thousandths of the frame height; a clear place when left out"
    )]
    pub center_y: Option<i32>,
}

impl AddSticker {
    /// The app writes the file of the sticker canvas before it applies this.
    pub fn operation(
        &self,
        project: &Project,
        video_id: VideoId,
        platforms: &PlatformTable,
    ) -> Result<(Operation, OverlayId)> {
        let video = project
            .video(video_id)
            .context("video is not in the project")?;
        let frame =
            |ms: i64| -> Result<i64> { Ok(video.frame_rate.nearest_frame(checked_micros(ms)?)) };
        let (start, end) = (frame(self.from_ms)?, frame(self.to_ms)?);
        ensure!(start < end, "from_ms must be before to_ms");
        let center = (self.center_x, self.center_y);
        let (operation, overlay) = project
            .add_sticker(video_id, self.kind, (start, end - start), center, platforms)
            .context("video is not in the project")?;

        Ok((operation, overlay.overlay_id))
    }
}

impl EditRequest {
    pub fn operation(&self, project: &Project, video_id: VideoId) -> Result<Operation> {
        let video = project
            .video(video_id)
            .context("video is not in the project")?;
        let frame =
            |ms: i64| -> Result<i64> { Ok(video.frame_rate.nearest_frame(checked_micros(ms)?)) };
        // A time left out keeps its frame: the other edge stays where it is.
        let retimed = |start: i64, duration: i64, from_ms: Option<i64>, to_ms: Option<i64>| {
            let from = from_ms.map(&frame).transpose()?.unwrap_or(start);
            let to = to_ms.map(&frame).transpose()?.unwrap_or(start + duration);
            ensure!(from < to, "from_ms must be before to_ms");
            anyhow::Ok((from, to - from))
        };

        let operation = match *self {
            Self::ReplaceClipSource(ref request) => {
                let media = project
                    .media(request.media_id)
                    .context("media is not in the project: get_project lists the media")?;
                Operation::ReplaceClipSource {
                    video_id,
                    clip_id: request.clip_id,
                    media_id: request.media_id,
                    source_start: media
                        .time_base
                        .micros_to_ticks(checked_micros(request.from_ms)?),
                }
            }
            Self::CopyClipSettings(ref request) => {
                ensure!(
                    (1..=MAX_DELETED).contains(&request.to_clip_ids.len()),
                    "give from 1 to {MAX_DELETED} destination clips"
                );
                let source = placed(video, request.from_clip_id)?.clip;
                let mut operations = Vec::new();
                for &clip_id in &request.to_clip_ids {
                    placed(video, clip_id)?;
                    ensure!(
                        clip_id != source.clip_id,
                        "to_clip_ids holds from_clip_id: choose other clips as destinations"
                    );
                    operations.extend([
                        Operation::SetClipColor {
                            video_id,
                            clip_id,
                            color: source.color,
                        },
                        Operation::SetClipFilter {
                            video_id,
                            clip_id,
                            filter: source.filter,
                        },
                        Operation::SetClipEffect {
                            video_id,
                            clip_id,
                            effect: source.effect,
                        },
                        Operation::SetPlacement {
                            video_id,
                            target: Target::ClipId(clip_id),
                            placement: source.placement.unwrap_or_default(),
                        },
                    ]);
                }
                Operation::Batch { operations }
            }
            Self::DuplicateClips(ref request) => {
                ensure!(
                    (1..=MAX_DELETED).contains(&request.clip_ids.len()),
                    "give from 1 to {MAX_DELETED} clip ids"
                );
                let items = request
                    .clip_ids
                    .iter()
                    .map(|&id| {
                        placed(video, id)?;
                        Ok(Item::Clip(id))
                    })
                    .collect::<Result<Vec<_>>>()?;
                video.duplicate(&items).context("no clips to duplicate")?.0
            }
            Self::SetMarkers(ref request) => {
                ensure!(
                    request.at_ms.len() <= MAX_SET_MARKERS,
                    "too many markers: give at most {MAX_SET_MARKERS}"
                );
                let markers = request
                    .at_ms
                    .iter()
                    .map(|&ms| {
                        let at = frame(ms)?;
                        ensure!(
                            at <= video.duration(),
                            "a marker is past the end of the video: give at_ms up to its length_ms"
                        );
                        Ok(at)
                    })
                    .collect::<Result<Vec<_>>>()?;
                Operation::SetMarkers { video_id, markers }
            }
            Self::SetTrack(ref request) => {
                let SetTrack {
                    kind,
                    index,
                    name,
                    is_hidden,
                    is_muted,
                    volume_percent,
                } = request;
                let kind = match kind {
                    TrackKindArgument::Main => TrackKind::Main,
                    TrackKindArgument::Overlays => TrackKind::Overlays,
                    TrackKindArgument::Music => TrackKind::Music,
                    TrackKindArgument::Text => TrackKind::Text,
                    TrackKindArgument::Captions => TrackKind::Captions,
                    TrackKindArgument::Effects => TrackKind::Effects,
                };
                ensure!(
                    *index < video.track_count(kind),
                    "the video has no track of that kind and index: get_project lists the tracks"
                );
                let mut track = video.tracks.get(kind, *index);
                ensure!(!track.is_locked, OperationError::LockedTrack(kind, *index));
                if let Some(name) = name {
                    track.name.clone_from(name);
                }
                track.is_hidden = is_hidden.unwrap_or(track.is_hidden);
                track.is_muted = is_muted.unwrap_or(track.is_muted);
                track.volume_percent = volume_percent.unwrap_or(track.volume_percent);
                Operation::SetTrack {
                    video_id,
                    kind,
                    index: *index,
                    track,
                }
            }
            Self::AddTrack(ref request) => Operation::AddTrack {
                video_id,
                kind: request.kind.kind(),
            },
            Self::DeleteTrack(ref request) => Operation::DeleteTrack {
                video_id,
                kind: request.kind.kind(),
                index: request.index,
            },
            Self::RenameVideo(ref request) => {
                project
                    .video(request.video_id)
                    .context("video is not in the project: list_videos lists the videos")?;
                Operation::RenameVideo {
                    video_id: request.video_id,
                    name: checked_video_name(&request.name)?,
                }
            }
            Self::SetLook(SetLook {
                style,
                from_ms,
                to_ms,
            }) => {
                ensure!(
                    from_ms.is_some() == to_ms.is_some(),
                    "give both from_ms and to_ms, or neither"
                );
                let range = from_ms.zip(to_ms);
                let style = style.style();
                ensure!(
                    style.is_some() || range.is_none(),
                    "none takes off the style of the whole video: leave out from_ms and to_ms"
                );
                Operation::SetLook {
                    video_id,
                    style,
                    range: range
                        .map(|(from, to)| anyhow::Ok((frame(from)?, frame(to)?)))
                        .transpose()?,
                }
            }
            Self::AddEffectLayer(AddEffectLayer {
                kind,
                strength_percent,
                filter,
                color,
                from_ms,
                to_ms,
            }) => {
                let (start, duration) = retimed(0, video.duration(), Some(from_ms), Some(to_ms))?;
                ensure!(
                    start >= 0 && start + duration <= video.duration(),
                    "the effect range is outside the video: keep it within length_ms"
                );
                let layer = EffectLayer {
                    effect_id: EffectId::new(),
                    start,
                    duration,
                    kind,
                    strength_percent: strength_percent.unwrap_or(100),
                    filter: filter.and_then(FilterChoice::filter),
                    color: color.unwrap_or_default().over(ColorAdjustment::default()),
                    keyframes: Vec::new(),
                };
                ensure!(
                    layer.kind.is_some()
                        || layer.filter.is_some()
                        || layer.color != ColorAdjustment::default(),
                    "give kind, filter or color: a layer without them changes nothing"
                );
                Operation::AddEffectLayer { video_id, layer }
            }
            Self::SetEffectLayer(SetEffectLayer {
                effect_id,
                kind,
                strength_percent,
                filter,
                color,
                from_ms,
                to_ms,
            }) => {
                let layer = effect_layer(video, effect_id)?;
                let (start, duration) = retimed(layer.start, layer.duration, from_ms, to_ms)?;
                ensure!(
                    start >= 0 && start + duration <= video.duration(),
                    "the effect range is outside the video: keep it within length_ms"
                );
                let head = if to_ms.is_none() {
                    start - layer.start
                } else {
                    0
                };
                let mut layer = layer.with_span(start, duration, head);
                layer.kind = kind.or(layer.kind);
                layer.strength_percent = strength_percent.unwrap_or(layer.strength_percent);
                if let Some(choice) = filter {
                    layer.filter = choice.filter();
                }
                layer.color = color.unwrap_or_default().over(layer.color);
                Operation::SetEffectLayer { video_id, layer }
            }
            Self::DeleteEffectLayer(DeleteEffectLayer { effect_id }) => {
                Operation::DeleteEffectLayer {
                    video_id,
                    effect_id,
                }
            }
            Self::AddClip(ref request) => {
                let media_id = request
                    .media_id
                    .context("give exactly one of library_id and media_id")?;
                let media = project
                    .media(media_id)
                    .context("media is not in the project: get_project lists the media")?;
                clip_of(video, media, request)?
            }
            Self::SplitClip(SplitClip { clip_id, at_ms }) => Operation::SplitClip {
                video_id,
                clip_id,
                at: frame(at_ms)? - placed(video, clip_id)?.start,
            },
            Self::TrimClip(TrimClip {
                clip_id,
                edge,
                by_ms,
            }) => Operation::TrimClip {
                video_id,
                clip_id,
                edge,
                by: frame(by_ms)?,
            },
            Self::MoveClip(MoveClip { clip_id, to_index }) => Operation::MoveClip {
                video_id,
                clip_id,
                to_index,
            },
            Self::DetachAudio(DetachAudio { clip_id }) => {
                let clip = placed(video, clip_id)?.clip;
                ensure!(
                    clip.speed_percent == 100,
                    "a sound has no speed: set_speed the clip to 100, then detach its sound"
                );
                ensure!(
                    !clip.is_muted,
                    "the clip is muted, maybe detached already: get_project shows its sounds"
                );
                Operation::DetachSound {
                    video_id,
                    clip_id,
                    music_id: MusicId::new(),
                }
            }
            Self::DeleteClips(DeleteClips { ref clip_ids }) => {
                ensure!(
                    (1..=MAX_DELETED).contains(&clip_ids.len()),
                    "give from 1 to {MAX_DELETED} clip ids"
                );
                let operations = clip_ids
                    .iter()
                    .map(|&clip_id| Operation::DeleteClip { video_id, clip_id })
                    .collect();
                Operation::Batch { operations }
            }
            Self::SetFormat(SetFormat {
                format,
                fit,
                platform,
            }) => {
                ensure!(
                    !video.tracks.main.is_locked,
                    OperationError::LockedTrack(TrackKind::Main, 0)
                );
                ensure!(
                    platform.is_none() || format == FrameFormat::Tall,
                    "Reels, TikTok, Stories and Shorts need 9:16, so nothing was changed: give \
                     format 9:16 or leave out platform"
                );
                let (width, height) = match format {
                    FrameFormat::Tall => TALL_FRAME,
                    FrameFormat::Portrait => PORTRAIT_FRAME,
                    FrameFormat::Square => SQUARE_FRAME,
                    FrameFormat::Wide => WIDE_FRAME,
                };
                let format = Operation::SetVideoFormat {
                    video_id,
                    width,
                    height,
                    platform: platform.or(video.platform),
                };
                let Some(fit) = fit else {
                    return Ok(format);
                };
                let mut operations = vec![format];
                let framing = match fit {
                    FormatFit::Fill => Framing::Fill,
                    FormatFit::Fit => Framing::Fit,
                };
                for clip in &video.clips {
                    let media = project
                        .media(clip.media_id)
                        .context("the file of a clip is missing: tell the person")?;
                    let placement = framed(
                        framing,
                        clip.placement.unwrap_or_default(),
                        (media.width, media.height),
                        (width, height),
                    )
                    .context("the crop cannot fill the frame: leave out fit or crop less")?;
                    operations.push(Operation::SetPlacement {
                        video_id,
                        target: Target::ClipId(clip.clip_id),
                        placement,
                    });
                }
                Operation::Batch { operations }
            }
            Self::SetCover(SetCover {
                at_ms: Some(at_ms),
                media_id: None,
            }) => Operation::SetCover { video_id, at_ms },
            Self::SetCover(SetCover {
                at_ms: None,
                media_id: Some(media_id),
            }) => Operation::SetCoverImage { video_id, media_id },
            Self::SetCover(_) => bail!("give one of at_ms and media_id, not both or neither"),
            Self::WritePost(ref request) => Operation::WritePost {
                video_id,
                text: request.text.clone(),
                hashtags: request.hashtags.clone(),
            },
            Self::SetBrief(SetBrief {
                ref audience,
                ref goal,
                ref tone,
            }) => {
                ensure!(
                    audience.is_some() || goal.is_some() || tone.is_some(),
                    "give audience, goal or tone"
                );
                let mut brief = project.brief.clone().unwrap_or_default();
                for (field, given) in [
                    (&mut brief.audience, audience),
                    (&mut brief.goal, goal),
                    (&mut brief.tone, tone),
                ] {
                    if let Some(given) = given {
                        field.clone_from(given);
                    }
                }
                Operation::SetBrief { video_id, brief }
            }
            Self::SetSpeed(SetSpeed {
                clip_id,
                speed_percent,
            }) => Operation::SetClipSpeed {
                video_id,
                clip_id,
                speed_percent,
            },
            Self::SetColor(ref request) => {
                let mut color = placed(video, request.clip_id)?.clip.color;
                color.brightness = request.brightness.unwrap_or(color.brightness);
                color.contrast = request.contrast.unwrap_or(color.contrast);
                color.saturation = request.saturation.unwrap_or(color.saturation);
                color.temperature = request.temperature.unwrap_or(color.temperature);
                color.exposure = request.exposure.unwrap_or(color.exposure);
                color.highlights = request.highlights.unwrap_or(color.highlights);
                color.shadows = request.shadows.unwrap_or(color.shadows);
                color.whites = request.whites.unwrap_or(color.whites);
                color.blacks = request.blacks.unwrap_or(color.blacks);
                color.tint = request.tint.unwrap_or(color.tint);
                color.vibrance = request.vibrance.unwrap_or(color.vibrance);
                color.fade = request.fade.unwrap_or(color.fade);
                let is_same_color = color == placed(video, request.clip_id)?.clip.color;
                let color = Operation::SetClipColor {
                    video_id,
                    clip_id: request.clip_id,
                    color,
                };
                let Some(choice) = request.filter else {
                    return Ok(color);
                };
                let filter = Operation::SetClipFilter {
                    video_id,
                    clip_id: request.clip_id,
                    filter: choice.filter(),
                };
                // A call for the filter alone reads as that in the history.
                if is_same_color {
                    filter
                } else {
                    Operation::Batch {
                        operations: vec![color, filter],
                    }
                }
            }
            Self::SetEffect(SetEffect {
                clip_id,
                kind,
                strength_percent,
            }) => Operation::SetClipEffect {
                video_id,
                clip_id,
                effect: kind.map(|kind| Effect {
                    kind,
                    strength_percent,
                }),
            },
            Self::SetTransition(SetTransition {
                clip_id,
                kind,
                duration_ms,
                ref sound,
            }) => {
                let sound = sound
                    .as_deref()
                    .map(|name| {
                        TransitionSound::parse(name)
                            .context("there is no such sound: take one of the values of sound")
                    })
                    .transpose()?;
                let duration = frame(duration_ms)?;
                Operation::SetClipTransition {
                    video_id,
                    clip_id,
                    transition: kind.map(|kind| Transition {
                        kind,
                        duration,
                        sound,
                    }),
                }
            }
            Self::AddText(ref request) => {
                ensure!(
                    request.from_ms < request.to_ms,
                    "from_ms must be before to_ms"
                );
                let start = frame(request.from_ms)?;
                let duration = frame(request.to_ms)? - start;
                let title = Title {
                    title_id: TitleId::new(),
                    start,
                    duration,
                    text: request.text.clone(),
                    style: request.style,
                    center_x: request.center_x,
                    center_y: request.center_y,
                    scale_percent: title_scale(request.style, &request.look),
                    look: checked_look(&request.look)?.clone(),
                    track: video.free_track(
                        TrackKind::Text,
                        text_track(video, request.track)?.unwrap_or(0),
                        (start, duration),
                        &[],
                    ),
                    animation: Default::default(),
                };
                Operation::AddTitle { video_id, title }
            }
            Self::SetText(ref request) => {
                ensure!(
                    request.text.is_some()
                        || request.from_ms.is_some()
                        || request.to_ms.is_some()
                        || request.style.is_some()
                        || request.center_x.is_some()
                        || request.center_y.is_some()
                        || request.animation.is_some()
                        || request.track.is_some()
                        || !request.look.is_empty(),
                    "give at least one value to change"
                );
                let mut title = video
                    .titles
                    .iter()
                    .find(|title| title.title_id == request.title_id)
                    .context("title is not in the project: get_project lists the titles")?
                    .clone();
                (title.start, title.duration) =
                    retimed(title.start, title.duration, request.from_ms, request.to_ms)?;
                title.text = request.text.clone().unwrap_or(title.text);
                let mut look = request.look.clone();
                let is_restyled = request.style.is_some_and(|style| style != title.style);
                // The size read from `get_project` and written back changes nothing.
                if !is_restyled && look.size == Some(title.shown_size()) {
                    look.size = None;
                }
                // A new style starts afresh: nothing of the old look stays.
                if is_restyled {
                    title.look = TextLook::default();
                    title.scale_percent = title_scale(request.style.unwrap_or(title.style), &look);
                }
                title.style = request.style.unwrap_or(title.style);
                title.look = title.look.merged(checked_look(&look)?);
                // A size the agent gives is the size that is seen.
                if look.size.is_some() {
                    title.scale_percent = TITLE_SCALE_PERCENT;
                }
                let wanted = text_track(video, request.track)?;
                // As on the timeline: a title that moves takes a free track, a trim keeps its own.
                if wanted.is_some() || (request.from_ms.is_some() && request.to_ms.is_some()) {
                    title.track = video.free_track(
                        TrackKind::Text,
                        wanted.unwrap_or(title.track),
                        (title.start, title.duration),
                        &[Item::Title(title.title_id)],
                    );
                }
                title.center_x = request.center_x.unwrap_or(title.center_x);
                title.center_y = request.center_y.unwrap_or(title.center_y);
                if let Some(animation) = request.animation {
                    let motion = |motion: Option<SetMotion>| -> Result<Option<Motion>> {
                        motion
                            .map(|motion| {
                                let micros = checked_micros(motion.duration_ms)?;
                                Ok(Motion {
                                    kind: motion.kind,
                                    duration: video.frame_rate.micros_to_frames(micros).max(1),
                                })
                            })
                            .transpose()
                    };
                    title.animation = TextAnimation {
                        enter: motion(animation.enter)?,
                        leave: motion(animation.leave)?,
                        repeat: animation.repeat,
                    };
                }
                Operation::UpdateTitle { video_id, title }
            }
            Self::DeleteText(DeleteText { title_id }) => {
                Operation::DeleteTitle { video_id, title_id }
            }
            Self::SetCaption(ref request) => {
                ensure!(
                    request.text.is_some()
                        || request.from_ms.is_some()
                        || request.to_ms.is_some()
                        || request.key_word_indices.is_some()
                        || request.style.is_some()
                        || request.look.is_some(),
                    "give at least one value to change"
                );
                let mut caption = video
                    .captions
                    .iter()
                    .find(|caption| caption.caption_id == request.caption_id)
                    .context("caption is not in the project: get_project lists the captions")?
                    .clone();
                let (start, duration) = retimed(
                    caption.start,
                    caption.duration,
                    request.from_ms,
                    request.to_ms,
                )?;
                if request.from_ms.is_some() || request.to_ms.is_some() {
                    ensure_no_phrase(video, (start, duration), Some(caption.caption_id))?;
                }
                if let Some(text) = &request.text {
                    caption = caption.with_text(text);
                }
                // After the new words: they are timed for the old span.
                caption = caption.with_span(start, duration);
                if let Some(style) = request.style {
                    caption.style = (style != video.caption_style).then_some(style);
                    caption.look = None;
                }
                if let Some(look) = &request.look {
                    let own = caption.look.unwrap_or_default();
                    let own = own.merged(checked_look(look)?);
                    caption.look = (!own.is_empty()).then_some(own);
                }
                if let Some(keys) = &request.key_word_indices {
                    let count = caption.text.split_whitespace().count();
                    ensure!(
                        keys.iter().all(|&key| key < count),
                        "a key word index is too high: the caption has {count} words, numbered \
                         from 0"
                    );
                    caption = caption.with_key_words(keys);
                }
                Operation::UpdateCaption { video_id, caption }
            }
            Self::AddCaption(ref request) => {
                let mut caption = new_caption(video, request, &retimed)?;
                caption.anchor_music_id = sound_of_caption(project, video, &caption);
                ensure_no_phrase(video, (caption.start, caption.duration), None)?;
                video.add_caption(caption)
            }
            Self::ReplaceCaptions(ReplaceCaptions { ref captions }) => {
                ensure!(
                    (1..=MAX_REPLACED_CAPTIONS).contains(&captions.len()),
                    "give from 1 to {MAX_REPLACED_CAPTIONS} captions"
                );
                // The video without the old captions: the new ones are checked only against each other.
                let mut rewritten = Video {
                    captions: Vec::new(),
                    ..video.clone()
                };
                for (index, request) in captions.iter().enumerate() {
                    let item = || format!("captions[{index}]");
                    let mut caption =
                        new_caption(&rewritten, request, &retimed).with_context(item)?;
                    caption.anchor_music_id = sound_of_caption(project, video, &caption);
                    ensure_no_phrase(&rewritten, (caption.start, caption.duration), None)
                        .ok()
                        .context("overlaps an earlier item of the list: give it its own time")
                        .with_context(item)?;
                    rewritten.captions.push(caption);
                }
                video.replace_captions(rewritten.captions)
            }
            Self::DeleteCaptions(DeleteCaptions { ref caption_ids }) => {
                ensure!(
                    (1..=MAX_DELETED).contains(&caption_ids.len()),
                    "give from 1 to {MAX_DELETED} caption ids"
                );
                let operations = caption_ids
                    .iter()
                    .map(|&caption_id| Operation::DeleteCaption {
                        video_id,
                        caption_id,
                    })
                    .collect();
                Operation::Batch { operations }
            }
            Self::SetCaptions(SetCaptions {
                style,
                words_per_line,
                center_y,
                ref key_look,
                ref look,
            }) => {
                let old = if style == video.caption_style {
                    video.caption_look.clone()
                } else {
                    TextLook::default()
                };
                let styled = Operation::SetCaptionStyle {
                    video_id,
                    style,
                    look: old.merged(checked_look(look)?),
                };
                if words_per_line.is_none() && center_y.is_none() && key_look.is_none() {
                    styled
                } else {
                    let settings = Operation::SetCaptionSettings {
                        video_id,
                        words_per_line: words_per_line
                            .map_or(video.words_per_line, |count| (count > 0).then_some(count)),
                        center_y: center_y.or(video.caption_center_y),
                        key_look: match key_look {
                            Some(key_look) => checked_look(key_look)?.clone(),
                            // A new style has just dropped the old one.
                            None if style != video.caption_style => TextLook::default(),
                            None => video.caption_key_look.clone(),
                        },
                    };
                    Operation::Batch {
                        operations: vec![styled, settings],
                    }
                }
            }
            Self::SetProgressBar(SetProgressBar {
                is_enabled,
                center_y,
                height_percent,
                color,
            }) => {
                let old = video
                    .progress_bar
                    .unwrap_or_else(|| video.default_progress_bar());
                Operation::SetProgressBar {
                    video_id,
                    bar: is_enabled.then_some(editor_core::ProgressBar {
                        center_y: center_y.unwrap_or(old.center_y),
                        height_percent: height_percent.unwrap_or(old.height_percent),
                        color: color.unwrap_or(old.color),
                    }),
                }
            }
            Self::SetAudio(ref request) => set_audio(project, video, request, &frame, &retimed)?,
            Self::SetPlacement(ref request) => set_placement(project, video, request)?,
            Self::SetBackground(ref request) => set_background(video, request)?,
            Self::SetOverlay(SetOverlay {
                overlay_id,
                from_ms,
                to_ms,
                volume_percent,
            }) => {
                ensure!(
                    from_ms.is_some() || to_ms.is_some() || volume_percent.is_some(),
                    "give at least one value to change"
                );
                let mut overlay = overlaid(video, overlay_id)?.clone();
                (overlay.start, overlay.duration) =
                    retimed(overlay.start, overlay.duration, from_ms, to_ms)?;
                if let Some(volume_percent) = volume_percent {
                    ensure_no_volume_points(&overlay.keyframes)?;
                    overlay.volume_percent = volume_percent;
                }
                Operation::UpdateOverlay { video_id, overlay }
            }
            Self::DeleteSound(DeleteSound { music_id }) => {
                Operation::DeleteMusic { video_id, music_id }
            }
            Self::DeleteOverlay(DeleteOverlay { overlay_id }) => Operation::DeleteOverlay {
                video_id,
                overlay_id,
            },
            Self::Animate(ref request) => animate(video, request, &frame)?,
            Self::FreezeFrame(FreezeFrame {
                clip_id,
                at_ms,
                duration_ms,
            }) => freeze_frame(
                project,
                video,
                clip_id,
                (frame(at_ms)?, frame(duration_ms)?),
            )?,
        };

        Ok(operation)
    }
}

fn new_caption(
    video: &Video,
    request: &AddCaption,
    retimed: &impl Fn(i64, i64, Option<i64>, Option<i64>) -> Result<(i64, i64)>,
) -> Result<Caption> {
    let (start, duration) = retimed(0, 0, Some(request.from_ms), Some(request.to_ms))?;
    let caption = Caption {
        caption_id: CaptionId::new(),
        start,
        duration,
        text: request.text.clone(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    };
    video.check_caption(&caption)?;

    Ok(caption)
}

/// Only the first of two phrases at one time is shown.
fn ensure_no_phrase(
    video: &Video,
    (start, duration): (i64, i64),
    changed_id: Option<CaptionId>,
) -> Result<()> {
    ensure!(
        !video.captions.iter().any(|other| {
            Some(other.caption_id) != changed_id
                && other.start < start + duration
                && start < other.start + other.duration
        }),
        "a phrase is shown at that time already: change it with set_caption"
    );
    Ok(())
}

/// As in the panel, where volume points take the place of the one volume.
fn ensure_no_volume_points(keyframes: &[Keyframe]) -> Result<()> {
    ensure!(
        !keyframes
            .iter()
            .any(|keyframe| keyframe.property == Property::VolumePercent),
        "volume points set the volume here, so volume_percent changes nothing: change or remove the \
         points with animate"
    );
    Ok(())
}

/// The text track a request names, which has to exist and be open.
fn text_track(video: &Video, wanted: Option<u32>) -> Result<Option<u32>> {
    if let Some(index) = wanted {
        ensure!(
            index < video.track_count(TrackKind::Text),
            "the video has no text track at that index: leave out track or use add_track"
        );
        ensure!(
            !video.tracks.get(TrackKind::Text, index).is_locked,
            OperationError::LockedTrack(TrackKind::Text, index)
        );
    }

    Ok(wanted)
}

pub(crate) fn checked_video_name(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.chars().count() <= MAX_VIDEO_NAME_CHARS
            && !name.chars().any(char::is_control),
        "give a name of one line, at most {MAX_VIDEO_NAME_CHARS} characters"
    );

    Ok(name.to_owned())
}

fn target(clip_id: Option<ClipId>, overlay_id: Option<OverlayId>) -> Result<Target> {
    match (clip_id, overlay_id) {
        (Some(clip_id), None) => Ok(Target::ClipId(clip_id)),
        (None, Some(overlay_id)) => Ok(Target::OverlayId(overlay_id)),
        _ => bail!("give exactly one of clip_id and overlay_id"),
    }
}

/// The values the request leaves out stay as they are.
fn set_placement(project: &Project, video: &Video, request: &SetPlacement) -> Result<Operation> {
    let target = target(request.clip_id, request.overlay_id)?;
    let current = match target {
        Target::ClipId(clip_id) => placed(video, clip_id)?.clip.placement,
        Target::OverlayId(overlay_id) => overlaid(video, overlay_id)?.placement,
    };
    let current = current.unwrap_or_default();
    let mut placement = Placement {
        center_x: request.center_x.or(current.center_x),
        center_y: request.center_y.or(current.center_y),
        scale_percent: request.scale_percent.or(current.scale_percent),
        is_fitted: current.is_fitted,
        rotation_degrees: request.rotation_degrees.unwrap_or(current.rotation_degrees),
        is_mirrored: request.is_mirrored.unwrap_or(current.is_mirrored),
        crop: request
            .crop
            .or(current.crop)
            .filter(|crop| *crop != Crop::default()),
        opacity_percent: request.opacity_percent.unwrap_or(current.opacity_percent),
        corner_percent: request.corner_percent.unwrap_or(current.corner_percent),
        border: request
            .border
            .or(current.border)
            .filter(|border| border.width > 0),
        has_shadow: request.has_shadow.unwrap_or(current.has_shadow),
    };
    let video_id = video.video_id;
    let mut background = None;
    if let Some(is_fitted) = request.is_fitted {
        let Target::ClipId(clip_id) = target else {
            bail!("is_fitted belongs to a clip: leave it out for an overlay");
        };
        ensure!(
            request.center_x.is_none()
                && request.center_y.is_none()
                && request.scale_percent.is_none(),
            "is_fitted sets the center and the scale itself: leave out center_x, center_y and \
             scale_percent"
        );
        let clip = placed(video, clip_id)?.clip;
        let media = project
            .media(clip.media_id)
            .context("the file of the clip is missing: tell the person")?;
        let framing = if is_fitted {
            Framing::Fit
        } else {
            Framing::Fill
        };
        placement = framed(
            framing,
            placement,
            (media.width, media.height),
            (video.width, video.height),
        )
        .context("the crop cannot fill the frame: crop less or leave out is_fitted")?;
        if clip.background == Some(ClipBackground::Blur) {
            background = Some(Operation::SetClipBackground {
                video_id,
                clip_id,
                background: None,
            });
        }
    }
    let placed = Operation::SetPlacement {
        video_id,
        target,
        placement,
    };

    Ok(match background {
        Some(background) => Operation::Batch {
            operations: vec![placed, background],
        },
        None => placed,
    })
}

fn set_background(video: &Video, request: &SetBackground) -> Result<Operation> {
    let video_id = video.video_id;
    let target = target(request.clip_id, request.overlay_id)?;
    let mut operations = Vec::new();

    if let Some(green_screen) = request.green_screen {
        operations.push(Operation::SetGreenScreen {
            video_id,
            target,
            green_screen,
        });
    }
    if let Some(background) = request.background {
        let Target::ClipId(clip_id) = target else {
            bail!("only a clip has a background: leave out background for an overlay");
        };
        operations.push(Operation::SetClipBackground {
            video_id,
            clip_id,
            background,
        });
    }

    one_step(operations, "give green_screen or background")
}

fn set_audio(
    project: &Project,
    video: &Video,
    request: &SetAudio,
    frame: &impl Fn(i64) -> Result<i64>,
    retimed: &impl Fn(i64, i64, Option<i64>, Option<i64>) -> Result<(i64, i64)>,
) -> Result<Operation> {
    let video_id = video.video_id;
    let targets = (request.clip_id, request.music_id, request.overlay_id);
    let (item, (mut fade_in, mut fade_out), keyframes) = match targets {
        (Some(clip_id), None, None) => {
            let clip = placed(video, clip_id)?.clip;
            (
                SoundItem::ClipId(clip_id),
                (clip.fade_in, clip.fade_out),
                &clip.keyframes[..],
            )
        }
        (None, Some(music_id), None) => {
            let music = video.music.iter().find(|music| music.music_id == music_id);
            let fades = music.map_or((0, 0), |music| (music.fade_in, music.fade_out));
            let keyframes = music.map_or(&[][..], |music| &music.keyframes);
            (SoundItem::MusicId(music_id), fades, keyframes)
        }
        (None, None, Some(overlay_id)) => {
            let overlay = overlaid(video, overlay_id)?;
            (
                SoundItem::OverlayId(overlay_id),
                (overlay.fade_in, overlay.fade_out),
                &overlay.keyframes[..],
            )
        }
        _ => bail!("give exactly one of clip_id, music_id and overlay_id"),
    };
    let mut operations = Vec::new();

    // The whole item goes first: the volume and the fades below change it after.
    let is_retimed =
        request.from_ms.is_some() || request.to_ms.is_some() || request.source_from_ms.is_some();
    if is_retimed || request.is_ducked.is_some() || request.is_voice.is_some() {
        let SoundItem::MusicId(music_id) = item else {
            bail!(
                "from_ms, to_ms, source_from_ms, is_ducked and is_voice belong to music: give \
                 music_id or leave them out; set_overlay times an overlay"
            );
        };
        let music = video.music.iter().find(|music| music.music_id == music_id);
        let music = music.context("there is no such music: get_project lists the music")?;
        let mut changed = MusicClip {
            is_ducked: request.is_ducked.unwrap_or(music.is_ducked),
            is_voice: request.is_voice.unwrap_or(music.is_voice),
            ..music.clone()
        };
        if is_retimed {
            let (start, duration) =
                retimed(music.start, music.duration, request.from_ms, request.to_ms)?;
            // A new start alone cuts the head: what stays is heard where it was.
            let head = if request.to_ms.is_none() {
                start - music.start
            } else {
                0
            };
            let media = project
                .media(music.media_id)
                .context("the file of the music is missing: tell the person")?;
            let ticks = |micros| media.time_base.micros_to_ticks(micros);
            changed.source_start = match request.source_from_ms {
                Some(ms) => ticks(checked_micros(ms)?),
                None => music.source_start + ticks(video.frame_rate.frames_to_micros(head)),
            };
            ensure!(
                changed.source_start >= 0,
                "the file of the sound has nothing before its start: give a later time"
            );
            let rest = media.duration - changed.source_start;
            let rest = video
                .frame_rate
                .micros_to_frames(media.time_base.ticks_to_micros(rest));
            // One frame of play for the rounding of ms.
            ensure!(
                duration <= rest + 1,
                "the file of the sound ends sooner: give an earlier to_ms or source_from_ms"
            );
            changed.keyframes = music.keyframes_from(head);
            changed.start = start;
            changed.duration = duration;
            // A fade left out of the request shortens with the sound.
            (fade_in, fade_out) = (fade_in.min(duration), fade_out.min(duration));
            changed.track = video.free_track(
                TrackKind::Music,
                music.track,
                (start, duration),
                &[Item::Music(music_id)],
            );
        }
        operations.push(Operation::UpdateMusic {
            video_id,
            music: changed,
        });
    }
    if let Some(is_muted) = request.is_muted {
        let SoundItem::ClipId(clip_id) = item else {
            bail!("is_muted belongs to a clip: give clip_id, or volume_percent 0");
        };
        operations.push(Operation::SetClipMuted {
            video_id,
            clip_id,
            is_muted,
        });
    }
    if let Some(is_denoised) = request.is_denoised {
        operations.push(Operation::SetDenoised {
            video_id,
            item,
            is_denoised,
        });
    }
    if let Some(volume_percent) = request.volume_percent {
        ensure_no_volume_points(keyframes)?;
        operations.push(match item {
            SoundItem::ClipId(clip_id) => Operation::SetClipVolume {
                video_id,
                clip_id,
                volume_percent,
            },
            SoundItem::MusicId(music_id) => Operation::SetMusicVolume {
                video_id,
                music_id,
                volume_percent,
            },
            SoundItem::OverlayId(_) => bail!("set the volume of an overlay with set_overlay"),
        });
    }
    if request.fade_in_ms.is_some() || request.fade_out_ms.is_some() {
        operations.push(Operation::SetFade {
            video_id,
            item,
            fade_in: request
                .fade_in_ms
                .map(frame)
                .transpose()?
                .unwrap_or(fade_in),
            fade_out: request
                .fade_out_ms
                .map(frame)
                .transpose()?
                .unwrap_or(fade_out),
        });
    }

    one_step(
        operations,
        "give a value to change: volume, a fade, a time, is_muted, is_ducked, is_voice or is_denoised",
    )
}

fn one_step(mut operations: Vec<Operation>, or_else: &'static str) -> Result<Operation> {
    ensure!(!operations.is_empty(), "{or_else}");
    Ok(match operations.len() {
        1 => operations.remove(0),
        _ => Operation::Batch { operations },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddEffectLayer {
    pub kind: Option<EffectKind>,
    #[schemars(range(min = 0, max = 100))]
    pub strength_percent: Option<u32>,
    pub filter: Option<FilterChoice>,
    pub color: Option<ColorValues>,
    #[schemars(description = "Starts at, ms from the start of the video")]
    pub from_ms: i64,
    #[schemars(description = "Ends at, ms from the start of the video")]
    pub to_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetEffectLayer {
    #[schemars(with = "String")]
    pub effect_id: EffectId,
    pub kind: Option<EffectKind>,
    #[schemars(range(min = 0, max = 100))]
    pub strength_percent: Option<u32>,
    pub filter: Option<FilterChoice>,
    pub color: Option<ColorValues>,
    #[schemars(description = "Starts at, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "Ends at, ms from the start of the video")]
    pub to_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteEffectLayer {
    #[schemars(with = "String")]
    pub effect_id: EffectId,
}

fn effect_layer(video: &Video, effect_id: EffectId) -> Result<&EffectLayer> {
    video
        .effects
        .iter()
        .find(|layer| layer.effect_id == effect_id)
        .context("effect layer is not in the video: get_project lists the effects")
}

fn animate(
    video: &Video,
    request: &Animate,
    frame: &impl Fn(i64) -> Result<i64>,
) -> Result<Operation> {
    let video_id = video.video_id;
    let points = |keyframes: &[ToolKeyframe]| {
        keyframes
            .iter()
            .map(|keyframe| {
                Ok(Keyframe {
                    at: frame(keyframe.at_ms)?,
                    property: keyframe.property,
                    value: keyframe.value,
                })
            })
            .collect::<Result<Vec<_>>>()
    };
    if let Some(effect_id) = request.effect_id {
        ensure!(
            request.clip_id.is_none()
                && request.overlay_id.is_none()
                && request.music_id.is_none()
                && request.camera.is_none(),
            "give only effect_id and keyframes for an effect layer"
        );
        let keyframes = request.keyframes.as_deref();
        let mut layer = effect_layer(video, effect_id)?.clone();
        layer.keyframes = points(keyframes.context("give keyframes for the effect layer")?)?;
        return Ok(Operation::SetEffectLayer { video_id, layer });
    }
    if let Some(music_id) = request.music_id {
        ensure!(
            request.clip_id.is_none() && request.overlay_id.is_none() && request.camera.is_none(),
            "music has keyframes of its volume only: give just music_id and keyframes"
        );
        let keyframes = request.keyframes.as_deref().context("give keyframes")?;
        let music = video.music.iter().find(|music| music.music_id == music_id);
        let music = music.context("there is no such music: get_project lists the music")?;

        return Ok(Operation::UpdateMusic {
            video_id,
            music: MusicClip {
                keyframes: points(keyframes)?,
                ..music.clone()
            },
        });
    }
    let target = target(request.clip_id, request.overlay_id)?;
    let mut operations = Vec::new();

    if let Some(keyframes) = &request.keyframes {
        operations.push(Operation::SetKeyframes {
            video_id,
            target,
            keyframes: points(keyframes)?,
        });
    }
    if let Some(camera) = &request.camera {
        let Target::ClipId(clip_id) = target else {
            bail!("only a clip has a camera: give clip_id or leave out camera");
        };
        operations.push(Operation::SetClipCamera {
            video_id,
            clip_id,
            camera: camera.clone(),
        });
    }

    one_step(operations, "give keyframes or camera")
}

/// Splits the clip at the picture and puts a still of it in between.
pub fn freeze_frame(
    project: &Project,
    video: &Video,
    clip_id: ClipId,
    (at, duration): (i64, i64),
) -> Result<Operation> {
    let video_id = video.video_id;
    let placed = placed(video, clip_id)?;
    let clip = placed.clip;
    let into = at - placed.start;
    ensure!(
        (0..clip.duration).contains(&into),
        "at_ms is outside the clip: give a time of the video while the clip is shown"
    );
    ensure!(duration >= 1, "duration_ms is under one frame: give more");
    let media = project
        .media(clip.media_id)
        .context("the file of the clip is missing: tell the person")?;

    // The still keeps each animated value as it was at that picture.
    let mut keyframes: Vec<Keyframe> = Vec::new();
    for keyframe in &clip.keyframes {
        let property = keyframe.property;
        if !keyframes.iter().any(|held| held.property == property) {
            let value = value_at(&clip.keyframes, property, into, 0.0).round() as i32;
            keyframes.push(Keyframe {
                at: 0,
                property,
                value,
            });
        }
    }
    // Where the camera had brought the picture, it stays.
    if clip.camera.is_some() {
        let pose = clip.pose_at(into, video.frame_rate);
        for (property, value) in [
            (Property::ScalePercent, pose.scale_percent),
            (Property::CenterX, pose.center_x),
            (Property::CenterY, pose.center_y),
        ] {
            let range = property.range_for(Target::ClipId(clip_id));
            keyframes.retain(|held| held.property != property);
            keyframes.push(Keyframe {
                at: 0,
                property,
                value: (value.round() as i32).clamp(*range.start(), *range.end()),
            });
        }
    }
    let still = Clip {
        clip_id: ClipId::new(),
        source_start: clip.source_ticks_at(into, video.frame_rate, media.time_base),
        duration,
        transition: None,
        keyframes,
        camera: None,
        is_frozen: true,
        fade_in: 0,
        fade_out: 0,
        ..clip.clone()
    };

    let mut operations = Vec::new();
    if into > 0 {
        operations.push(Operation::SplitClip {
            video_id,
            clip_id,
            at: into,
        });
    }
    operations.push(Operation::InsertClip {
        video_id,
        index: placed.index + usize::from(into > 0),
        clip: still,
    });

    Ok(Operation::Batch { operations })
}

fn overlaid(video: &Video, overlay_id: OverlayId) -> Result<&Overlay> {
    video
        .overlays
        .iter()
        .find(|overlay| overlay.overlay_id == overlay_id)
        .context("overlay is not in the project: get_project lists the overlays")
}

/// `media` is the source of the project, or the library file just copied into it.
pub(crate) fn clip_of(video: &Video, media: &Media, request: &AddClip) -> Result<Operation> {
    ensure!(
        0 <= request.from_ms && request.from_ms < request.to_ms,
        "from_ms must be 0 or more and before to_ms"
    );
    let source_start = match media.kind {
        MediaKind::Image => 0,
        _ => media
            .time_base
            .micros_to_ticks(checked_micros(request.from_ms)?),
    };
    // Rounded down, so that a range up to the end of the source never reaches past it.
    let duration = video
        .frame_rate
        .micros_to_frames(checked_micros(request.to_ms - request.from_ms)?);

    Ok(Operation::InsertClip {
        video_id: video.video_id,
        index: request.index,
        clip: Clip::new(media.media_id, source_start, duration),
    })
}

fn placed(video: &Video, clip_id: ClipId) -> Result<PlacedClip<'_>> {
    video
        .placed_clip(clip_id)
        .context("clip is not in the project: get_project lists the clips")
}

/// The operation checks every value; an unknown font also gets the list to choose from.
/// How much a title with no size of its own is grown so that a phone can show it.
fn title_scale(style: TitleStyle, look: &TextLook) -> u32 {
    let base = style.base_look().size.filter(|_| look.size.is_none());

    base.map_or(TITLE_SCALE_PERCENT, |size| {
        (READABLE_TITLE_SIZE * 100 / size).max(TITLE_SCALE_PERCENT)
    })
}

fn checked_look(look: &TextLook) -> Result<&TextLook> {
    if look.bad_value() == Some("font") {
        let names: Vec<&str> = FONT_FAMILIES.iter().map(|family| family.name).collect();
        bail!("unknown font; the fonts are: {}", names.join(", "));
    }
    Ok(look)
}

pub(crate) fn checked_micros(ms: i64) -> Result<i64> {
    ensure!(
        (-MAX_TIME_MS..=MAX_TIME_MS).contains(&ms),
        "the time is too large: give ms within 24 hours"
    );
    Ok(ms * MICROS_PER_MS)
}
