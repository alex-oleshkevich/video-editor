use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    Border, Camera, CaptionId, CaptionStyle, Clip, ClipBackground, ClipId, Crop, Edge, Effect,
    EffectKind, FONT_FAMILIES, Filter, FilterKind, GreenScreen, Keyframe, MediaId, MediaKind,
    Motion, MusicId, Operation, Overlay, OverlayId, PlacedClip, Placement, Project, Property,
    SoundItem, Target, TextAnimation, TextEffect, TextLook, Title, TitleId, TitleStyle, TrackKind,
    Transition, TransitionKind, TransitionSound, Video, VideoId, value_at,
};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

pub(crate) const MAX_TIME_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_DELETED: usize = 100;
const MICROS_PER_MS: i64 = 1000;
const TITLE_SCALE_PERCENT: u32 = 100;

/// An edit in the units of the tools. `operation` turns it into the units of the project.
#[derive(Clone, Debug, PartialEq)]
pub enum EditRequest {
    AddClip(AddClip),
    SplitClip(SplitClip),
    TrimClip(TrimClip),
    MoveClip(MoveClip),
    DeleteClips(DeleteClips),
    SetSpeed(SetSpeed),
    SetColor(SetColor),
    SetEffect(SetEffect),
    SetTransition(SetTransition),
    AddText(AddText),
    SetText(SetText),
    DeleteText(DeleteText),
    SetCaptions(SetCaptions),
    SetCaption(SetCaption),
    DeleteCaptions(DeleteCaptions),
    SetAudio(SetAudio),
    SetPlacement(SetPlacement),
    SetBackground(SetBackground),
    SetOverlay(SetOverlay),
    DeleteOverlay(DeleteOverlay),
    DeleteSound(DeleteSound),
    Animate(Animate),
    FreezeFrame(FreezeFrame),
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddClip {
    #[schemars(with = "String", description = "Id of a video or a photo")]
    pub media_id: MediaId,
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
    #[schemars(description = "How far to move the edge, ms; positive moves it right")]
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
    #[schemars(range(min = 1, max = 3000))]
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
        description = "Center of the text in thousandths of the frame height: 0 top, 500 middle"
    )]
    pub center_y: i32,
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
    #[schemars(range(min = 1, max = 10000))]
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
pub struct SetCaption {
    #[schemars(with = "String")]
    pub caption_id: CaptionId,
    #[schemars(length(min = 1, max = 500))]
    pub text: Option<String>,
    #[schemars(description = "Appears at, ms from the start of the video")]
    pub from_ms: Option<i64>,
    #[schemars(description = "Disappears at, ms, not after the end of the video")]
    pub to_ms: Option<i64>,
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
    #[schemars(with = "String", extend("enum" = ["plain", "outline", "plate", "current_word"]))]
    pub style: CaptionStyle,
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
    #[schemars(description = "The sound comes up over this long, ms; 0 is at once")]
    pub fade_in_ms: Option<i64>,
    #[schemars(description = "The sound dies away over this long, ms; 0 is at once")]
    pub fade_out_ms: Option<i64>,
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
        range(min = 0, max = 1000),
        description = "Center in thousandths of the frame width: 0 left, 500 middle"
    )]
    pub center_x: Option<i32>,
    #[schemars(
        range(min = 0, max = 1000),
        description = "Center in thousandths of the frame height: 0 top, 500 middle"
    )]
    pub center_y: Option<i32>,
    #[schemars(
        range(min = 10, max = 400),
        description = "At 100 a clip fills the frame and an overlay fits into it"
    )]
    pub scale_percent: Option<u32>,
    #[schemars(range(min = -360, max = 360), description = "Clockwise")]
    pub rotation_degrees: Option<i32>,
    pub is_mirrored: Option<bool>,
    #[schemars(description = "Cut off each side; all zeros cut nothing")]
    pub crop: Option<Crop>,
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
    #[schemars(description = "Ms from the start of the clip or overlay")]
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
    #[schemars(description = "All keyframes, in place of the old ones; an empty list stops them")]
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
    #[schemars(description = "How long to hold it, ms")]
    pub duration_ms: i64,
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
            Self::AddClip(ref request) => add_clip(project, video, request)?,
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
                let filter = match choice.kind {
                    FilterName::Filter(kind) => Some(Filter {
                        kind,
                        strength_percent: choice.strength_percent.unwrap_or(100),
                    }),
                    FilterName::Without(NoFilter::None) => None,
                };
                let filter = Operation::SetClipFilter {
                    video_id,
                    clip_id: request.clip_id,
                    filter,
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
                    .map(|name| TransitionSound::parse(name).context("there is no such sound"))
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
                    scale_percent: TITLE_SCALE_PERCENT,
                    look: checked_look(&request.look)?.clone(),
                    track: video.free_track(TrackKind::Text, 0, (start, duration), &[]),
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
                        || !request.look.is_empty(),
                    "give at least one value to change"
                );
                let mut title = video
                    .titles
                    .iter()
                    .find(|title| title.title_id == request.title_id)
                    .context("title is not in the project")?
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
                    title.scale_percent = TITLE_SCALE_PERCENT;
                }
                title.style = request.style.unwrap_or(title.style);
                title.look = title.look.merged(checked_look(&look)?);
                // A size the agent gives is the size that is seen.
                if look.size.is_some() {
                    title.scale_percent = TITLE_SCALE_PERCENT;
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
                    request.text.is_some() || request.from_ms.is_some() || request.to_ms.is_some(),
                    "give at least one value to change"
                );
                let mut caption = video
                    .captions
                    .iter()
                    .find(|caption| caption.caption_id == request.caption_id)
                    .context("caption is not in the project")?
                    .clone();
                (caption.start, caption.duration) = retimed(
                    caption.start,
                    caption.duration,
                    request.from_ms,
                    request.to_ms,
                )?;
                caption.text = request.text.clone().unwrap_or(caption.text);
                Operation::UpdateCaption { video_id, caption }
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
            Self::SetCaptions(SetCaptions { style, ref look }) => {
                let old = if style == video.caption_style {
                    video.caption_look.clone()
                } else {
                    TextLook::default()
                };
                Operation::SetCaptionStyle {
                    video_id,
                    style,
                    look: old.merged(checked_look(look)?),
                }
            }
            Self::SetAudio(ref request) => set_audio(video, request, &frame)?,
            Self::SetPlacement(ref request) => set_placement(video, request)?,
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
                overlay.volume_percent = volume_percent.unwrap_or(overlay.volume_percent);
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

fn target(clip_id: Option<ClipId>, overlay_id: Option<OverlayId>) -> Result<Target> {
    match (clip_id, overlay_id) {
        (Some(clip_id), None) => Ok(Target::ClipId(clip_id)),
        (None, Some(overlay_id)) => Ok(Target::OverlayId(overlay_id)),
        _ => bail!("give exactly one of clip_id and overlay_id"),
    }
}

/// The values the request leaves out stay as they are.
fn set_placement(video: &Video, request: &SetPlacement) -> Result<Operation> {
    let target = target(request.clip_id, request.overlay_id)?;
    let current = match target {
        Target::ClipId(clip_id) => placed(video, clip_id)?.clip.placement,
        Target::OverlayId(overlay_id) => overlaid(video, overlay_id)?.placement,
    };
    let current = current.unwrap_or_default();
    let placement = Placement {
        center_x: request.center_x.or(current.center_x),
        center_y: request.center_y.or(current.center_y),
        scale_percent: request.scale_percent.or(current.scale_percent),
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

    Ok(Operation::SetPlacement {
        video_id: video.video_id,
        target,
        placement,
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
            bail!("only a clip has a background");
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
    video: &Video,
    request: &SetAudio,
    frame: &impl Fn(i64) -> Result<i64>,
) -> Result<Operation> {
    let video_id = video.video_id;
    let (item, (fade_in, fade_out)) = match (request.clip_id, request.music_id, request.overlay_id)
    {
        (Some(clip_id), None, None) => {
            let clip = placed(video, clip_id)?.clip;
            (SoundItem::ClipId(clip_id), (clip.fade_in, clip.fade_out))
        }
        (None, Some(music_id), None) => {
            let music = video.music.iter().find(|music| music.music_id == music_id);
            let fades = music.map_or((0, 0), |music| (music.fade_in, music.fade_out));
            (SoundItem::MusicId(music_id), fades)
        }
        (None, None, Some(overlay_id)) => {
            let overlay = overlaid(video, overlay_id)?;
            (
                SoundItem::OverlayId(overlay_id),
                (overlay.fade_in, overlay.fade_out),
            )
        }
        _ => bail!("give exactly one of clip_id, music_id and overlay_id"),
    };
    let mut operations = Vec::new();

    if let Some(volume_percent) = request.volume_percent {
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

    one_step(operations, "give volume_percent, fade_in_ms or fade_out_ms")
}

fn one_step(mut operations: Vec<Operation>, or_else: &'static str) -> Result<Operation> {
    ensure!(!operations.is_empty(), "{or_else}");
    Ok(match operations.len() {
        1 => operations.remove(0),
        _ => Operation::Batch { operations },
    })
}

fn animate(
    video: &Video,
    request: &Animate,
    frame: &impl Fn(i64) -> Result<i64>,
) -> Result<Operation> {
    let video_id = video.video_id;
    let target = target(request.clip_id, request.overlay_id)?;
    let mut operations = Vec::new();

    if let Some(keyframes) = &request.keyframes {
        let keyframes = keyframes
            .iter()
            .map(|keyframe| {
                Ok(Keyframe {
                    at: frame(keyframe.at_ms)?,
                    property: keyframe.property,
                    value: keyframe.value,
                })
            })
            .collect::<Result<_>>()?;
        operations.push(Operation::SetKeyframes {
            video_id,
            target,
            keyframes,
        });
    }
    if let Some(camera) = request.camera {
        let Target::ClipId(clip_id) = target else {
            bail!("only a clip has a camera");
        };
        operations.push(Operation::SetClipCamera {
            video_id,
            clip_id,
            camera,
        });
    }

    one_step(operations, "give keyframes or camera")
}

/// Splits the clip at the picture and puts a still of it in between.
fn freeze_frame(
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
        "at_ms is outside the clip"
    );
    ensure!(duration >= 1, "duration_ms is too short");
    let media = project
        .media(clip.media_id)
        .context("the clip has no media")?;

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
            let range = property.range();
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
        .context("overlay is not in the project")
}

fn add_clip(project: &Project, video: &Video, request: &AddClip) -> Result<Operation> {
    ensure!(
        0 <= request.from_ms && request.from_ms < request.to_ms,
        "from_ms must be 0 or more and before to_ms"
    );
    let media = project
        .media(request.media_id)
        .context("media is not in the project")?;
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
        clip: Clip::new(request.media_id, source_start, duration),
    })
}

fn placed(video: &Video, clip_id: ClipId) -> Result<PlacedClip<'_>> {
    video
        .placed_clip(clip_id)
        .context("clip is not in the project")
}

/// The operation checks every value; an unknown font also gets the list to choose from.
fn checked_look(look: &TextLook) -> Result<&TextLook> {
    if look.bad_value() == Some("font") {
        let names: Vec<&str> = FONT_FAMILIES.iter().map(|family| family.name).collect();
        bail!("unknown font; the fonts are: {}", names.join(", "));
    }
    Ok(look)
}

fn checked_micros(ms: i64) -> Result<i64> {
    ensure!(
        (-MAX_TIME_MS..=MAX_TIME_MS).contains(&ms),
        "the time is too large"
    );
    Ok(ms * MICROS_PER_MS)
}
