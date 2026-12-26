use editor_core::{Background, Outline, Rgb, Shade, TextLook};
use gpui::{Hsla, Rgba};

const WIDTH_STEP: i64 = 5;
pub(super) const PERCENT_STEP: i64 = 10;
const OUTLINE_WIDTH: u32 = 20;
const SHADE_STRENGTH: u32 = 50;
const PLATE_OPACITY: u32 = 60;
const PLATE_CORNER: u32 = 4;
pub(super) const BLACK: Rgb = 0x00_0000;
pub(super) const YELLOW: Rgb = 0xFF_D60A;
pub(super) const WHITE: Rgb = 0xFF_FFFF;

/// The colors that have a picker, in the order of `TextProperties::colors`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Paint {
    Letters,
    Outline,
    Shadow,
    Glow,
    Plate,
    Gradient,
}

pub(super) const PAINTS: [Paint; 6] = [
    Paint::Letters,
    Paint::Outline,
    Paint::Shadow,
    Paint::Glow,
    Paint::Plate,
    Paint::Gradient,
];

pub(super) fn stepped(value: u32, delta: i64) -> u32 {
    u32::try_from((i64::from(value) + delta).max(0)).unwrap_or(u32::MAX)
}

pub(super) fn to_rgb(color: Hsla) -> Rgb {
    let color = Rgba::from(color);
    let channel = |value: f32| (value * 255.0).round() as u32;
    (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
}

pub(super) fn color_of(look: &TextLook, paint: Paint) -> Rgb {
    match paint {
        Paint::Letters => look.color.unwrap_or(WHITE),
        Paint::Outline => look.outline.map_or(BLACK, |outline| outline.color),
        Paint::Shadow => look.shadow.map_or(BLACK, |shadow| shadow.color),
        Paint::Glow => look.glow.map_or(YELLOW, |glow| glow.color),
        Paint::Plate => look.background.map_or(BLACK, |plate| plate.color),
        Paint::Gradient => look.gradient.unwrap_or(YELLOW),
    }
}

pub(super) fn set_color(look: &mut TextLook, shown: &TextLook, paint: Paint, color: Rgb) {
    match paint {
        Paint::Letters => look.color = Some(color),
        Paint::Outline => {
            look.outline = shown.outline.map(|outline| Outline { color, ..outline });
        }
        Paint::Shadow => look.shadow = shown.shadow.map(|shadow| Shade { color, ..shadow }),
        Paint::Glow => look.glow = shown.glow.map(|glow| Shade { color, ..glow }),
        Paint::Plate => {
            look.background = shown.background.map(|plate| Background { color, ..plate });
        }
        Paint::Gradient => look.gradient = Some(color),
    }
}

/// An effect of the style is switched off by a zero; a gradient, which no style has, by leaving.
pub(super) fn switch_effect(look: &mut TextLook, shown: &TextLook, paint: Paint, is_on: bool) {
    let color = color_of(shown, paint);
    let strength = if is_on { SHADE_STRENGTH } else { 0 };

    match paint {
        Paint::Letters => {}
        Paint::Outline => {
            let width = if is_on { OUTLINE_WIDTH } else { 0 };
            look.outline = Some(Outline { color, width });
        }
        Paint::Shadow => look.shadow = Some(Shade { color, strength }),
        Paint::Glow => look.glow = Some(Shade { color, strength }),
        Paint::Plate => {
            let opacity = if is_on { PLATE_OPACITY } else { 0 };
            let corner = shown.background.map_or(PLATE_CORNER, |plate| plate.corner);
            look.background = Some(Background {
                color,
                opacity,
                corner,
            });
        }
        Paint::Gradient => look.gradient = is_on.then_some(color),
    }
}

/// The number beside an effect that is on: the width, the strength or the opacity.
pub(super) fn amount_of(look: &TextLook, paint: Paint) -> Option<u32> {
    let amount = match paint {
        Paint::Outline => look.outline.map(|outline| outline.width),
        Paint::Shadow => look.shadow.map(|shadow| shadow.strength),
        Paint::Glow => look.glow.map(|glow| glow.strength),
        Paint::Plate => look.background.map(|plate| plate.opacity),
        Paint::Letters | Paint::Gradient => None,
    };

    amount.filter(|amount| *amount > 0)
}

/// Never down to zero: that is what the switch is for.
pub(super) fn step_amount(look: &mut TextLook, shown: &TextLook, paint: Paint, sign: i64) {
    let Some(amount) = amount_of(shown, paint) else {
        return;
    };

    let step = if paint == Paint::Outline {
        WIDTH_STEP
    } else {
        PERCENT_STEP
    };
    let amount = stepped(amount, sign * step).max(1);
    match paint {
        Paint::Outline => {
            look.outline = shown.outline.map(|outline| Outline {
                width: amount,
                ..outline
            });
        }
        Paint::Shadow => {
            look.shadow = shown.shadow.map(|shadow| Shade {
                strength: amount,
                ..shadow
            });
        }
        Paint::Glow => {
            look.glow = shown.glow.map(|glow| Shade {
                strength: amount,
                ..glow
            });
        }
        Paint::Plate => {
            look.background = shown.background.map(|plate| Background {
                opacity: amount,
                ..plate
            });
        }
        Paint::Letters | Paint::Gradient => {}
    }
    *look = look.clamped();
}
