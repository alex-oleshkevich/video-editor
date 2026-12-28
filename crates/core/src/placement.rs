use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::look::{Percent, Rgb};
use crate::project::{ClipId, MediaId, MusicId, OverlayId};

pub(crate) const CENTER_LIMIT: i32 = 1000;
pub(crate) const MIN_CLIP_CENTER: i32 = -2000;
pub(crate) const MAX_CLIP_CENTER: i32 = 3000;
pub(crate) const MIN_SCALE_PERCENT: Percent = 10;
pub(crate) const MAX_SCALE_PERCENT: Percent = 400;
const MAX_ROTATION_DEGREES: i32 = 360;
const MAX_CROPPED: u32 = 900;
const MAX_BORDER_WIDTH: u32 = 100;
const MAX_PERCENT: Percent = 100;
const MAX_COLOR: Rgb = 0xFF_FFFF;

/// Where and how a picture lies in the frame. An overlay keeps its center and size in its own
/// fields, so there they are `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Placement {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = -2000, max = 3000),
        description = "Center in thousandths of the frame width: 0 left, 500 middle"
    )]
    pub center_x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = -2000, max = 3000),
        description = "Center in thousandths of the frame height: 0 top, 500 middle"
    )]
    pub center_y: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 10, max = 400),
        description = "100 uses the clip's fill or fit mode. An overlay fits at 100."
    )]
    pub scale_percent: Option<Percent>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_fitted: bool,
    #[schemars(range(min = -360, max = 360), description = "Clockwise")]
    pub rotation_degrees: i32,
    pub is_mirrored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    #[schemars(range(min = 0, max = 100))]
    pub opacity_percent: Percent,
    #[schemars(range(min = 0, max = 100), description = "100 is as round as can be")]
    pub corner_percent: Percent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<Border>,
    pub has_shadow: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            center_x: None,
            center_y: None,
            scale_percent: None,
            is_fitted: false,
            rotation_degrees: 0,
            is_mirrored: false,
            crop: None,
            opacity_percent: MAX_PERCENT,
            corner_percent: 0,
            border: None,
            has_shadow: false,
        }
    }
}

impl Placement {
    /// The name of the first value outside its range.
    pub fn bad_value(&self, is_main: bool) -> Option<&'static str> {
        let centers = if is_main {
            MIN_CLIP_CENTER..=MAX_CLIP_CENTER
        } else {
            0..=CENTER_LIMIT
        };
        let is_off = |center: Option<i32>| center.is_some_and(|value| !centers.contains(&value));
        if is_off(self.center_x) || is_off(self.center_y) {
            return Some("position");
        }
        if self.is_fitted && !is_main {
            return Some("fit");
        }
        if self
            .scale_percent
            .is_some_and(|scale| !(MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT).contains(&scale))
        {
            return Some("size");
        }
        if self.rotation_degrees.unsigned_abs() > MAX_ROTATION_DEGREES.unsigned_abs() {
            return Some("rotation");
        }
        if self.crop.is_some_and(|crop| {
            crop.left.saturating_add(crop.right) > MAX_CROPPED
                || crop.top.saturating_add(crop.bottom) > MAX_CROPPED
        }) {
            return Some("crop");
        }
        if self.opacity_percent > MAX_PERCENT {
            return Some("opacity");
        }
        if self.corner_percent > MAX_PERCENT {
            return Some("corner");
        }
        if self
            .border
            .is_some_and(|border| border.width > MAX_BORDER_WIDTH || border.color > MAX_COLOR)
        {
            return Some("border");
        }
        None
    }
}

/// What is cut off each side, in thousandths of the picture. Opposite sides leave a tenth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(inline)]
pub struct Crop {
    #[schemars(range(min = 0, max = 900))]
    pub left: u32,
    #[schemars(range(min = 0, max = 900))]
    pub top: u32,
    #[schemars(range(min = 0, max = 900))]
    pub right: u32,
    #[schemars(range(min = 0, max = 900))]
    pub bottom: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Border {
    #[schemars(
        range(min = 0, max = 100),
        description = "In thousandths of the short side of the frame"
    )]
    pub width: u32,
    #[schemars(range(min = 0, max = 16777215), description = "0xRRGGBB as a number")]
    pub color: Rgb,
}

/// The removal of a green or blue screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct GreenScreen {
    #[schemars(range(min = 0, max = 100), description = "50 is usual")]
    pub strength: Percent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 0, max = 16777215),
        description = "The color of the screen as 0xRRGGBB; left out, it is found"
    )]
    pub color: Option<Rgb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 100), description = "Of the edge; 45 if left out")]
    pub softness: Option<Percent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 0, max = 100),
        description = "How much of the screen's tint is taken off; 100 if left out"
    )]
    pub spill: Option<Percent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 0, max = 100),
        description = "Pulls the edge in against a rim; 0 if left out, raise in small steps"
    )]
    pub shrink: Option<Percent>,
}

impl GreenScreen {
    pub fn new(strength: Percent) -> Self {
        Self {
            strength,
            color: None,
            softness: None,
            spill: None,
            shrink: None,
        }
    }

    pub fn bad_value(&self) -> Option<&'static str> {
        let is_over = |value: Option<Percent>| value.is_some_and(|value| value > MAX_PERCENT);
        if self.strength > MAX_PERCENT {
            return Some("green screen strength");
        }
        if self.color.is_some_and(|color| color > MAX_COLOR) {
            return Some("green screen color");
        }
        if is_over(self.softness) || is_over(self.spill) || is_over(self.shrink) {
            return Some("green screen edge");
        }
        None
    }
}

/// What is behind a clip that does not fill the frame. Without one it is black.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(inline)]
pub enum ClipBackground {
    /// The clip itself, filling the frame and blurred.
    Blur,
    Color {
        #[schemars(range(min = 0, max = 16777215), description = "0xRRGGBB as a number")]
        color: Rgb,
    },
    Image {
        #[schemars(with = "String", description = "Id of a photo")]
        media_id: MediaId,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    ClipId(ClipId),
    OverlayId(OverlayId),
}

/// What has a sound to fade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundItem {
    ClipId(ClipId),
    OverlayId(OverlayId),
    MusicId(MusicId),
}
