use std::sync::LazyLock;
use std::thread;

use cosmic_text::SwashContent;
use editor_core::Rgb;

use crate::text::{Area, Block, Fonts, Glow, Outline, Shadow};

const SHADOW_NEAR_OFFSET: f32 = 1.0;
const SHADOW_NEAR_SIGMA: f32 = 1.0;
const SHADOW_NEAR_OPACITY: f32 = 0.7;
const SHADOW_FAR_SIGMA: f32 = 6.0;
const SHADOW_FAR_OPACITY: f32 = 0.55;
/// The wide shadow is so soft that it is blurred at a fraction of the resolution.
const SHADOW_FAR_SHRINK: usize = 4;
const SHADOW_REACH: f32 = 2.5 * SHADOW_FAR_SIGMA;
const GLOW_SIGMA: f32 = 4.0;
const GLOW_REACH: f32 = 2.5 * GLOW_SIGMA;
/// A blurred letter is faint: this brings the light at full strength back to solid.
const GLOW_GAIN: f32 = 3.5;
/// The part of the size from the baseline to the top of a capital letter.
const CAP_HEIGHT: f32 = 0.75;
const DISPLAY_GAMMA: f32 = 2.2;
const BOX_PASSES: usize = 3;
const TABLE_SIZE: usize = 4096;
const CACHED_GLYPHS: usize = 4096;
/// Fewer pixels than this are not worth a thread of their own.
const BAND_PIXELS: usize = 16 * 1024;
const MAX_THREADS: usize = 8;

static THREADS: LazyLock<usize> = LazyLock::new(|| {
    thread::available_parallelism().map_or(1, |count| count.get().min(MAX_THREADS))
});
static LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|channel| linear_channel(channel as u8)));

/// An image of one piece of text: premultiplied linear color, stored with the sRGB curve.
pub(crate) struct Raster {
    pub width: u32,
    pub height: u32,
    /// The room around the text box for shadows and outlines.
    pub padding: u32,
    pub rgba: Vec<u8>,
}

impl Raster {
    /// The pixels are premultiplied, so fading is one factor for all four channels.
    pub(crate) fn fade(&mut self, opacity_percent: u32) {
        if opacity_percent >= 100 {
            return;
        }
        for channel in &mut self.rgba {
            *channel = (u32::from(*channel) * opacity_percent / 100) as u8;
        }
    }

    pub(crate) fn blur(&mut self, radius: usize) {
        if radius == 0 {
            return;
        }
        let (width, height) = (self.width as usize, self.height as usize);
        let mut line = vec![0; width.max(height) * 4];
        for _ in 0..2 {
            for row in 0..height {
                smooth(
                    &mut self.rgba,
                    &mut line,
                    (row * width * 4, 4),
                    width,
                    radius,
                );
            }
            for column in 0..width {
                smooth(
                    &mut self.rgba,
                    &mut line,
                    (column * 4, width * 4),
                    height,
                    radius,
                );
            }
        }
    }
}

fn smooth(
    rgba: &mut [u8],
    line: &mut [u8],
    (start, step): (usize, usize),
    length: usize,
    radius: usize,
) {
    for index in 0..length {
        line[index * 4..index * 4 + 4].copy_from_slice(&rgba[start + index * step..][..4]);
    }
    let window = (2 * radius + 1) as u32;
    let mut sum = [0_u32; 4];
    for index in 0..radius.min(length) {
        for channel in 0..4 {
            sum[channel] += u32::from(line[index * 4 + channel]);
        }
    }
    for index in 0..length {
        for channel in 0..4 {
            if index + radius < length {
                sum[channel] += u32::from(line[(index + radius) * 4 + channel]);
            }
            rgba[start + index * step + channel] = (sum[channel] / window) as u8;
            if index >= radius {
                sum[channel] -= u32::from(line[(index - radius) * 4 + channel]);
            }
        }
    }
}

pub(crate) struct Painter {
    /// Premultiplied linear color of letters, plate and bars.
    shape: Vec<[f32; 4]>,
    coverage: Vec<f32>,
    near: Vec<f32>,
    far: Vec<f32>,
    soft: Vec<f32>,
    scratch: Vec<f32>,
    srgb: Vec<u8>,
    /// Browsers blend black over the picture in gamma space; this gives the same result in linear.
    black_alpha: Vec<f32>,
}

impl Painter {
    pub(crate) fn new() -> Self {
        let steps = || (0..TABLE_SIZE).map(|step| step as f32 / (TABLE_SIZE - 1) as f32);
        let srgb = |linear: f32| {
            let encoded = if linear <= 0.003_130_8 {
                linear * 12.92
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (encoded * 255.0).round() as u8
        };

        Self {
            shape: Vec::new(),
            coverage: Vec::new(),
            near: Vec::new(),
            far: Vec::new(),
            soft: Vec::new(),
            scratch: Vec::new(),
            srgb: steps().map(srgb).collect(),
            black_alpha: steps()
                .map(|a| 1.0 - (1.0 - a).powf(DISPLAY_GAMMA))
                .collect(),
        }
    }

    /// `zoom` is pixels per reference unit. The image is never larger than `max_side`.
    pub(crate) fn paint(
        &mut self,
        fonts: &mut Fonts,
        block: &Block,
        zoom: f32,
        max_side: u32,
    ) -> Raster {
        let outline = block.outline.map_or(0.0, |outline| outline.radius);
        let shadow = block.shadow.map_or(0.0, |_| SHADOW_REACH);
        let glow = block.glow.map_or(0.0, |glow| GLOW_REACH * glow.spread);
        let reach = outline.max(shadow).max(glow).max(block.overhang);
        // Every new size adds glyphs and the cache never drops one by itself.
        if fonts.swash.image_cache.len() > CACHED_GLYPHS {
            fonts.swash.image_cache.clear();
        }

        let padding = (reach * zoom).ceil() as u32 + 2;
        let side = |length: f32| ((length * zoom).ceil() as u32 + 2 * padding).min(max_side);
        let size = Size {
            width: side(block.width) as usize,
            height: side(block.height) as usize,
        };

        self.shape.clear();
        self.shape.resize(size.width * size.height, [0.0; 4]);

        let place = |area: &Area| Area {
            x: area.x * zoom + padding as f32,
            y: area.y * zoom + padding as f32,
            width: area.width * zoom,
            height: area.height * zoom,
            radius: area.radius * zoom,
        };
        for (area, color, opacity) in &block.marks {
            let color = linear_color(*color);
            let opacity = *opacity as f32 / 100.0;
            fill(&mut self.shape, size, place(area), color, opacity);
        }
        let has_color = self.draw_glyphs(fonts, block, zoom, padding, size, false);
        for (area, color) in &block.bars {
            fill(
                &mut self.shape,
                size,
                place(area),
                linear_color(*color),
                1.0,
            );
        }

        if let Some(outline) = block.outline {
            self.add_outline(size, outline, outline.radius * zoom);
            if outline.is_hollow && has_color {
                self.draw_glyphs(fonts, block, zoom, padding, size, true);
            }
        }
        if block.glow.is_some() || block.shadow.is_some() {
            self.coverage.clear();
            self.coverage
                .extend(self.shape.iter().map(|pixel| pixel[3]));
            self.shrink(size);
        }
        // The nearer layer goes first, because each one is laid under what is already there.
        if let Some(glow) = block.glow {
            self.add_glow(size, glow, zoom);
        }
        if let Some(shadow) = block.shadow {
            self.add_shadow(size, shadow, zoom);
        }
        if let Some(plate) = &block.plate {
            let opacity = plate.opacity as f32 / 100.0;
            let color = linear_color(plate.color);
            fill(&mut self.shape, size, place(&plate.area), color, opacity);
        }

        Raster {
            width: size.width as u32,
            height: size.height as u32,
            padding,
            rgba: self.encode(size.width),
        }
    }

    fn draw_glyphs(
        &mut self,
        fonts: &mut Fonts,
        block: &Block,
        zoom: f32,
        padding: u32,
        size: Size,
        only_color: bool,
    ) -> bool {
        let mut has_color = false;
        for glyph in &block.glyphs {
            let offset = (
                glyph.x * zoom + padding as f32,
                glyph.baseline * zoom + padding as f32,
            );
            let physical = glyph.glyph.physical(offset, zoom);
            let image = fonts.swash.get_image(&mut fonts.system, physical.cache_key);
            let Some(image) = image else { continue };
            let left = physical.x + image.placement.left;
            let top = physical.y - image.placement.top;
            let width = image.placement.width.max(1) as usize;
            if image.content == SwashContent::Color {
                has_color = true;
                let linear = &*LINEAR;
                let (pixels, _) = image.data.as_chunks::<4>();
                for (row, pixels) in pixels.chunks_exact(width).enumerate() {
                    for (column, &[red, green, blue, alpha]) in pixels.iter().enumerate() {
                        let x = left + column as i32;
                        let y = top + row as i32;
                        if alpha == 0 || !size.contains(x, y) {
                            continue;
                        }
                        over(
                            &mut self.shape[y as usize * size.width + x as usize],
                            [red, green, blue].map(|channel| linear[channel as usize]),
                            f32::from(alpha) / 255.0,
                        );
                    }
                }
                continue;
            }
            if only_color || image.content != SwashContent::Mask {
                continue;
            }

            let top_color = linear_color(glyph.ink.color);
            let bottom_color = glyph.ink.gradient.map_or(top_color, linear_color);
            let is_black = glyph.ink.color == 0 && glyph.ink.gradient.is_none();
            let cap_height = glyph.glyph.font_size * zoom * CAP_HEIGHT;
            let cap_top = offset.1 - cap_height;

            for (row, coverages) in image.data.chunks_exact(width).enumerate() {
                for (column, coverage) in coverages.iter().enumerate() {
                    let x = left + column as i32;
                    let y = top + row as i32;
                    if *coverage == 0 || !size.contains(x, y) {
                        continue;
                    }

                    let mut alpha = f32::from(*coverage) / 255.0;
                    if is_black {
                        alpha = lookup(&self.black_alpha, alpha);
                    }
                    let down = ((y as f32 - cap_top) / cap_height).clamp(0.0, 1.0);
                    let color = std::array::from_fn(|channel| {
                        top_color[channel] + (bottom_color[channel] - top_color[channel]) * down
                    });
                    over(
                        &mut self.shape[y as usize * size.width + x as usize],
                        color,
                        alpha,
                    );
                }
            }
        }
        has_color
    }

    fn add_outline(&mut self, size: Size, outline: Outline, radius: f32) {
        self.coverage.clear();
        self.coverage
            .extend(self.shape.iter().map(|pixel| pixel[3]));
        dilate(&self.coverage, &mut self.scratch, size, radius);

        let color = linear_color(outline.color);
        let (grown, letters, black_alpha) = (&self.scratch, &self.coverage, &self.black_alpha);
        in_bands(&mut self.shape, size.width, |first, pixels| {
            let start = first * size.width;
            if outline.is_hollow {
                let under_letters = grown[start..].iter().zip(&letters[start..]);
                for (pixel, (grown, letter)) in pixels.iter_mut().zip(under_letters) {
                    let ring = (grown - letter).max(0.0);
                    *pixel = [color[0] * ring, color[1] * ring, color[2] * ring, ring];
                }
            } else {
                for (pixel, grown) in pixels.iter_mut().zip(&grown[start..]) {
                    let alpha = if outline.color == 0 {
                        lookup(black_alpha, *grown)
                    } else {
                        *grown
                    };
                    under(pixel, color, alpha);
                }
            }
        });
    }

    /// The two text shadows of the design: a tight one a step down and a wide soft one.
    fn add_shadow(&mut self, size: Size, shadow: Shadow, zoom: f32) {
        let offset = (SHADOW_NEAR_OFFSET * zoom).round() as usize;

        self.near.clear();
        self.near.resize(offset.min(size.height) * size.width, 0.0);
        self.near.extend_from_slice(&self.coverage);
        self.near.truncate(self.shape.len());
        blur(
            &mut self.near,
            &mut self.scratch,
            size,
            SHADOW_NEAR_SIGMA * zoom,
        );
        let small = self.blur_small(size, SHADOW_FAR_SIGMA * zoom);

        let color = linear_color(shadow.color);
        let near_opacity = (SHADOW_NEAR_OPACITY * shadow.strength).min(1.0);
        let far_opacity = (SHADOW_FAR_OPACITY * shadow.strength).min(1.0);
        let (soft, near, black_alpha) = (&self.soft, &self.near, &self.black_alpha);
        in_bands(&mut self.shape, size.width, |first, pixels| {
            enlarge(soft, small, size.width, first, pixels, |y, row, far| {
                let near = &near[y * size.width..][..size.width];
                for ((pixel, near), far) in row.iter_mut().zip(near).zip(far) {
                    let clear = (1.0 - near * near_opacity) * (1.0 - far * far_opacity);
                    let alpha = if shadow.color == 0 {
                        lookup(black_alpha, 1.0 - clear)
                    } else {
                        1.0 - clear
                    };
                    under(pixel, color, alpha);
                }
            });
        });
    }

    fn add_glow(&mut self, size: Size, glow: Glow, zoom: f32) {
        let small = self.blur_small(size, GLOW_SIGMA * glow.spread * zoom);

        let color = linear_color(glow.color);
        let gain = GLOW_GAIN * glow.strength;
        let soft = &self.soft;
        in_bands(&mut self.shape, size.width, |first, pixels| {
            enlarge(soft, small, size.width, first, pixels, |_, row, light| {
                for (pixel, light) in row.iter_mut().zip(light) {
                    under(pixel, color, (light * gain).min(1.0));
                }
            });
        });
    }

    /// The coverage at a fraction of the resolution, which is enough for a soft edge and much
    /// cheaper.
    fn shrink(&mut self, size: Size) {
        let width = size.width.div_ceil(SHADOW_FAR_SHRINK);
        let part = 1.0 / (SHADOW_FAR_SHRINK * SHADOW_FAR_SHRINK) as f32;
        self.far.clear();
        self.far
            .resize(width * size.height.div_ceil(SHADOW_FAR_SHRINK), 0.0);
        for (y, row) in self.coverage.chunks_exact(size.width).enumerate() {
            let target = &mut self.far[y / SHADOW_FAR_SHRINK * width..][..width];
            for (target, run) in target.iter_mut().zip(row.chunks(SHADOW_FAR_SHRINK)) {
                *target += run.iter().sum::<f32>() * part;
            }
        }
    }

    /// Blurs the small coverage into `soft`.
    fn blur_small(&mut self, size: Size, sigma: f32) -> Size {
        let small = Size {
            width: size.width.div_ceil(SHADOW_FAR_SHRINK),
            height: size.height.div_ceil(SHADOW_FAR_SHRINK),
        };
        self.soft.clear();
        self.soft.extend_from_slice(&self.far);
        let sigma = sigma / SHADOW_FAR_SHRINK as f32;
        blur(&mut self.soft, &mut self.scratch, small, sigma);

        small
    }

    fn encode(&self, width: usize) -> Vec<u8> {
        let index = |value: f32| (value.clamp(0.0, 1.0) * (TABLE_SIZE - 1) as f32) as usize;

        let mut rgba = vec![0; self.shape.len() * 4];
        let (pixels, _) = rgba.as_chunks_mut::<4>();
        in_bands(pixels, width, |first, pixels| {
            for (&[red, green, blue, alpha], bytes) in
                self.shape[first * width..].iter().zip(pixels)
            {
                // Most of the image is empty.
                if alpha > 0.0 {
                    *bytes = [
                        self.srgb[index(red)],
                        self.srgb[index(green)],
                        self.srgb[index(blue)],
                        (alpha.min(1.0) * 255.0).round() as u8,
                    ];
                }
            }
        });
        rgba
    }
}

/// Runs `work` on bands of whole rows, each on its own thread when the picture is worth it.
/// A band gets the index of its first row.
fn in_bands<T: Send>(values: &mut [T], width: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let bands = (values.len() / BAND_PIXELS).clamp(1, *THREADS);
    let band_rows = (values.len() / width).div_ceil(bands).max(1);
    let mut chunks = values.chunks_mut(band_rows * width);
    let own = chunks.next();

    thread::scope(|scope| {
        for (band, chunk) in (1..).zip(chunks) {
            let work = &work;
            scope.spawn(move || work(band * band_rows, chunk));
        }
        if let Some(chunk) = own {
            work(0, chunk);
        }
    });
}

#[derive(Clone, Copy)]
struct Size {
    width: usize,
    height: usize,
}

impl Size {
    fn contains(self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height
    }
}

/// The two shrunk samples around a full size pixel and how far it is between them.
fn neighbors(index: usize, count: usize) -> (usize, usize, f32) {
    let at = ((index as f32 + 0.5) / SHADOW_FAR_SHRINK as f32 - 0.5).max(0.0);
    let first = (at as usize).min(count - 1);

    (first, (first + 1).min(count - 1), at - first as f32)
}

/// Reads a shrunk picture back at full size, one row of the band at a time.
fn enlarge<T>(
    values: &[f32],
    small: Size,
    width: usize,
    first: usize,
    band: &mut [T],
    mut paint: impl FnMut(usize, &mut [T], &[f32]),
) {
    let columns: Vec<_> = (0..width).map(|x| neighbors(x, small.width)).collect();
    let mut between = vec![0.0; small.width];
    let mut full = vec![0.0; width];
    let row = |index: usize| &values[index * small.width..][..small.width];

    for (y, out) in (first..).zip(band.chunks_exact_mut(width)) {
        let (top, bottom, down) = neighbors(y, small.height);
        for ((value, above), below) in between.iter_mut().zip(row(top)).zip(row(bottom)) {
            *value = above + (below - above) * down;
        }
        for (value, &(left, right, across)) in full.iter_mut().zip(&columns) {
            *value = between[left] + (between[right] - between[left]) * across;
        }
        paint(y, out, &full);
    }
}

fn linear_color(color: Rgb) -> [f32; 3] {
    let [_, red, green, blue] = color.to_be_bytes();

    [red, green, blue].map(linear_channel)
}

fn linear_channel(channel: u8) -> f32 {
    let encoded = f32::from(channel) / 255.0;
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / (1.0 + 0.055)).powf(2.4)
    }
}

fn lookup(table: &[f32], value: f32) -> f32 {
    table[(value.clamp(0.0, 1.0) * (TABLE_SIZE - 1) as f32) as usize]
}

fn over(pixel: &mut [f32; 4], color: [f32; 3], alpha: f32) {
    let under = 1.0 - alpha;
    for (channel, value) in pixel.iter_mut().zip(color) {
        *channel = value * alpha + *channel * under;
    }
    pixel[3] = alpha + pixel[3] * under;
}

/// Lays `color` under what the pixel already shows.
fn under(pixel: &mut [f32; 4], color: [f32; 3], alpha: f32) {
    let room = alpha * (1.0 - pixel[3]);
    for (channel, value) in pixel.iter_mut().zip(color) {
        *channel += value * room;
    }
    pixel[3] += room;
}

/// A box with rounded corners, under what is already drawn.
fn fill(pixels: &mut [[f32; 4]], size: Size, area: Area, color: [f32; 3], opacity: f32) {
    let right = area.x + area.width;
    let bottom = area.y + area.height;

    for y in area.y.max(0.0) as usize..(bottom.ceil() as usize).min(size.height) {
        for x in area.x.max(0.0) as usize..(right.ceil() as usize).min(size.width) {
            let (center_x, center_y) = (x as f32 + 0.5, y as f32 + 0.5);
            let from_x = (area.x + area.radius - center_x).max(center_x - right + area.radius);
            let from_y = (area.y + area.radius - center_y).max(center_y - bottom + area.radius);
            let outside = from_x.max(0.0).hypot(from_y.max(0.0)) + from_x.max(from_y).min(0.0);
            let coverage = (0.5 - (outside - area.radius)).clamp(0.0, 1.0);

            under(&mut pixels[y * size.width + x], color, coverage * opacity);
        }
    }
}

/// Grows every edge by `radius`. Only edge pixels are spread, so the cost follows the outline
/// length, not the area.
fn dilate(source: &[f32], grown: &mut Vec<f32>, size: Size, radius: f32) {
    // One run of weights for every row of the disc: a run is spread much faster than points.
    let reach = radius.ceil() as i32;
    let disc: Vec<(i32, i32, Vec<f32>)> = (-reach..=reach)
        .filter_map(|dy| {
            let weight = |dx: i32| (radius + 0.5 - (dx as f32).hypot(dy as f32)).clamp(0.0, 1.0);
            let half = (0..=reach).rev().find(|dx| weight(*dx) > 0.0)?;
            Some((dy, half, (-half..=half).map(weight).collect()))
        })
        .collect();

    grown.clear();
    grown.extend_from_slice(source);

    in_bands(grown, size.width, |first, band| {
        let end = first + band.len() / size.width;
        // Edges just outside the band reach into it.
        let rows = first.saturating_sub(reach as usize)..(end + reach as usize).min(size.height);
        for index in rows.start * size.width..rows.end * size.width {
            let alpha = source[index];
            if alpha <= 0.0 {
                continue;
            }
            let x = (index % size.width) as i32;
            let y = (index / size.width) as i32;
            let is_edge = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dy)| {
                !size.contains(x + dx, y + dy)
                    || source[(y + dy) as usize * size.width + (x + dx) as usize] < 1.0
            });
            if !is_edge {
                continue;
            }

            for (dy, half, weights) in &disc {
                let row = y + dy;
                if row < first as i32 || row >= end as i32 {
                    continue;
                }
                let from = (x - half).max(0);
                let to = (x + half + 1).min(size.width as i32);
                let start = (row as usize - first) * size.width;
                let targets = &mut band[start + from as usize..start + to as usize];
                for (target, weight) in targets
                    .iter_mut()
                    .zip(&weights[(from - x + half) as usize..])
                {
                    *target = target.max(alpha * weight);
                }
            }
        }
    });
}

/// A Gaussian blur made of box blurs, so the cost does not grow with the radius.
fn blur(values: &mut [f32], scratch: &mut Vec<f32>, size: Size, sigma: f32) {
    let radius = (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round() as usize;
    if radius == 0 {
        return;
    }

    scratch.clear();
    scratch.resize(values.len(), 0.0);
    // Box passes commute, so every row can be done with all of its own at once.
    in_bands(values, size.width, |_, band| {
        let mut out = vec![0.0; size.width];
        for row in band.chunks_exact_mut(size.width) {
            for _ in 0..BOX_PASSES {
                box_line(row, &mut out, radius);
                row.copy_from_slice(&out);
            }
        }
    });
    for _ in 0..BOX_PASSES {
        scratch.copy_from_slice(values);
        in_bands(values, size.width, |first, band| {
            box_columns(scratch, band, first, size, radius);
        });
    }
}

fn box_line(values: &[f32], out: &mut [f32], radius: usize) {
    let weight = 1.0 / (2 * radius + 1) as f32;
    let mut sum: f32 = values.iter().take(radius).sum();

    for (index, target) in out.iter_mut().enumerate() {
        sum += values.get(index + radius).copied().unwrap_or(0.0);
        if index > radius {
            sum -= values[index - radius - 1];
        }
        *target = sum * weight;
    }
}

/// The same down the columns, a row at a time to stay in the processor cache.
fn box_columns(values: &[f32], out: &mut [f32], first: usize, size: Size, radius: usize) {
    let weight = 1.0 / (2 * radius + 1) as f32;
    let row = |index: usize| &values[index * size.width..(index + 1) * size.width];
    let mut sums = vec![0.0; size.width];
    let add = |sums: &mut [f32], row: &[f32], sign: f32| {
        for (sum, value) in sums.iter_mut().zip(row) {
            *sum += sign * value;
        }
    };

    for index in first.saturating_sub(radius + 1)..(first + radius).min(size.height) {
        add(&mut sums, row(index), 1.0);
    }
    for (index, target) in (first..).zip(out.chunks_exact_mut(size.width)) {
        if index + radius < size.height {
            add(&mut sums, row(index + radius), 1.0);
        }
        if index > radius {
            add(&mut sums, row(index - radius - 1), -1.0);
        }
        for (value, sum) in target.iter_mut().zip(&sums) {
            *value = sum * weight;
        }
    }
}
