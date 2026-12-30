use bytemuck::{Pod, Zeroable};
use editor_core::{
    ColorAdjustment, Filter, FilterKind, Matrix, PixelLayout, Rotation, Transfer, VideoFrame,
};

const MAX_TAPS: f32 = 4.0;
const SHOULDER_KNEE: f32 = 0.6;
const HDR_SHOULDER_KNEE: f32 = 2.5;
const SDR_TOP: f32 = 1.0;
// In multiples of SDR white, 203 nits.
const HLG_TOP: f32 = 1000.0 / 203.0;
const PQ_PEAK: f32 = 4000.0 / 203.0;
// The light of Apple Log's brightest code, in SDR whites.
const APPLE_LOG_PEAK: f32 = 12.03;
const COLOR_LIMIT: i32 = 100;

/// The uniform of `picture.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(crate) struct PictureParams {
    origin: [f32; 2],
    axis_x: [f32; 2],
    axis_y: [f32; 2],
    chroma_scale: [f32; 2],
    chroma_shift: f32,
    taps: u32,
    transfer: u32,
    is_bt2020: u32,
    luma_range: [f32; 2],
    chroma_range: [f32; 2],
    weights: [f32; 2],
    split: f32,
    padding: f32,
    tone: [f32; 4],
    adjust: [f32; 4],
    light: [f32; 4],
    finish: [f32; 4],
    filter_adjust: [f32; 4],
    filter_light: [f32; 4],
    filter_finish: [f32; 4],
}

/// How the colors of one picture are changed.
#[derive(Clone, Copy, Default)]
pub(crate) struct Grade {
    pub color: ColorAdjustment,
    pub filter: Option<Filter>,
}

/// A filter at full strength, and how far it splits the shadows from the highlights.
fn filter_values(kind: FilterKind) -> (ColorAdjustment, f32) {
    let none = ColorAdjustment::default();
    let color = match kind {
        FilterKind::Warm => ColorAdjustment {
            temperature: 45,
            saturation: 8,
            brightness: 4,
            ..none
        },
        FilterKind::Cool => ColorAdjustment {
            temperature: -45,
            tint: -5,
            ..none
        },
        FilterKind::Vivid => ColorAdjustment {
            vibrance: 45,
            saturation: 20,
            contrast: 15,
            ..none
        },
        FilterKind::Soft => ColorAdjustment {
            contrast: -30,
            saturation: -18,
            fade: 30,
            brightness: 8,
            ..none
        },
        FilterKind::Mono => ColorAdjustment {
            saturation: -100,
            contrast: 10,
            ..none
        },
        FilterKind::Noir => ColorAdjustment {
            saturation: -100,
            contrast: 55,
            blacks: -35,
            exposure: -6,
            ..none
        },
        FilterKind::Vintage => ColorAdjustment {
            saturation: -30,
            temperature: 22,
            fade: 45,
            contrast: -8,
            ..none
        },
        FilterKind::Cinema => ColorAdjustment {
            contrast: 20,
            saturation: -12,
            ..none
        },
    };
    let split = if kind == FilterKind::Cinema { 1.0 } else { 0.0 };

    (color, split)
}

/// The three rows of the uniform, each value -1..1 and scaled by `strength`.
fn rows(color: ColorAdjustment, strength: f32) -> [[f32; 4]; 3] {
    [
        [
            color.brightness,
            color.contrast,
            color.saturation,
            color.temperature,
        ],
        [
            color.exposure,
            color.highlights,
            color.shadows,
            color.whites,
        ],
        [color.blacks, color.tint, color.vibrance, color.fade],
    ]
    .map(|row| {
        row.map(|value| {
            value.clamp(-COLOR_LIMIT, COLOR_LIMIT) as f32 / COLOR_LIMIT as f32 * strength
        })
    })
}

/// How an output pixel finds its place in the upright source, 0..1 from its top left:
/// `origin + x * pixel.x + y * pixel.y`.
#[derive(Clone, Copy)]
pub(crate) struct Mapping {
    pub origin: [f32; 2],
    pub x: [f32; 2],
    pub y: [f32; 2],
    /// Output pixels per source pixel.
    pub zoom: f32,
}

impl Mapping {
    /// Fills the output and crops the center.
    pub(crate) fn cover(frame: &VideoFrame, width: u32, height: u32) -> Self {
        let (upright_width, upright_height) = upright_size(frame);
        let zoom = (width as f32 / upright_width).max(height as f32 / upright_height);
        let step_u = 1.0 / (zoom * upright_width);
        let step_v = 1.0 / (zoom * upright_height);

        Self {
            origin: [
                -(width as f32 - zoom * upright_width) / 2.0 * step_u,
                -(height as f32 - zoom * upright_height) / 2.0 * step_v,
            ],
            x: [step_u, 0.0],
            y: [0.0, step_v],
            zoom,
        }
    }
}

pub(crate) fn upright_size(frame: &VideoFrame) -> (f32, f32) {
    let (width, height) = (frame.width as f32, frame.height as f32);
    match frame.rotation {
        Rotation::None | Rotation::Clockwise180 => (width, height),
        Rotation::Clockwise90 | Rotation::Clockwise270 => (height, width),
    }
}

/// `kr` and `kb` of a Y'CbCr matrix.
pub(crate) fn weights(matrix: Matrix) -> [f32; 2] {
    match matrix {
        Matrix::Bt601 => [0.299, 0.114],
        Matrix::Bt709 => [0.2126, 0.0722],
        Matrix::Bt2020 => [0.2627, 0.0593],
    }
}

pub(crate) fn params(
    frame: &VideoFrame,
    grade: Grade,
    mapping: Mapping,
    is_hdr_output: bool,
) -> PictureParams {
    let (source_width, source_height) = (frame.width as f32, frame.height as f32);
    let Mapping { origin, x, y, zoom } = mapping;
    // The same mapping for the planes as they are stored, before the source is turned upright.
    let stored = |[u, v]: [f32; 2], one: f32| match frame.rotation {
        Rotation::None => [u, v],
        Rotation::Clockwise90 => [v, one - u],
        Rotation::Clockwise180 => [one - u, one - v],
        Rotation::Clockwise270 => [one - v, u],
    };
    let (origin, axis_x, axis_y) = (stored(origin, 1.0), stored(x, 0.0), stored(y, 0.0));

    let chroma_width = frame.width.div_ceil(2) as f32;
    let chroma_height = frame.height.div_ceil(2) as f32;
    let (luma_range, chroma_range) = ranges(frame);

    PictureParams {
        origin,
        axis_x,
        axis_y,
        chroma_scale: [
            source_width / (2.0 * chroma_width),
            source_height / (2.0 * chroma_height),
        ],
        // Chroma is sited with the left luma sample.
        chroma_shift: 0.25 / chroma_width,
        taps: (1.0 / zoom - 0.05).ceil().clamp(1.0, MAX_TAPS) as u32,
        transfer: match frame.color.transfer {
            Transfer::Sdr => 0,
            Transfer::Hlg => 1,
            Transfer::Pq => 2,
            Transfer::AppleLog => 3,
        },
        is_bt2020: u32::from(frame.color.matrix == Matrix::Bt2020),
        luma_range,
        chroma_range,
        weights: weights(frame.color.matrix),
        tone: tone(frame.color.transfer, is_hdr_output),
        ..grade_params(grade)
    }
}

/// The uniform with the grade alone, which is all that `fs_grade` reads.
pub(crate) fn grade_params(grade: Grade) -> PictureParams {
    let [adjust, light, finish] = rows(grade.color, 1.0);
    let (filter_color, split, strength) = match grade.filter {
        Some(filter) => {
            let (color, split) = filter_values(filter.kind);
            let strength = filter.strength_percent.min(100) as f32 / 100.0;
            (color, split * strength, strength)
        }
        None => (ColorAdjustment::default(), 0.0, 0.0),
    };
    let [filter_adjust, filter_light, filter_finish] = rows(filter_color, strength);

    PictureParams {
        split,
        adjust,
        light,
        finish,
        filter_adjust,
        filter_light,
        filter_finish,
        ..PictureParams::zeroed()
    }
}

/// Knee, highest output and highest input of the tone map; all zeros is none.
pub(crate) fn tone(transfer: Transfer, is_hdr_output: bool) -> [f32; 4] {
    match (transfer, is_hdr_output) {
        (Transfer::Sdr, _) | (Transfer::Hlg, true) => [0.0; 4],
        (Transfer::AppleLog, true) => [HDR_SHOULDER_KNEE, HLG_TOP, APPLE_LOG_PEAK, 0.0],
        (_, true) => [HDR_SHOULDER_KNEE, HLG_TOP, PQ_PEAK, 0.0],
        (Transfer::Pq, false) => [SHOULDER_KNEE, SDR_TOP, PQ_PEAK, 0.0],
        (Transfer::AppleLog, false) => [SHOULDER_KNEE, SDR_TOP, APPLE_LOG_PEAK, 0.0],
        (_, false) => [SHOULDER_KNEE, SDR_TOP, HLG_TOP, 0.0],
    }
}

/// How a stored sample becomes luma in 0..1 and chroma around 0.
fn ranges(frame: &VideoFrame) -> ([f32; 2], [f32; 2]) {
    // Codes per unit of a normalized texture sample; P010 keeps its 10 bits at the top.
    let (codes, depth) = match frame.layout {
        PixelLayout::Nv12 => (255.0, 1.0),
        PixelLayout::P010 => (65535.0 / 64.0, 4.0),
        // Read as RGBA, without a matrix.
        PixelLayout::Rgba => return ([1.0, 0.0], [1.0, 0.0]),
    };
    let middle = 128.0 * depth;
    let (black, luma_span, chroma_span) = if frame.color.is_full_range {
        let span = 256.0 * depth - 1.0;
        (0.0, span, span)
    } else {
        (16.0 * depth, 219.0 * depth, 224.0 * depth)
    };

    (
        [codes / luma_span, -black / luma_span],
        [codes / chroma_span, -middle / chroma_span],
    )
}
