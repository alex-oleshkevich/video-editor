use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use crate::project::{CaptionStyle, Title, TitleStyle};

/// A length in a frame whose short side is 324.
pub type Units = u32;
pub type Tenths = u32;
pub type Percent = u32;
/// 0xRRGGBB.
pub type Rgb = u32;

const MIN_SIZE: Units = 6;
const MAX_SIZE: Units = 200;
const MIN_WEIGHT: u16 = 100;
const MAX_WEIGHT: u16 = 900;
const WEIGHT_STEP: u16 = 100;
const MAX_COLOR: Rgb = 0xFF_FFFF;
const MAX_OUTLINE_WIDTH: Tenths = 60;
const MAX_PERCENT: Percent = 100;
const MAX_CORNER: Units = 100;
const MIN_LETTER_SPACING: i32 = -20;
const MAX_LETTER_SPACING: i32 = 200;
const MIN_LINE_SPACING: Percent = 50;
const MAX_LINE_SPACING: Percent = 300;

/// A built-in family and the weights it can draw.
pub struct FontFamily {
    pub name: &'static str,
    pub min_weight: u16,
    pub max_weight: u16,
}

const fn family(name: &'static str, min_weight: u16, max_weight: u16) -> FontFamily {
    FontFamily {
        name,
        min_weight,
        max_weight,
    }
}

/// The first one stands in for an unknown name.
pub const FONT_FAMILIES: [FontFamily; 16] = [
    family("Golos Text", 400, 900),
    family("Inter", 100, 900),
    family("Montserrat", 100, 900),
    family("Rubik", 300, 900),
    family("Oswald", 200, 700),
    family("Sofia Sans Extra Condensed", 100, 900),
    family("Unbounded", 200, 900),
    family("Rubik Mono One", 400, 400),
    family("Playfair Display", 400, 900),
    family("Lora", 400, 700),
    family("Caveat", 400, 700),
    family("Pacifico", 400, 400),
    family("Bad Script", 400, 400),
    family("Nunito", 200, 900),
    family("Comfortaa", 300, 700),
    family("JetBrains Mono", 100, 800),
];

impl FontFamily {
    pub fn named(name: &str) -> &'static Self {
        FONT_FAMILIES
            .iter()
            .find(|family| family.name == name)
            .unwrap_or(&FONT_FAMILIES[0])
    }

    /// The closest weight this family has.
    pub fn weight(&self, wanted: u16) -> u16 {
        let rounded = wanted.saturating_add(WEIGHT_STEP / 2) / WEIGHT_STEP * WEIGHT_STEP;
        rounded.clamp(self.min_weight, self.max_weight)
    }
}
const MARKER_COLOR: Rgb = 0xFF_375F;
const ACCENT_COLOR: Rgb = 0xFF_D60A;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Outline {
    #[schemars(range(min = 0, max = 16777215))]
    pub color: Rgb,
    #[schemars(
        range(min = 0, max = 60),
        description = "In tenths of a unit; 0 is none"
    )]
    pub width: Tenths,
}

/// A shadow or a glow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Shade {
    #[schemars(range(min = 0, max = 16777215))]
    pub color: Rgb,
    #[schemars(range(min = 0, max = 100), description = "0 is none, 50 is usual")]
    pub strength: Percent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct Background {
    #[schemars(range(min = 0, max = 16777215))]
    pub color: Rgb,
    #[schemars(range(min = 0, max = 100), description = "Percent; 0 is none")]
    pub opacity: Percent,
    #[schemars(range(min = 0, max = 100), description = "Corner radius in units")]
    pub corner: Units,
}

/// How text looks. A missing value means "as in the chosen style".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TextLook {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "font_names")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 6, max = 200),
        description = "Letter size in units: the short side of the frame is 324 units"
    )]
    pub size: Option<Units>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 100, max = 900), description = "400 is normal, 700 bold")]
    pub weight: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_underlined: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_uppercase: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment: Option<Alignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 0, max = 16777215),
        description = "Letter color as the number 0xRRGGBB, 16777215 is white"
    )]
    pub color: Option<Rgb>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 0, max = 16777215),
        description = "Second color: the letters go from color at the top to this at the bottom"
    )]
    pub gradient: Option<Rgb>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shade>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<Shade>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = -20, max = 200),
        description = "Extra room between letters, in tenths of a unit"
    )]
    pub letter_spacing: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        range(min = 50, max = 300),
        description = "Line height in percent of the style's own"
    )]
    pub line_spacing: Option<Percent>,
}

fn font_names(_: &mut SchemaGenerator) -> Schema {
    let names: Vec<Cow<str>> = FONT_FAMILIES
        .iter()
        .map(|family| family.name.into())
        .collect();

    json_schema!({ "type": "string", "enum": names })
}

impl TextLook {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// This look with the values of `over` on top.
    pub fn merged(&self, over: &Self) -> Self {
        Self {
            font: over.font.clone().or_else(|| self.font.clone()),
            size: over.size.or(self.size),
            weight: over.weight.or(self.weight),
            is_italic: over.is_italic.or(self.is_italic),
            is_underlined: over.is_underlined.or(self.is_underlined),
            is_uppercase: over.is_uppercase.or(self.is_uppercase),
            alignment: over.alignment.or(self.alignment),
            color: over.color.or(self.color),
            gradient: over.gradient.or(self.gradient),
            outline: over.outline.or(self.outline),
            shadow: over.shadow.or(self.shadow),
            glow: over.glow.or(self.glow),
            background: over.background.or(self.background),
            letter_spacing: over.letter_spacing.or(self.letter_spacing),
            line_spacing: over.line_spacing.or(self.line_spacing),
        }
    }

    /// Every value brought into its range: a project file can hold anything.
    pub fn clamped(&self) -> Self {
        let color = |color: Rgb| color.min(MAX_COLOR);
        let shade = |shade: Shade| Shade {
            color: color(shade.color),
            strength: shade.strength.min(MAX_PERCENT),
        };

        Self {
            font: self
                .font
                .as_deref()
                .map(|name| FontFamily::named(name).name.to_owned()),
            size: self.size.map(|size| size.clamp(MIN_SIZE, MAX_SIZE)),
            weight: self
                .weight
                .map(|weight| weight.clamp(MIN_WEIGHT, MAX_WEIGHT)),
            color: self.color.map(color),
            gradient: self.gradient.map(color),
            outline: self.outline.map(|outline| Outline {
                color: color(outline.color),
                width: outline.width.min(MAX_OUTLINE_WIDTH),
            }),
            shadow: self.shadow.map(shade),
            glow: self.glow.map(shade),
            background: self.background.map(|background| Background {
                color: color(background.color),
                opacity: background.opacity.min(MAX_PERCENT),
                corner: background.corner.min(MAX_CORNER),
            }),
            letter_spacing: self
                .letter_spacing
                .map(|spacing| spacing.clamp(MIN_LETTER_SPACING, MAX_LETTER_SPACING)),
            line_spacing: self
                .line_spacing
                .map(|spacing| spacing.clamp(MIN_LINE_SPACING, MAX_LINE_SPACING)),
            ..*self
        }
    }

    /// The name of the first value outside its range.
    pub fn bad_value(&self) -> Option<&'static str> {
        let fits = self.clamped();

        [
            ("font", self.font != fits.font),
            ("size", self.size != fits.size),
            ("weight", self.weight != fits.weight),
            ("color", self.color != fits.color),
            ("gradient", self.gradient != fits.gradient),
            ("outline", self.outline != fits.outline),
            ("shadow", self.shadow != fits.shadow),
            ("glow", self.glow != fits.glow),
            ("background", self.background != fits.background),
            ("letter_spacing", self.letter_spacing != fits.letter_spacing),
            ("line_spacing", self.line_spacing != fits.line_spacing),
        ]
        .into_iter()
        .find_map(|(name, is_bad)| is_bad.then_some(name))
    }

    /// What every style starts from: white letters with a soft shadow.
    fn style(size: Units, weight: u16) -> Self {
        Self {
            font: Some(FONT_FAMILIES[0].name.to_owned()),
            size: Some(size),
            weight: Some(weight),
            is_italic: Some(false),
            is_underlined: Some(false),
            is_uppercase: Some(false),
            alignment: Some(Alignment::Center),
            color: Some(MAX_COLOR),
            shadow: Some(Shade {
                color: 0,
                strength: 50,
            }),
            letter_spacing: Some(0),
            line_spacing: Some(100),
            ..Self::default()
        }
    }

    /// Black letters on a white plate.
    fn on_plate(self) -> Self {
        Self {
            color: Some(0),
            shadow: None,
            background: Some(Background {
                color: MAX_COLOR,
                opacity: MAX_PERCENT,
                corner: 4,
            }),
            ..self
        }
    }

    fn outlined(self, color: Rgb, width: Tenths) -> Self {
        Self {
            shadow: None,
            outline: Some(Outline { color, width }),
            ..self
        }
    }
}

impl Title {
    /// The size that is seen: the one of the look or of the style, after `scale_percent`.
    pub fn shown_size(&self) -> Units {
        let base = self.look.size.or(self.style.base_look().size);
        let scaled = base.unwrap_or(MIN_SIZE).saturating_mul(self.scale_percent);

        (scaled.saturating_add(50) / 100).min(MAX_SIZE)
    }
}

impl TitleStyle {
    /// Every value of the style; only a gradient, an outline, a shadow, a glow and a
    /// background can be absent.
    pub fn base_look(self) -> TextLook {
        match self {
            Self::Large => TextLook::style(32, 600),
            Self::Plate => TextLook::style(13, 600).on_plate(),
            Self::Spaced => TextLook {
                letter_spacing: Some(30),
                ..TextLook::style(12, 400)
            },
            // Its letters are hollow: only the line around them is drawn, in `color`.
            Self::Outline => TextLook::style(18, 600).outlined(MAX_COLOR, 10),
            Self::Step => TextLook::style(16, 500),
            Self::Underline => TextLook::style(14, 500),
        }
    }
}

impl CaptionStyle {
    pub fn base_look(self) -> TextLook {
        let plain = TextLook::style(20, 600);
        let in_font = |font: &str, size, weight| TextLook {
            font: Some(font.to_owned()),
            ..TextLook::style(size, weight)
        };
        match self {
            Self::Plain | Self::CurrentWord | Self::Accent | Self::Marker => plain,
            Self::Outline => plain.outlined(0, 15),
            Self::Plate => plain.on_plate(),
            Self::OneWord => TextLook::style(30, 700),
            Self::Typewriter => in_font("JetBrains Mono", 18, 600),
            Self::Handwriting => in_font("Caveat", 28, 600),
        }
    }

    /// What sets a marked word apart from the rest of its phrase.
    pub fn key_look(self) -> TextLook {
        match self {
            Self::Marker => TextLook {
                background: Some(Background {
                    color: MARKER_COLOR,
                    opacity: MAX_PERCENT,
                    corner: 4,
                }),
                ..TextLook::default()
            },
            _ => TextLook {
                color: Some(ACCENT_COLOR),
                size: (self == Self::Accent).then_some(24),
                ..TextLook::default()
            },
        }
    }
}
