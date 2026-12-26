use gpui::{Keystroke, Window};

use crate::parts::window_room;

pub const CARD_WIDTH: f32 = 178.0;
pub const GAP: f32 = 24.0;
pub const SIDE_PADDING: f32 = 24.0;

pub fn columns(window: &Window) -> usize {
    (((room(window) + GAP) / (CARD_WIDTH + GAP)) as usize).max(1)
}

/// The space between two cards, stretched so that a full row reaches both sides.
pub fn spacing(window: &Window) -> f32 {
    let columns = columns(window);
    if columns == 1 {
        return GAP;
    }
    (room(window) - columns as f32 * CARD_WIDTH) / (columns - 1) as f32
}

fn room(window: &Window) -> f32 {
    f32::from(window_room(window).width) - SIDE_PADDING * 2.0
}

/// Where the arrows, Home and End lead, or `None` for any other key.
pub fn step(keystroke: &Keystroke, at: Option<usize>, columns: usize, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    let next = match (keystroke.key.as_str(), at) {
        ("home", _) => 0,
        ("end", _) => last,
        ("left" | "right" | "up" | "down", None) => 0,
        ("left", Some(at)) => at.saturating_sub(1),
        ("right", Some(at)) => at + 1,
        ("up", Some(at)) if at >= columns => at - columns,
        ("up", Some(at)) => at,
        ("down", Some(at)) if at / columns < last / columns => at + columns,
        ("down", Some(at)) => at,
        _ => return None,
    };

    Some(next.min(last))
}
