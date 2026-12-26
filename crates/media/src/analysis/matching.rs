use editor_core::ColorAdjustment;

use super::PictureMeasures;

const COLOR_LIMIT: f32 = 100.0;
// Color units for one point of a measure. Under what would close the gap: two different scenes
// differ by what they show too, not only by their light.
const BRIGHTNESS_PER_POINT: f32 = 3.0;
const TEMPERATURE_PER_POINT: f32 = 2.5;
const CONTRAST_PER_RATIO: f32 = 100.0;
const EVEN_BRIGHTNESS: f32 = 48.0;
const EVEN_CONTRAST: f32 = 45.0;
// A correction stays gentle: a dark shot may be dark on purpose.
const CORRECTION_LIMIT: f32 = 40.0;
const FLAT: f32 = 1.0;
// A warm or a cold scene is often meant: only a quarter of its cast is taken off.
const KEPT_WARMTH: f32 = 0.75;

/// `base`, moved so that a picture measured as `from` comes close to one measured as `like`.
pub fn matched_color(
    from: &PictureMeasures,
    like: &PictureMeasures,
    base: ColorAdjustment,
) -> ColorAdjustment {
    let moved =
        |value: i32, by: f32| (value as f32 + by).round().clamp(-COLOR_LIMIT, COLOR_LIMIT) as i32;
    let [brightness, contrast, temperature] = corrections(from, like);

    ColorAdjustment {
        brightness: moved(base.brightness, brightness),
        contrast: moved(base.contrast, contrast),
        temperature: moved(base.temperature, temperature),
        ..base
    }
}

/// The color values that even out a picture: its light, contrast and cast.
pub fn auto_color(from: &PictureMeasures) -> ColorAdjustment {
    let even = PictureMeasures {
        brightness_percent: EVEN_BRIGHTNESS,
        contrast_percent: EVEN_CONTRAST,
        warmth_percent: from.warmth_percent * KEPT_WARMTH,
        ..from.clone()
    };
    let [brightness, contrast, temperature] =
        corrections(from, &even).map(|value| value.round() as i32);

    ColorAdjustment {
        brightness,
        contrast,
        temperature,
        ..ColorAdjustment::default()
    }
}

fn corrections(from: &PictureMeasures, like: &PictureMeasures) -> [f32; 3] {
    let ratio = like.contrast_percent.max(FLAT) / from.contrast_percent.max(FLAT);

    [
        (like.brightness_percent - from.brightness_percent) * BRIGHTNESS_PER_POINT,
        (ratio - 1.0) * CONTRAST_PER_RATIO,
        (like.warmth_percent - from.warmth_percent) * TEMPERATURE_PER_POINT,
    ]
    .map(|value| value.clamp(-CORRECTION_LIMIT, CORRECTION_LIMIT))
}
