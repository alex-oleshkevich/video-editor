use crate::placement::Crop;

const WHOLE: i32 = 1000;
const LEAST: i32 = 100;

pub type Handle = (i32, i32);

pub fn drag_crop(crop: Crop, handle: Handle, point: (i32, i32), shape: Option<f32>) -> Crop {
    let (mut left, mut right) = (crop.left as i32, WHOLE - crop.right as i32);
    let (mut top, mut bottom) = (crop.top as i32, WHOLE - crop.bottom as i32);
    let (across, down) = handle;
    let pull = |at: i32, from: i32, to: i32| at.clamp(from, to.max(from));
    match across {
        -1 => left = pull(point.0, 0, right - LEAST),
        1 => right = pull(point.0, left + LEAST, WHOLE),
        _ => {}
    }
    match down {
        -1 => top = pull(point.1, 0, bottom - LEAST),
        1 => bottom = pull(point.1, top + LEAST, WHOLE),
        _ => {}
    }

    if let Some(shape) = shape {
        let room = |direction: i32, start: i32, end: i32| match direction {
            -1 => end,
            1 => WHOLE - start,
            _ => (start + end).min(2 * WHOLE - start - end),
        };
        let (width_room, height_room) = (room(across, left, right), room(down, top, bottom));
        let wanted = if across == 0 {
            (bottom - top) as f32 * shape
        } else {
            (right - left) as f32
        };
        let width = wanted
            .min(width_room as f32)
            .min(height_room as f32 * shape);
        let place = |direction: i32, start: i32, end: i32, size: i32| match direction {
            -1 => (end - size, end),
            1 => (start, start + size),
            _ => ((start + end - size) / 2, (start + end + size) / 2),
        };
        (left, right) = place(across, left, right, width.round() as i32);
        (top, bottom) = place(down, top, bottom, (width / shape).round() as i32);
    }

    Crop {
        left: left.max(0) as u32,
        top: top.max(0) as u32,
        right: (WHOLE - right).max(0) as u32,
        bottom: (WHOLE - bottom).max(0) as u32,
    }
}

pub fn shaped_crop(shape: f32) -> Crop {
    let side = |share: f32| ((WHOLE as f32 * (1.0 - share.min(1.0))) / 2.0).round() as u32;
    let (across, down) = (side(shape), side(1.0 / shape));

    Crop {
        left: across,
        top: down,
        right: across,
        bottom: down,
    }
}

pub fn moved_crop(crop: Crop, (across, down): (i32, i32)) -> Crop {
    let across = across.clamp(-(crop.left as i32), crop.right as i32);
    let down = down.clamp(-(crop.top as i32), crop.bottom as i32);
    let pushed = |side: u32, by: i32| (side as i32 + by) as u32;

    Crop {
        left: pushed(crop.left, across),
        top: pushed(crop.top, down),
        right: pushed(crop.right, -across),
        bottom: pushed(crop.bottom, -down),
    }
}
