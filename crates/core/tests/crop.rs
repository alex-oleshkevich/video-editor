use editor_core::{Crop, drag_crop, moved_crop, shaped_crop};

// A dragged crop keeps its ratio and stays inside the picture.
// GIVEN the largest crop of half the width and the full height
// WHEN its bottom right corner is pulled far outside, then halfway in
// THEN it never leaves the picture
// AND its width stays half of its height
// AND a free drag of the left edge moves only that edge
#[test]
fn a_dragged_crop_keeps_its_ratio_inside_the_picture() {
    let start = shaped_crop(0.5);

    let outside = drag_crop(start, (1, 1), (5000, 5000), Some(0.5));
    let inside = drag_crop(start, (1, 1), (500, 500), Some(0.5));
    let free = drag_crop(start, (-1, 0), (100, 900), None);

    let crop = |left, top, right, bottom| Crop {
        left,
        top,
        right,
        bottom,
    };
    assert_eq!(start, crop(250, 0, 250, 0));
    assert_eq!(outside, crop(250, 0, 250, 0));
    assert_eq!(inside, crop(250, 0, 500, 500));
    assert_eq!(free, crop(100, 0, 250, 0));
}

// A moved crop keeps its size and stays inside the picture.
// GIVEN a crop with 100 off the left and top, and 300 off the right and bottom
// WHEN it is moved 500 left and 200 down
// THEN it stops at the left edge and keeps its size
#[test]
fn a_moved_crop_stops_at_the_edge_and_keeps_its_size() {
    let crop = Crop {
        left: 100,
        top: 100,
        right: 300,
        bottom: 300,
    };

    let moved = moved_crop(crop, (-500, 200));

    assert_eq!(
        (moved.left, moved.top, moved.right, moved.bottom),
        (0, 300, 400, 100)
    );
}
