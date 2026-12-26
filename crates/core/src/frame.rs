#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Sdr,
    Hlg,
    Pq,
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
