#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Sdr,
    Hlg,
    Pq,
    /// Apple Log: scene light on a log curve, with BT.2020 primaries.
    AppleLog,
}

// The constants of Apple's Apple Log Profile white paper, as color.wgsl has them.
const APPLE_LOG_R0: f32 = -0.056_410_88;
const APPLE_LOG_RT: f32 = 0.01;
const APPLE_LOG_C: f32 = 47.287_11;
const APPLE_LOG_BETA: f32 = 0.009_640_52;
const APPLE_LOG_GAMMA: f32 = 0.085_504_79;
const APPLE_LOG_DELTA: f32 = 0.693_369_45;
const BT2020_TO_709: [[f32; 3]; 3] = [
    [1.660_491, -0.587_641, -0.072_85],
    [-0.124_550, 1.132_9, -0.008_349],
    [-0.018_151, -0.100_579, 1.118_73],
];

/// An Apple Log colour as it looks in SDR, for what is read or drawn without the compositor.
/// Bright parts are clipped here, where the compositor rolls them off.
pub fn apple_log_to_srgb(signal: [f32; 3]) -> [f32; 3] {
    let turn = APPLE_LOG_C * (APPLE_LOG_RT - APPLE_LOG_R0).powi(2);
    let light = signal.map(|value| {
        if value >= turn {
            ((value - APPLE_LOG_DELTA) / APPLE_LOG_GAMMA).exp2() - APPLE_LOG_BETA
        } else {
            (value.max(0.0) / APPLE_LOG_C).sqrt() + APPLE_LOG_R0
        }
    });

    BT2020_TO_709.map(|row| {
        let linear = (row[0] * light[0] + row[1] * light[1] + row[2] * light[2]).clamp(0.0, 1.0);
        if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorInfo {
    pub matrix: Matrix,
    pub transfer: Transfer,
    pub is_full_range: bool,
}

/// How a phone held the camera: the picture is turned clockwise to stand upright.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelLayout {
    /// 8 bits, 4:2:0, one luma plane and one interleaved chroma plane.
    Nv12,
    /// The same with 10 bits in the high bits of little-endian 16-bit samples.
    P010,
    /// 8-bit RGBA with premultiplied alpha, all in `luma`; `chroma` is empty.
    Rgba,
}

/// A decoded picture. Both planes are tightly packed: a row has no padding.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    pub color: ColorInfo,
    pub rotation: Rotation,
    /// In ticks of the source time base.
    pub ticks: i64,
    pub luma: Vec<u8>,
    pub chroma: Vec<u8>,
}

/// How much of each point of a picture is kept: a square over the whole upright picture,
/// whatever its shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mask {
    pub side: u32,
    /// Row by row, 0 removed and 255 kept.
    pub values: Vec<u8>,
}
