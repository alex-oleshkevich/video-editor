use std::ops::RangeInclusive;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::project::{Clip, ColorAdjustment, Overlay};
use crate::time::FrameRate;

const MICROS_PER_SECOND: f32 = 1_000_000.0;
const MAX_PERCENT: u32 = 100;
/// What each camera move adds at full strength.
const ZOOM: f32 = 0.25;
const PAN_ZOOM: f32 = 0.2;
const SHAKE_ZOOM: f32 = 0.06;
/// In thousandths of the frame; a pan stays inside what its zoom adds.
const PAN_TRAVEL: f32 = 200.0;
const SHAKE_REACH: f32 = 15.0;
/// Radians a second, two that do not repeat together.
const SHAKE_ACROSS: f32 = 63.0;
const SHAKE_DOWN: f32 = 87.0;
/// How long the jolt of one beat takes to die away.
const JOLT_SECONDS: f32 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum Property {
    CenterX,
    CenterY,
    ScalePercent,
    RotationDegrees,
    OpacityPercent,
    EffectStrengthPercent,
    VolumePercent,
    Brightness,
    Contrast,
    Saturation,
    Temperature,
}

impl Property {
    pub fn range_for(self, target: crate::Target) -> RangeInclusive<i32> {
        if matches!(target, crate::Target::ClipId(_))
            && matches!(self, Self::CenterX | Self::CenterY)
        {
            crate::placement::MIN_CLIP_CENTER..=crate::placement::MAX_CLIP_CENTER
        } else {
            self.range()
        }
    }

    pub fn range(self) -> RangeInclusive<i32> {
        match self {
            Self::CenterX | Self::CenterY => 0..=1000,
            Self::ScalePercent => 10..=400,
            Self::RotationDegrees => -360..=360,
            Self::OpacityPercent | Self::EffectStrengthPercent => 0..=100,
            Self::VolumePercent => 0..=200,
            Self::Brightness | Self::Contrast | Self::Saturation | Self::Temperature => -100..=100,
        }
    }
}

/// One value at one moment. Between two of a property the value moves smoothly; before the first
/// and after the last it stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Keyframe {
    /// In frames from the start of the clip or overlay. A trim can leave it outside.
    pub at: i64,
    pub property: Property,
    pub value: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum CameraKind {
    ZoomIn,
    ZoomOut,
    Pan,
    Shake,
}

/// A move of the camera over the whole clip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Camera {
    pub kind: CameraKind,
    #[schemars(range(min = 0, max = 100))]
    pub strength_percent: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub timing: Option<CameraTiming>,
    /// Frames from the start of the clip on which a shake jolts; none shakes evenly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    pub shakes: Vec<i64>,
}

/// The place of a clip in a longer move that a cut left it a part of, in frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraTiming {
    pub offset: i64,
    pub length: i64,
}

impl Camera {
    pub fn new(kind: CameraKind, strength_percent: u32) -> Self {
        Self {
            kind,
            strength_percent,
            timing: None,
            shakes: Vec::new(),
        }
    }

    /// Called before a cut shortens a clip that was `duration` long, so the move stays as long.
    pub(crate) fn keep_timing(&mut self, duration: i64) {
        self.timing.get_or_insert(CameraTiming {
            offset: 0,
            length: duration,
        });
    }

    /// Times follow the clip's: stretched with its speed, then moved by what its head loses.
    pub(crate) fn move_times(&mut self, (numerator, denominator): (i64, i64), cut: i64) {
        let stretched = |time: i64| time.saturating_mul(numerator) / denominator.max(1);
        if let Some(timing) = &mut self.timing {
            timing.offset = stretched(timing.offset).saturating_add(cut);
            timing.length = stretched(timing.length).max(1);
        }
        for shake in &mut self.shakes {
            *shake = stretched(*shake) - cut;
        }
    }
}

/// Where a picture is at one moment, finer than the whole numbers of the project so that slow
/// moves do not step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub center_x: f32,
    pub center_y: f32,
    pub scale_percent: f32,
    pub rotation_degrees: f32,
    pub opacity_percent: f32,
}

/// The value of one property `at` frames in; `still` when no keyframe moves it.
pub fn value_at(keyframes: &[Keyframe], property: Property, at: i64, still: f32) -> f32 {
    let of_property = || {
        keyframes
            .iter()
            .filter(move |keyframe| keyframe.property == property)
    };
    let before = of_property()
        .filter(|keyframe| keyframe.at <= at)
        .max_by_key(|keyframe| keyframe.at);
    let after = of_property()
        .filter(|keyframe| keyframe.at > at)
        .min_by_key(|keyframe| keyframe.at);

    match (before, after) {
        (Some(before), Some(after)) => {
            let way = (at - before.at) as f32 / (after.at - before.at) as f32;
            before.value as f32 + (after.value - before.value) as f32 * eased(way)
        }
        (Some(only), None) | (None, Some(only)) => only.value as f32,
        (None, None) => still,
    }
}

/// Slow out of one value and into the next.
fn eased(way: f32) -> f32 {
    way * way * (3.0 - 2.0 * way)
}

impl Clip {
    pub fn pose_at(&self, at: i64, frame_rate: FrameRate) -> Pose {
        let placement = self.placement.unwrap_or_default();
        let value = |property, still| value_at(&self.keyframes, property, at, still);
        let mut pose = Pose {
            center_x: value(Property::CenterX, placement.center_x.unwrap_or(500) as f32),
            center_y: value(Property::CenterY, placement.center_y.unwrap_or(500) as f32),
            scale_percent: value(
                Property::ScalePercent,
                placement.scale_percent.unwrap_or(MAX_PERCENT) as f32,
            ),
            rotation_degrees: value(Property::RotationDegrees, placement.rotation_degrees as f32),
            opacity_percent: value(Property::OpacityPercent, placement.opacity_percent as f32),
        };

        let Some(camera) = &self.camera else {
            return pose;
        };
        let strength = camera.strength_percent.min(MAX_PERCENT) as f32 / MAX_PERCENT as f32;
        let (in_move, length) = camera.timing.map_or((at, self.duration), |timing| {
            (at.saturating_add(timing.offset), timing.length)
        });
        let through = (in_move as f32 / (length - 1).max(1) as f32).clamp(0.0, 1.0);
        let seconds = |frames| frame_rate.frames_to_micros(frames) as f32 / MICROS_PER_SECOND;
        let zoom = match camera.kind {
            CameraKind::ZoomIn => ZOOM * eased(through),
            CameraKind::ZoomOut => ZOOM * (1.0 - eased(through)),
            CameraKind::Pan => {
                pose.center_x += (eased(through) - 0.5) * PAN_TRAVEL * strength;
                PAN_ZOOM
            }
            CameraKind::Shake => {
                let (across, down) = if camera.shakes.is_empty() {
                    let seconds = seconds(in_move);
                    ((seconds * SHAKE_ACROSS).sin(), (seconds * SHAKE_DOWN).sin())
                } else {
                    let beat = camera.shakes.iter().filter(|&&beat| beat <= at).max();
                    beat.map_or((0.0, 0.0), |beat| {
                        let since = seconds(at - beat);
                        let left = (1.0 - since / JOLT_SECONDS).max(0.0).powi(2);
                        // A cosine, so the picture is furthest out on the beat itself.
                        (
                            (since * SHAKE_ACROSS).cos() * left,
                            (since * SHAKE_DOWN).cos() * left,
                        )
                    })
                };
                pose.center_x += across * SHAKE_REACH * strength;
                pose.center_y += down * SHAKE_REACH * strength;
                SHAKE_ZOOM
            }
        };
        pose.scale_percent *= 1.0 + zoom * strength;

        pose
    }

    pub fn color_at(&self, at: i64) -> ColorAdjustment {
        let value = |property, still: i32| {
            value_at(&self.keyframes, property, at, still as f32).round() as i32
        };

        ColorAdjustment {
            brightness: value(Property::Brightness, self.color.brightness),
            contrast: value(Property::Contrast, self.color.contrast),
            saturation: value(Property::Saturation, self.color.saturation),
            temperature: value(Property::Temperature, self.color.temperature),
            ..self.color
        }
    }
}

impl Overlay {
    pub fn pose_at(&self, at: i64) -> Pose {
        let placement = self.placement.unwrap_or_default();
        let value = |property, still| value_at(&self.keyframes, property, at, still);

        Pose {
            center_x: value(Property::CenterX, self.center_x as f32),
            center_y: value(Property::CenterY, self.center_y as f32),
            scale_percent: value(Property::ScalePercent, self.scale_percent as f32),
            rotation_degrees: value(Property::RotationDegrees, placement.rotation_degrees as f32),
            opacity_percent: value(Property::OpacityPercent, placement.opacity_percent as f32),
        }
    }
}
