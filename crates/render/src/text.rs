use std::ops::Range;
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, LayoutGlyph, Metrics, Shaping, Style, SwashCache, Weight,
    Wrap, fontdb,
};
use editor_core::{
    Alignment, CaptionStyle, FONT_FAMILIES, FontFamily, Percent, Rgb, TextLook, TextPose, Title,
    TitleStyle,
};

macro_rules! fonts {
    ($($file:literal),+ $(,)?) => {
        [$(include_bytes!(concat!("../../../assets/fonts/", $file)).as_slice()),+]
    };
}

// The static files of Golos Text come first: they win over its variable one at their weights.
pub const FONTS: [&[u8]; 27] = fonts![
    "GolosText-Regular.ttf",
    "GolosText-Medium.ttf",
    "GolosText-SemiBold.ttf",
    "GolosText-Variable.ttf",
    "inter/Inter.ttf",
    "inter/Inter-Italic.ttf",
    "montserrat/Montserrat.ttf",
    "montserrat/Montserrat-Italic.ttf",
    "rubik/Rubik.ttf",
    "rubik/Rubik-Italic.ttf",
    "oswald/Oswald.ttf",
    "sofia-sans-extra-condensed/SofiaSansExtraCondensed.ttf",
    "sofia-sans-extra-condensed/SofiaSansExtraCondensed-Italic.ttf",
    "unbounded/Unbounded.ttf",
    "rubik-mono-one/RubikMonoOne.ttf",
    "playfair-display/PlayfairDisplay.ttf",
    "playfair-display/PlayfairDisplay-Italic.ttf",
    "lora/Lora.ttf",
    "lora/Lora-Italic.ttf",
    "caveat/Caveat.ttf",
    "pacifico/Pacifico.ttf",
    "bad-script/BadScript.ttf",
    "nunito/Nunito.ttf",
    "nunito/Nunito-Italic.ttf",
    "comfortaa/Comfortaa.ttf",
    "jetbrains-mono/JetBrainsMono.ttf",
    "jetbrains-mono/JetBrainsMono-Italic.ttf",
];

// All sizes are in units of a frame whose short side is 324.
pub(crate) const REFERENCE_SHORT_SIDE: f32 = 324.0;
const SIDE_MARGIN: f32 = 24.0;
const TEXT_WIDTH: f32 = REFERENCE_SHORT_SIDE - 2.0 * SIDE_MARGIN;
pub(crate) const CAPTION_BOTTOM_MARGIN: f32 = 32.0;
const CAPTION_LINES: usize = 2;
const CAPTION_SIZE: f32 = 20.0;
const CAPTION_LINE_HEIGHT: f32 = 26.0;
const STEP_LABEL_FONT: (f32, f32) = (11.0, 15.0);
const CAPTION_PLATE_PADDING: f32 = 6.0;
const TITLE_PLATE_PADDING: f32 = 8.0;
const UNDERLINE_WIDTH: f32 = 24.0;
const UNDERLINE_HEIGHT: f32 = 2.0;
const UNDERLINE_GAP: f32 = 4.0;
/// Above this the line costs too much to draw and hides the letters.
const MAX_OUTLINE: f32 = 8.0;
const MIN_HOLLOW_OUTLINE: f32 = 0.5;
const MAX_TEXT_SIZE: f32 = 200.0;
const USUAL_STRENGTH: f32 = 50.0;
/// How far letters can reach out of their box, in sizes.
const OVERHANG: f32 = 0.35;
const UNDERLINE_OFFSET: f32 = 0.12;
const UNDERLINE_THICKNESS: f32 = 0.065;
const UNSAID: Rgb = 0x8E8E93;
const STEP_LABEL: Rgb = 0xB8B8BD;
const BALANCE_STEPS: usize = 8;

const MAX_TEXT_CHARS: usize = 500;
const MIN_TITLE_SCALE_PERCENT: u32 = 20;
const MAX_TITLE_SCALE_PERCENT: u32 = 400;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Ink {
    pub color: Rgb,
    /// The color at the bottom of the letters, when it is not the same.
    pub gradient: Option<Rgb>,
}

pub(crate) struct Glyph {
    pub glyph: LayoutGlyph,
    pub x: f32,
    pub baseline: f32,
    pub ink: Ink,
}

#[derive(Clone, Copy)]
pub(crate) struct Outline {
    pub radius: f32,
    pub color: Rgb,
    /// Only the line is drawn: the letters stay empty.
    pub is_hollow: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Shadow {
    pub color: Rgb,
    /// 1 is the shadow of the design.
    pub strength: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Glow {
    pub color: Rgb,
    pub strength: f32,
    /// How many times the usual width.
    pub spread: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct Plate {
    pub area: Area,
    pub color: Rgb,
    pub opacity: Percent,
}

pub(crate) struct Cell {
    pub bytes: Range<usize>,
    pub area: Area,
}

#[derive(Default)]
pub(crate) struct Block {
    pub cells: Vec<Cell>,
    pub width: f32,
    pub height: f32,
    pub glyphs: Vec<Glyph>,
    pub plate: Option<Plate>,
    pub bars: Vec<(Area, Rgb)>,
    pub outline: Option<Outline>,
    pub shadow: Option<Shadow>,
    pub glow: Option<Glow>,
    /// How far the letters can reach out of the box.
    pub overhang: f32,
}

pub(crate) struct Line {
    glyphs: Vec<LayoutGlyph>,
    baseline: f32,
    height: f32,
    left: f32,
    width: f32,
}

struct Font {
    family: &'static str,
    size: f32,
    line_height: f32,
    weight: u16,
    letter_spacing: f32,
    is_italic: bool,
}

/// A style with the changes of the person on top, every value filled in.
struct Design {
    look: TextLook,
    family: &'static FontFamily,
    has_own_color: bool,
    /// How many times larger than the style the letters are.
    grown: f32,
}

impl Design {
    fn new(base: TextLook, own: &TextLook, scale: f32) -> Self {
        let own = own.clamped();
        let base_size = base.size.unwrap_or(1) as f32;
        let look = base.merged(&own);
        let size = look.size.unwrap_or(1) as f32;

        Self {
            family: FontFamily::named(look.font.as_deref().unwrap_or_default()),
            has_own_color: own.color.is_some(),
            grown: (scale * (size / base_size)).min(MAX_TEXT_SIZE / base_size),
            look,
        }
    }

    fn font(&self, size: f32, line_height: f32) -> Font {
        let line_spacing = self.look.line_spacing.unwrap_or(100) as f32 / 100.0;

        Font {
            family: self.family.name,
            size: size * self.grown,
            line_height: line_height * self.grown * line_spacing,
            weight: self.family.weight(self.look.weight.unwrap_or(400)),
            letter_spacing: self.look.letter_spacing.unwrap_or(0) as f32 / 10.0 * self.grown,
            is_italic: self.look.is_italic == Some(true),
        }
    }

    fn cased(&self, text: String) -> String {
        if self.look.is_uppercase == Some(true) {
            text.to_uppercase()
        } else {
            text
        }
    }

    fn ink(&self) -> Ink {
        Ink {
            color: self.look.color.unwrap_or_default(),
            gradient: self.look.gradient,
        }
    }

    fn padding(&self, plate_padding: f32) -> f32 {
        match self.look.background {
            Some(background) if background.opacity > 0 => plate_padding * self.grown,
            _ => 0.0,
        }
    }

    /// The effects of the design on a block whose letters are already placed.
    fn finish(&self, block: &mut Block, is_hollow: bool, size: f32) {
        let color = self.ink().color;
        block.outline = self.look.outline.and_then(|outline| {
            let mut radius = outline.width as f32 / 10.0 * self.grown;
            if is_hollow {
                radius = radius.max(MIN_HOLLOW_OUTLINE);
            }
            (radius > 0.0).then_some(Outline {
                radius: radius.min(MAX_OUTLINE),
                color: if is_hollow { color } else { outline.color },
                is_hollow,
            })
        });
        block.shadow = self
            .look
            .shadow
            .filter(|shadow| shadow.strength > 0)
            .map(|shadow| Shadow {
                color: shadow.color,
                strength: shadow.strength as f32 / USUAL_STRENGTH,
            });
        block.glow = self
            .look
            .glow
            .filter(|glow| glow.strength > 0)
            .map(|glow| Glow {
                color: glow.color,
                strength: glow.strength as f32 / 100.0,
                spread: self.grown.clamp(0.5, 3.0),
            });

        let can_overflow = self.look.is_italic == Some(true)
            || self.family.name != FONT_FAMILIES[0].name
            || self.look.line_spacing < Some(100);
        if can_overflow {
            block.overhang = size * self.grown * OVERHANG;
        }

        if let Some(background) = self
            .look
            .background
            .filter(|background| background.opacity > 0)
        {
            block.plate = Some(Plate {
                area: Area {
                    x: 0.0,
                    y: 0.0,
                    width: block.width,
                    height: block.height,
                    radius: background.corner as f32,
                },
                color: background.color,
                opacity: background.opacity,
            });
        }
    }
}

pub(crate) struct Fonts {
    pub system: FontSystem,
    pub swash: SwashCache,
}

impl Fonts {
    pub(crate) fn new() -> Self {
        let mut database = fontdb::Database::new();
        for font in FONTS {
            database.load_font_source(fontdb::Source::Binary(Arc::new(font)));
        }

        Self {
            system: FontSystem::new_with_locale_and_db("ru-RU".to_owned(), database),
            swash: SwashCache::new(),
        }
    }

    fn shape(&mut self, text: &str, font: Font, max_width: f32) -> Vec<Line> {
        let attrs = Attrs::new()
            .family(Family::Name(font.family))
            .weight(Weight(font.weight))
            .style(if font.is_italic {
                Style::Italic
            } else {
                Style::Normal
            })
            .letter_spacing(font.letter_spacing / font.size);
        let mut buffer = Buffer::new_empty(Metrics::new(font.size, font.line_height));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);

        self.wrap(&mut buffer, max_width);
        self.balance(&mut buffer, max_width);

        // A glyph is counted from the start of its paragraph; the words said are counted in the text.
        let paragraphs: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();

        buffer
            .layout_runs()
            .map(|run| {
                let left = run.glyphs.iter().map(|glyph| glyph.x).reduce(f32::min);
                let right = run.glyphs.iter().map(|glyph| glyph.x + glyph.w);
                let left = left.unwrap_or(0.0);
                let right = right.fold(left, f32::max);

                let mut glyphs = run.glyphs.to_vec();
                for glyph in &mut glyphs {
                    glyph.start += paragraphs[run.line_i];
                    glyph.end += paragraphs[run.line_i];
                }

                Line {
                    glyphs,
                    baseline: run.line_y - run.line_top,
                    height: run.line_height,
                    left,
                    width: (right - left - font.letter_spacing).max(0.0),
                }
            })
            .collect()
    }

    fn wrap(&mut self, buffer: &mut Buffer, width: f32) {
        buffer.set_size(Some(width), None);
        buffer.shape_until_scroll(&mut self.system, false);
    }

    /// Narrows the box as far as the line count allows, so that the lines get even lengths.
    fn balance(&mut self, buffer: &mut Buffer, max_width: f32) {
        let line_count = buffer.layout_runs().count();
        if line_count < 2 {
            return;
        }

        buffer.set_wrap(Wrap::Word);
        let (mut too_narrow, mut fits) = (0.0, max_width);
        for _ in 0..BALANCE_STEPS {
            let width = (too_narrow + fits) / 2.0;
            self.wrap(buffer, width);

            let has_overflow = buffer.layout_runs().any(|run| run.line_w > width);
            if buffer.layout_runs().count() == line_count && !has_overflow {
                fits = width;
            } else {
                too_narrow = width;
            }
        }
        self.wrap(buffer, fits);

        if buffer.layout_runs().count() != line_count {
            buffer.set_wrap(Wrap::WordOrGlyph);
            self.wrap(buffer, max_width);
        }
    }
}

pub(crate) struct CaptionLines {
    lines: Vec<Line>,
    style: CaptionStyle,
    design: Design,
    /// As it is shown: the words said are counted in this text.
    pub text: String,
}

/// The end of the last word already said, in bytes. A word takes time in proportion to its length.
pub(crate) fn said_bytes(text: &str, progress_percent: u32) -> usize {
    let spoken = text.chars().count() * progress_percent.min(100) as usize;

    let mut chars_before = 0;
    let mut said = 0;
    for word in text.split_inclusive(char::is_whitespace) {
        if chars_before * 100 >= spoken {
            break;
        }
        chars_before += word.chars().count();
        said += word.len();
    }

    said
}

/// The byte of `to` that stands where byte `at` of `from` does. The two differ only in spaces and
/// case, so letters are counted.
pub(crate) fn same_place(from: &str, to: &str, at: usize) -> usize {
    let before = from.get(..at).unwrap_or(from);
    let letters = before
        .chars()
        .filter(|letter| !letter.is_whitespace())
        .count();
    let spaces = before.len() - before.trim_end().len();

    let mut left = letters;
    let mut place = 0;
    for (index, letter) in to.char_indices() {
        if left == 0 {
            break;
        }
        if !letter.is_whitespace() {
            left -= 1;
            place = index + letter.len_utf8();
        }
    }
    let after = to[place..].len() - to[place..].trim_start().len();
    let is_before_letter = from
        .get(at..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|letter| !letter.is_whitespace());

    place
        + if is_before_letter {
            after
        } else {
            spaces.min(after)
        }
}

/// The end of the word number `count`, in bytes.
pub(crate) fn word_bytes(text: &str, count: usize) -> usize {
    text.split_inclusive(char::is_whitespace)
        .take(count)
        .map(str::len)
        .sum()
}

/// The caption as one paragraph: line breaks are chosen here, not by the text.
pub(crate) fn caption_lines(
    fonts: &mut Fonts,
    text: &str,
    style: CaptionStyle,
    look: &TextLook,
    words_per_line: Option<u32>,
) -> CaptionLines {
    let design = Design::new(style.base_look(), look, 1.0);
    let words: Vec<&str> = text.split_whitespace().collect();
    let per_line = words_per_line.map_or(words.len(), |count| count as usize);
    let lines: Vec<String> = words
        .chunks(per_line.max(1))
        .map(|line| line.join(" "))
        .collect();
    let text = design.cased(lines.join("\n").chars().take(MAX_TEXT_CHARS).collect());
    let width = TEXT_WIDTH - 2.0 * design.padding(CAPTION_PLATE_PADDING);

    CaptionLines {
        lines: fonts.shape(&text, design.font(CAPTION_SIZE, CAPTION_LINE_HEIGHT), width),
        style,
        design,
        text,
    }
}

impl CaptionLines {
    /// A long caption is shown two lines at a time: this is the pair being said.
    pub(crate) fn page(&self, said_bytes: usize) -> usize {
        let current = self
            .lines
            .iter()
            .rposition(|line| line.glyphs.iter().any(|glyph| glyph.start < said_bytes));

        current.unwrap_or(0) / CAPTION_LINES
    }

    pub(crate) fn block(&self, page: usize, said_bytes: usize) -> Block {
        let lines = self.lines.chunks(CAPTION_LINES).nth(page).unwrap_or(&[]);
        let padding = self.design.padding(CAPTION_PLATE_PADDING);
        let ink = self.design.ink();
        let unsaid = Ink {
            color: UNSAID,
            gradient: None,
        };

        let mut block = Block {
            width: widest(lines) + 2.0 * padding,
            ..Block::default()
        };
        for line in lines {
            block.add_line(line, &self.design, padding, 0, |start| {
                let is_unsaid = self.style == CaptionStyle::CurrentWord && start >= said_bytes;
                if is_unsaid { unsaid } else { ink }
            });
        }
        self.design.finish(&mut block, false, CAPTION_SIZE);

        block
    }
}

pub(crate) fn hide_letters(block: &mut Block, title: &Title, pose: TextPose) {
    if pose.letters_percent >= 100 && pose.words_percent >= 100 {
        return;
    }
    let text = title_text(title);
    let share = |count: usize, percent: u32| (count * percent as usize).div_ceil(100);

    let letters = share(text.chars().count(), pose.letters_percent);
    let typed = text
        .char_indices()
        .nth(letters)
        .map_or(text.len(), |(index, _)| index);
    let words = share(text.split_whitespace().count(), pose.words_percent);
    let shown = typed.min(word_bytes(&text, words));

    let mut there = block.cells.iter().map(|cell| cell.bytes.start < shown);
    block.glyphs.retain(|_| there.next().unwrap_or(true));
}

pub(crate) fn title_text(title: &Title) -> String {
    let design = Design::new(title.style.base_look(), &title.look, 1.0);

    design.cased(title.text.trim().chars().take(MAX_TEXT_CHARS).collect())
}

/// `max_height` keeps a long title inside the frame: lines below it are dropped.
pub(crate) fn title_block(fonts: &mut Fonts, title: &Title, max_height: f32) -> Block {
    let percent = title
        .scale_percent
        .clamp(MIN_TITLE_SCALE_PERCENT, MAX_TITLE_SCALE_PERCENT);
    let design = Design::new(title.style.base_look(), &title.look, percent as f32 / 100.0);
    let text = title_text(title);

    let padding = design.padding(TITLE_PLATE_PADDING);
    let width = TEXT_WIDTH - 2.0 * padding;
    let ink = design.ink();
    let mut shape = |text: &str, (size, line_height): (f32, f32)| {
        fonts.shape(text, design.font(size, line_height), width)
    };
    let (size, line_height) = match title.style {
        TitleStyle::Large => (32.0, 34.0),
        TitleStyle::Plate => (13.0, 22.0),
        TitleStyle::Spaced => (12.0, 18.0),
        TitleStyle::Outline => (18.0, 22.0),
        TitleStyle::Step => (16.0, 20.0),
        TitleStyle::Underline => (14.0, 18.0),
    };

    let parts = match text.split_once('\n') {
        Some((label, name)) if title.style == TitleStyle::Step => {
            let muted = if design.has_own_color {
                ink
            } else {
                Ink {
                    color: STEP_LABEL,
                    gradient: None,
                }
            };
            vec![
                (muted, 0, shape(label, STEP_LABEL_FONT)),
                (ink, label.len() + 1, shape(name, (size, line_height))),
            ]
        }
        _ => vec![(ink, 0, shape(&text, (size, line_height)))],
    };

    let widest_part = parts
        .iter()
        .map(|(_, _, lines)| widest(lines))
        .fold(0.0, f32::max);
    let mut block = Block {
        width: widest_part + 2.0 * padding,
        ..Block::default()
    };

    for (ink, from, lines) in &parts {
        for line in lines {
            if block.height + line.height > max_height {
                break;
            }
            block.add_line(line, &design, padding, *from, |_| *ink);
        }
    }
    design.finish(&mut block, title.style == TitleStyle::Outline, size);

    if title.style == TitleStyle::Underline {
        let width = UNDERLINE_WIDTH * design.grown;
        block.width = block.width.max(width);
        let area = Area {
            x: (block.width - width) / 2.0,
            y: block.height + UNDERLINE_GAP * design.grown,
            width,
            height: UNDERLINE_HEIGHT * design.grown,
            radius: 0.0,
        };
        block.bars.push((area, ink.color));
        block.height += (UNDERLINE_GAP + UNDERLINE_HEIGHT) * design.grown;
    }

    block
}

fn widest(lines: &[Line]) -> f32 {
    lines.iter().map(|line| line.width).fold(0.0, f32::max)
}

impl Block {
    fn add_line(
        &mut self,
        line: &Line,
        design: &Design,
        padding: f32,
        from: usize,
        ink: impl Fn(usize) -> Ink,
    ) {
        let left = match design.look.alignment {
            Some(Alignment::Left) => padding,
            Some(Alignment::Right) => self.width - padding - line.width,
            _ => (self.width - line.width) / 2.0,
        };
        let x = left - line.left;
        let baseline = self.height + line.baseline;

        let glyphs = line.glyphs.iter().map(|glyph| Glyph {
            ink: ink(glyph.start),
            glyph: glyph.clone(),
            x,
            baseline,
        });
        self.glyphs.extend(glyphs);
        self.cells.extend(line.glyphs.iter().map(|glyph| Cell {
            bytes: from + glyph.start..from + glyph.end,
            area: Area {
                x: x + glyph.x,
                y: self.height,
                width: glyph.w,
                height: line.height,
                radius: 0.0,
            },
        }));

        if design.look.is_underlined == Some(true)
            && let Some(first) = line.glyphs.first()
        {
            let area = Area {
                x: left,
                y: baseline + first.font_size * UNDERLINE_OFFSET,
                width: line.width,
                height: (first.font_size * UNDERLINE_THICKNESS).max(1.0),
                radius: 0.0,
            };
            self.bars.push((area, ink(first.start).color));
        }
        self.height += line.height;
    }
}
