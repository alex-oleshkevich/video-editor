use bytemuck::{Pod, Zeroable};
use editor_core::{GreenScreen, PixelLayout, Placement, Pose, Rgb, VideoFrame};

use crate::green_screen::ScreenColor;
use crate::picture::{self, Mapping};

const PERCENT: f32 = 100.0;
const THOUSANDTHS: f32 = 1000.0;
const DEFAULT_SOFTNESS_PERCENT: u32 = 45;
const DEFAULT_SPILL_PERCENT: u32 = 100;
const MIN_SOFTNESS: f32 = 0.01;
/// Parts of the short side of the frame.
const MAX_SHRINK: f32 = 0.005;
const SHADOW_DROP: f32 = 0.012;
const SHADOW_BLUR: f32 = 0.02;
/// The uniform of `layer.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct LayerParams {
    key: [f32; 3],
    strength: f32,
    border_color: [f32; 3],
    border: f32,
    axis_x: [f32; 2],
    axis_y: [f32; 2],
    origin: [f32; 2],
    middle: [f32; 2],
    half_size: [f32; 2],
    shadow_step: [f32; 2],
    radius: f32,
    opacity: f32,
    shadow_blur: f32,
    is_rgba: u32,
    softness: f32,
    spill: f32,
    shrink: f32,
    /// The shadow follows what is left of the picture, not the box.
    is_shadow_shaped: u32,
    /// The tone map of the preview, which a color picked by hand is compared in.
    preview_tone: [f32; 4],
    is_picked: u32,
    has_mask: u32,
    /// From a point of the box to the mask, which covers the whole picture.
    mask_scale: [f32; 2],
}

impl LayerParams {
    /// Shows only what the mask keeps, so the shadow follows that and not the box.
    pub(crate) fn cut_out(&mut self) {
        self.has_mask = 1;
        self.is_shadow_shaped = u32::from(self.border == 0.0);
    }
}

/// A source of this upright size put into the frame.
pub(crate) struct Spot {
    pub source: (f32, f32),
    /// Output pixels.
    pub center: (f32, f32),
    /// Output pixels per source pixel.
    pub zoom: f32,
}

/// What the layer pipeline needs to draw one picture.
pub(crate) struct Drawing {
    pub mapping: Mapping,
    pub params: LayerParams,
    /// Left, top, right and bottom of the drawn area in output pixels.
    pub corners: [f32; 4],
}

/// The part of the box that the crop leaves, from the center of the uncropped box.
pub(crate) fn cropped(placement: &Placement, width: f32, height: f32) -> ([f32; 2], [f32; 2]) {
    let crop = placement.crop.unwrap_or_default();
    let part = |value: u32| value as f32 / THOUSANDTHS;
    let (left, right) = (part(crop.left), part(crop.right));
    let (top, bottom) = (part(crop.top), part(crop.bottom));
    let mirror = if placement.is_mirrored { -1.0 } else { 1.0 };

    (
        [
            mirror * width * (left - right) / 2.0,
            height * (top - bottom) / 2.0,
        ],
        [
            width * (1.0 - left - right).max(0.0) / 2.0,
            height * (1.0 - top - bottom).max(0.0) / 2.0,
        ],
    )
}

/// The corners of what the crop leaves, turned: from the picture's top left, clockwise.
pub(crate) fn corners(spot: &Spot, placement: &Placement, degrees: f32) -> [(f32, f32); 4] {
    let (width, height) = (spot.source.0 * spot.zoom, spot.source.1 * spot.zoom);
    let (middle, half_size) = cropped(placement, width, height);
    let (sin, cos) = degrees.to_radians().sin_cos();

    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(across, down)| {
        let x = middle[0] + across * half_size[0];
        let y = middle[1] + down * half_size[1];
        (
            spot.center.0 + cos * x - sin * y,
            spot.center.1 + sin * x + cos * y,
        )
    })
}

pub(crate) fn drawing(
    spot: Spot,
    placement: &Placement,
    pose: &Pose,
    green_screen: Option<GreenScreen>,
    screen: ScreenColor,
    frame: &VideoFrame,
    (output_width, output_height): (u32, u32),
) -> Drawing {
    let (layout, color) = (frame.layout, frame.color);
    let short_side = output_width.min(output_height) as f32;
    let (width, height) = (spot.source.0 * spot.zoom, spot.source.1 * spot.zoom);
    let (sin, cos) = pose.rotation_degrees.to_radians().sin_cos();
    // From output pixels to pixels of the box, which is turned back and centered on zero.
    let (axis_x, axis_y) = ([cos, -sin], [sin, cos]);
    let (center_x, center_y) = spot.center;
    let origin = [
        -(axis_x[0] * center_x + axis_y[0] * center_y),
        -(axis_x[1] * center_x + axis_y[1] * center_y),
    ];
    let mirror = if placement.is_mirrored { -1.0 } else { 1.0 };
    let across = mirror / width;
    let mapping = Mapping {
        origin: [0.5 + across * origin[0], 0.5 + origin[1] / height],
        x: [across * axis_x[0], axis_x[1] / height],
        y: [across * axis_y[0], axis_y[1] / height],
        zoom: spot.zoom,
    };

    let (middle, half_size) = cropped(placement, width, height);
    let drop = if placement.has_shadow {
        SHADOW_DROP * short_side
    } else {
        0.0
    };
    let blur = if placement.has_shadow {
        SHADOW_BLUR * short_side
    } else {
        0.0
    };
    let border = placement
        .border
        .unwrap_or(editor_core::Border { width: 0, color: 0 });

    let box_corners = corners(&spot, placement, pose.rotation_degrees);
    let reach = drop + blur + 1.0;
    let lowest = |pick: fn(&(f32, f32)) -> f32| {
        box_corners.iter().map(pick).fold(f32::INFINITY, f32::min) - reach
    };
    let highest = |pick: fn(&(f32, f32)) -> f32| {
        box_corners
            .iter()
            .map(pick)
            .fold(f32::NEG_INFINITY, f32::max)
            + reach
    };
    let corners = [
        lowest(|corner| corner.0),
        lowest(|corner| corner.1),
        highest(|corner| corner.0),
        highest(|corner| corner.1),
    ];

    let part = |value: u32| value.min(100) as f32 / PERCENT;
    let green = green_screen.unwrap_or(GreenScreen::new(0));
    let params = LayerParams {
        key: green.color.map_or(screen.key, signal),
        strength: green_screen.map_or(-1.0, |green| part(green.strength)),
        border_color: working(border.color),
        border: border.width as f32 / THOUSANDTHS * short_side,
        axis_x,
        axis_y,
        origin,
        middle,
        half_size,
        // Down on the screen, whatever the turn.
        shadow_step: [axis_y[0] * drop, axis_y[1] * drop],
        radius: part(placement.corner_percent) * half_size[0].min(half_size[1]),
        opacity: (pose.opacity_percent / PERCENT).clamp(0.0, 1.0),
        shadow_blur: blur,
        is_rgba: u32::from(layout == PixelLayout::Rgba),
        softness: part(green.softness.unwrap_or(DEFAULT_SOFTNESS_PERCENT)).max(MIN_SOFTNESS),
        spill: part(green.spill.unwrap_or(DEFAULT_SPILL_PERCENT)),
        shrink: part(green.shrink.unwrap_or(0)) * MAX_SHRINK * short_side,
        // A border is drawn around the box, so then the box casts the shadow.
        is_shadow_shaped: u32::from(
            border.width == 0 && (green_screen.is_some() || layout == PixelLayout::Rgba),
        ),
        preview_tone: picture::tone(color.transfer, false),
        is_picked: u32::from(green.color.is_some()),
        has_mask: 0,
        mask_scale: [across, 1.0 / height],
    };

    Drawing {
        mapping,
        params,
        corners,
    }
}

/// A color as the three values of its sRGB signal.
fn signal(color: Rgb) -> [f32; 3] {
    [16, 8, 0].map(|shift| ((color >> shift) & 0xFF) as f32 / 255.0)
}

/// A color in the working space: linear light.
pub(crate) fn working(color: Rgb) -> [f32; 3] {
    signal(color).map(|value| {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
}
