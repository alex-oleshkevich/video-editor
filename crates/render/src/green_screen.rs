use editor_core::{PixelLayout, VideoFrame};

use crate::picture;

/// The width of the border that is looked at, as a part of each side.
const BORDER_PART: u32 = 25;
const SAMPLES_PER_SIDE: u32 = 256;
/// How far green or blue must be above the other two channels to count as a screen.
const SCREEN_LEAD: f32 = 0.15;
const SCREEN_SHARE: f32 = 0.5;
/// Flat footage and a screen in poor light lead by far less. Such a color is used as the key
/// when too little of the border leads strongly.
const WEAK_LEAD: f32 = 0.02;
const ENOUGH_STRONG_SHARE: f32 = 0.1;
const PURE_GREEN: [f32; 3] = [0.0, 0.69, 0.25];

/// The color of a green or blue screen, measured on a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScreenColor {
    pub(crate) key: [f32; 3],
    /// Most of the border is this color.
    pub covers_border: bool,
}

/// Looks at the border for the dominant green or blue tone. Without one it is pure green.
pub fn screen_color(frame: &VideoFrame) -> ScreenColor {
    // Sum of the colors and their number, for green and for blue, first strong then weak.
    let mut strong = [([0.0; 3], 0_u32); 2];
    let mut weak = strong;
    let mut samples = 0;
    let band = |side: u32| (side / BORDER_PART).max(1);
    let (band_x, band_y) = (band(frame.width), band(frame.height));
    let step = |side: u32| (side / SAMPLES_PER_SIDE).max(1) as usize;

    for y in (0..frame.height).step_by(step(frame.height)) {
        for x in (0..frame.width).step_by(step(frame.width)) {
            let is_inside = (band_x..frame.width.saturating_sub(band_x)).contains(&x)
                && (band_y..frame.height.saturating_sub(band_y)).contains(&y);
            if is_inside {
                continue;
            }
            let Some(color) = color_at(frame, x, y) else {
                continue;
            };
            samples += 1;

            let [red, green, blue] = color;
            let leads = [green - red.max(blue), blue - red.max(green)];
            for (found, least) in [(&mut strong, SCREEN_LEAD), (&mut weak, WEAK_LEAD)] {
                if let Some(class) = leads.iter().position(|&lead| lead > least) {
                    let (sum, count) = &mut found[class];
                    for (total, value) in sum.iter_mut().zip(color) {
                        *total += value;
                    }
                    *count += 1;
                }
            }
        }
    }

    let larger = |found: [([f32; 3], u32); 2]| {
        if found[0].1 >= found[1].1 {
            found[0]
        } else {
            found[1]
        }
    };
    let (sum, count) = larger(strong);
    let (used_sum, used_count) = if count as f32 > samples as f32 * ENOUGH_STRONG_SHARE {
        (sum, count)
    } else {
        larger(weak)
    };
    let key = if used_count == 0 {
        PURE_GREEN
    } else {
        used_sum.map(|total| total / used_count as f32)
    };

    ScreenColor {
        key,
        covers_border: count as f32 > samples as f32 * SCREEN_SHARE,
    }
}

/// The color of one pixel from 0 to 1, or `None` for a transparent one.
fn color_at(frame: &VideoFrame, x: u32, y: u32) -> Option<[f32; 3]> {
    let (x, y, width) = (x as usize, y as usize, frame.width as usize);
    let chroma = y / 2 * width.div_ceil(2) * 2 + x / 2 * 2;
    let (luma, blue, red) = match frame.layout {
        PixelLayout::Rgba => {
            let pixel = frame.luma.get((y * width + x) * 4..)?.first_chunk::<4>()?;
            let [red, green, blue, alpha] = pixel.map(|value| f32::from(value) / 255.0);
            return (alpha > 0.5).then(|| [red, green, blue].map(|value| value / alpha));
        }
        PixelLayout::Nv12 => {
            let sample = |plane: &[u8], at: usize| plane.get(at).map(|value| f32::from(*value));
            (
                sample(&frame.luma, y * width + x)?,
                sample(&frame.chroma, chroma)?,
                sample(&frame.chroma, chroma + 1)?,
            )
        }
        PixelLayout::P010 => {
            // The 10 bits are at the top of each sample; scaled to the 8-bit code range.
            let sample = |plane: &[u8], at: usize| {
                let bytes = plane.get(at * 2..)?.first_chunk::<2>()?;
                Some(f32::from(u16::from_le_bytes(*bytes)) / 256.0)
            };
            (
                sample(&frame.luma, y * width + x)?,
                sample(&frame.chroma, chroma)?,
                sample(&frame.chroma, chroma + 1)?,
            )
        }
    };

    let (black, luma_span, chroma_span) = if frame.color.is_full_range {
        (0.0, 255.0, 255.0)
    } else {
        (16.0, 219.0, 224.0)
    };
    let luma = (luma - black) / luma_span;
    let [blue, red] = [blue, red].map(|value| (value - 128.0) / chroma_span);
    let [kr, kb] = picture::weights(frame.color.matrix);
    let red = luma + 2.0 * (1.0 - kr) * red;
    let blue = luma + 2.0 * (1.0 - kb) * blue;
    let green = (luma - kr * red - kb * blue) / (1.0 - kr - kb);

    Some([red, green, blue].map(|value| value.clamp(0.0, 1.0)))
}
