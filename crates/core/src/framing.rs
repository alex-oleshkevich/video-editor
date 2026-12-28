use crate::look::Percent;
use crate::placement::{
    CENTER_LIMIT, MAX_CLIP_CENTER, MAX_SCALE_PERCENT, MIN_CLIP_CENTER, MIN_SCALE_PERCENT, Placement,
};

const THOUSANDTHS: f32 = 1000.0;
/// How far outside an edge still counts as on it, in output pixels.
const TOLERANCE: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// What the crop leaves, turned, covers the whole frame.
    Fill,
    Fit,
}

/// Frame the kept part of a clip. Fill can exceed the placement limits.
pub fn framed(
    framing: Framing,
    placement: Placement,
    (source_width, source_height): (u32, u32),
    (width, height): (u32, u32),
) -> Option<Placement> {
    if framing == Framing::Fit {
        return Some(Placement {
            is_fitted: true,
            scale_percent: None,
            center_x: None,
            center_y: None,
            ..placement
        });
    }

    let source = (source_width.max(1) as f32, source_height.max(1) as f32);
    let frame = (width as f32, height as f32);
    let crop = placement.crop.unwrap_or_default();
    let part = |value: u32| value as f32 / THOUSANDTHS;
    let (left, right) = (part(crop.left), part(crop.right));
    let (top, bottom) = (part(crop.top), part(crop.bottom));
    let mirror = if placement.is_mirrored { -1.0 } else { 1.0 };
    let (sin, cos) = (placement.rotation_degrees as f32).to_radians().sin_cos();
    let turned = |x: f32, y: f32| (cos * x - sin * y, sin * x + cos * y);

    // At 100 percent the source covers the frame. All in output pixels at that size.
    let zoom = (frame.0 / source.0).max(frame.1 / source.1);
    let half = (
        source.0 * zoom * (1.0 - left - right) / 2.0,
        source.1 * zoom * (1.0 - top - bottom) / 2.0,
    );
    // From the middle of the whole picture to the middle of what the crop leaves.
    let (shift_x, shift_y) = turned(
        mirror * source.0 * zoom * (left - right) / 2.0,
        source.1 * zoom * (top - bottom) / 2.0,
    );

    let (sin_size, cos_size) = (sin.abs(), cos.abs());
    let across = (frame.0 * cos_size + frame.1 * sin_size) / 2.0;
    let down = (frame.0 * sin_size + frame.1 * cos_size) / 2.0;
    let exact = (across / half.0).max(down / half.1) * 100.0;

    let at = |percent: Percent| {
        let scale = percent as f32 / 100.0;
        // The middle of the whole picture that puts the kept part in the middle of the frame.
        let center = |shift: f32, side: f32| {
            let wanted = (0.5 - shift * scale / side) * THOUSANDTHS;
            (wanted.round() as i32).clamp(MIN_CLIP_CENTER, MAX_CLIP_CENTER)
        };
        let (center_x, center_y) = (center(shift_x, frame.0), center(shift_y, frame.1));
        let middle = (
            center_x as f32 / THOUSANDTHS * frame.0 + shift_x * scale,
            center_y as f32 / THOUSANDTHS * frame.1 + shift_y * scale,
        );
        // Each corner of the frame, seen from the kept part.
        let sides = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
        let holds = sides.into_iter().all(|(across, down): (f32, f32)| {
            let x = frame.0 * (1.0 + across) / 2.0 - middle.0;
            let y = frame.1 * (1.0 + down) / 2.0 - middle.1;
            (cos * x + sin * y).abs() <= half.0 * scale + TOLERANCE
                && (cos * y - sin * x).abs() <= half.1 * scale + TOLERANCE
        });
        let off_middle = |center: i32| (center != CENTER_LIMIT / 2).then_some(center);

        holds.then_some(Placement {
            is_fitted: false,
            scale_percent: (percent != 100).then_some(percent),
            center_x: off_middle(center_x),
            center_y: off_middle(center_y),
            ..placement
        })
    };

    // Whole percents only, rounded up. A hair of float error is not a percent.
    let least = ((exact - 0.01).ceil() as Percent).clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT);
    (least..=MAX_SCALE_PERCENT).find_map(at)
}
