use editor_core::{Crop, Framing, Placement, framed};

const WIDE: (u32, u32) = (1920, 1080);
const TALL: (u32, u32) = (1080, 1920);
const WHOLE: Crop = Crop {
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
};
const UNEVEN: Crop = Crop {
    left: 100,
    top: 0,
    right: 300,
    bottom: 200,
};

fn filled(
    source: (u32, u32),
    frame: (u32, u32),
    degrees: i32,
    crop: Crop,
) -> Option<(u32, i32, i32)> {
    let placement = Placement {
        rotation_degrees: degrees,
        crop: (crop != WHOLE).then_some(crop),
        ..Placement::default()
    };

    framed(Framing::Fill, placement, source, frame).map(|placement| {
        (
            placement.scale_percent.unwrap_or(100),
            placement.center_x.unwrap_or(500),
            placement.center_y.unwrap_or(500),
        )
    })
}

// What the crop leaves covers the frame when filled.
// GIVEN a 16:9 clip in a 9:16 frame or the reverse, turned by 0, 10 or 90 degrees
// WHEN it is filled, whole or cut unevenly
// THEN the scale is a whole percent large enough for the turn
// AND the position puts what is left over the frame, as near the middle as it can go
#[test]
fn fill_follows_the_crop_and_the_turn() {
    for (source, frame, degrees, crop, expected) in [
        (WIDE, TALL, 0, WHOLE, (100, 500, 500)),
        (WIDE, TALL, 10, WHOLE, (109, 500, 500)),
        (WIDE, TALL, 90, WHOLE, (57, 500, 500)),
        (WIDE, TALL, 0, UNEVEN, (125, 895, 625)),
        (WIDE, TALL, 10, UNEVEN, (136, 881, 676)),
        (WIDE, TALL, 90, UNEVEN, (94, 333, 667)),
        (TALL, WIDE, 0, WHOLE, (100, 500, 500)),
        (TALL, WIDE, 10, WHOLE, (109, 500, 500)),
        (TALL, WIDE, 90, WHOLE, (57, 500, 500)),
        (TALL, WIDE, 0, UNEVEN, (167, 667, 1000)),
        (TALL, WIDE, 10, UNEVEN, (185, 625, 1000)),
        (TALL, WIDE, 90, UNEVEN, (94, 333, 667)),
    ] {
        assert_eq!(
            filled(source, frame, degrees, crop),
            Some(expected),
            "{source:?} in {frame:?} at {degrees} degrees, {crop:?}"
        );
    }
}

// A crop that no scale and position can fill is refused, not filled with a gap.
// GIVEN a square clip in a square frame with 70% cut off its left side
// WHEN it is filled
// THEN there is no placement, because the position cannot go past the edge of the frame
#[test]
fn a_crop_too_far_to_one_side_cannot_fill() {
    let far = Crop { left: 700, ..WHOLE };

    assert_eq!(filled((1000, 1000), (1000, 1000), 0, far), None);
}
