mod gpu;
mod green_screen;
mod layer;
mod look;
mod picture;
mod raster;
mod recent;
mod scene;
mod sticker;
mod text;

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, ensure};
use editor_core::{
    CaptionStyle, Clip, ColorAdjustment, Effect, Filter, FrameRate, GreenScreen,
    MAX_ACTIVE_EFFECT_LAYERS, Mask, Overlay, PixelLayout, Placement, Pose, ProgressBar, Rgb,
    TextLook, TextPose, Title, TransitionKind, VideoFrame,
};

pub use crate::gpu::MAX_SHOWN_OVERLAYS;
pub use crate::green_screen::{ScreenColor, screen_color};
pub use crate::scene::{
    ClipFrame, ClipSurround, OverlayFrame, SceneFrames, caption_layer, clip_ticks, frame_scene,
    needs_surround, overlay_ticks, shown_clip, shown_overlays,
};
pub use crate::text::FONTS as FONT_FILES;
pub use sticker::{sticker_frame, sticker_sample};

use crate::gpu::{Gpu, MAX_SIDE, MAX_TEXTS, Placed, TextKey, TextKind};
use crate::layer::Spot;
use crate::raster::{Painter, Raster};
use crate::recent::Recent;
use crate::text::{
    CAPTION_BOTTOM_MARGIN, CaptionLines, CaptionSetting, Fonts, REFERENCE_SHORT_SIDE,
};

const CACHED_CAPTIONS: usize = 16;
const CENTER_UNITS: f32 = 1000.0;
const HALF_PIXEL: f32 = 0.5;

pub struct FrameScene<'a> {
    /// `None` draws black.
    pub picture: Option<Picture<'a>>,
    /// The next clip, while a transition to it runs.
    pub incoming: Option<Incoming<'a>>,
    /// Moves grain, tape noise and glitches. The same time gives the same picture.
    pub seconds: f32,
    /// Drawn over the clips and under the texts; a later one is on top.
    pub overlays: Vec<OverlayPicture<'a>>,
    pub caption: Option<CaptionLayer<'a>>,
    pub titles: Vec<(&'a Title, TextPose)>,
    pub progress_bar: Option<(ProgressBar, u32)>,
    pub effect_layers: Vec<LayerLook>,
}

/// What one effect layer does to the picture under the texts: color, filter, then effect.
#[derive(Clone, Copy, Default)]
pub struct LayerLook {
    pub color: ColorAdjustment,
    pub filter: Option<Filter>,
    pub effect: Option<Effect>,
}

impl LayerLook {
    pub(crate) fn has_grade(&self) -> bool {
        self.color != ColorAdjustment::default()
            || self
                .filter
                .is_some_and(|filter| filter.strength_percent > 0)
    }
}

pub struct Picture<'a> {
    pub frame: &'a VideoFrame,
    pub color: ColorAdjustment,
    pub filter: Option<Filter>,
    pub effect: Option<Effect>,
    /// `None` fills the frame and crops the center.
    pub layout: Option<ClipLayout<'a>>,
}

/// A clip that is moved, shaped or has its screen removed.
pub struct ClipLayout<'a> {
    pub placement: Placement,
    /// Where the clip is in this frame.
    pub pose: Pose,
    pub green_screen: Option<GreenScreen>,
    pub screen: ScreenColor,
    /// What a cut-out keeps of this frame.
    pub mask: Option<&'a Mask>,
    pub backdrop: Backdrop<'a>,
}

/// What shows where the clip does not.
pub enum Backdrop<'a> {
    Black,
    /// The clip itself, filling the frame and blurred.
    Blur,
    Color(Rgb),
    Image(&'a VideoFrame),
}

pub struct OverlayPicture<'a> {
    pub overlay: &'a Overlay,
    /// Where the overlay is in this frame.
    pub pose: Pose,
    pub frame: &'a VideoFrame,
    /// What the green screen removal of the overlay takes out.
    pub screen: ScreenColor,
    pub mask: Option<&'a Mask>,
}

/// The box of an overlay on the output at its start, for a source of this upright size, before it
/// is turned.
pub fn overlay_bounds(
    overlay: &Overlay,
    (source_width, source_height): (u32, u32),
    width: u32,
    height: u32,
) -> Bounds {
    let source = (source_width.max(1) as f32, source_height.max(1) as f32);
    let spot = overlay_spot(&overlay.pose_at(0), source, width, height);
    let placement = overlay.placement.unwrap_or_default();
    let (box_width, box_height) = (source.0 * spot.zoom, source.1 * spot.zoom);
    let (middle, half_size) = layer::cropped(&placement, box_width, box_height);

    Bounds {
        x: (spot.center.0 + middle[0] - half_size[0]).round() as i32,
        y: (spot.center.1 + middle[1] - half_size[1]).round() as i32,
        width: (half_size[0] * 2.0).round() as u32,
        height: (half_size[1] * 2.0).round() as u32,
    }
}

/// The corners of an overlay on the output as it is drawn `frames_in` after its start, cropped and
/// turned: from the top left of the picture, clockwise.
pub fn overlay_corners(
    overlay: &Overlay,
    frames_in: i64,
    (source_width, source_height): (u32, u32),
    width: u32,
    height: u32,
) -> [(f32, f32); 4] {
    let source = (source_width.max(1) as f32, source_height.max(1) as f32);
    let pose = overlay.pose_at(frames_in);
    let spot = overlay_spot(&pose, source, width, height);
    let placement = overlay.placement.unwrap_or_default();

    layer::corners(&spot, &placement, pose.rotation_degrees)
}

pub fn clip_corners(
    clip: &Clip,
    placement: &Placement,
    frames_in: i64,
    frame_rate: FrameRate,
    (source_width, source_height): (u32, u32),
    width: u32,
    height: u32,
) -> [(f32, f32); 4] {
    let source = (source_width.max(1) as f32, source_height.max(1) as f32);
    let pose = clip.pose_at(frames_in, frame_rate);
    let spot = clip_spot(
        &pose,
        &clip.placement.unwrap_or_default(),
        source,
        width,
        height,
    );

    layer::corners(&spot, placement, pose.rotation_degrees)
}

/// Whether the picture of a clip leaves no part of the output open, at its start and at each of
/// its keyframes.
pub fn clip_covers(
    clip: &Clip,
    frame_rate: FrameRate,
    (source_width, source_height): (u32, u32),
    width: u32,
    height: u32,
) -> bool {
    let source = (source_width.max(1) as f32, source_height.max(1) as f32);
    let placement = clip.placement.unwrap_or_default();
    if clip.green_screen.is_some() || clip.is_cut_out || placement.corner_percent > 0 {
        return false;
    }

    let mut times = clip.keyframes.iter().map(|keyframe| keyframe.at).chain([0]);
    let output = [
        (0.0, 0.0),
        (width as f32, 0.0),
        (width as f32, height as f32),
        (0.0, height as f32),
    ];
    times.all(|at| {
        let pose = clip.pose_at(at, frame_rate);
        let spot = clip_spot(&pose, &placement, source, width, height);
        let picture = layer::corners(&spot, &placement, pose.rotation_degrees);
        // The corners go clockwise on the screen, so inside is to the right of every side.
        pose.opacity_percent >= 100.0
            && (0..4).all(|side| {
                let (from, to) = (picture[side], picture[(side + 1) % 4]);
                let (along_x, along_y) = (to.0 - from.0, to.1 - from.1);
                let length = along_x.hypot(along_y).max(1.0);
                output.iter().all(|corner| {
                    let across = along_x * (corner.1 - from.1) - along_y * (corner.0 - from.0);
                    across / length >= -HALF_PIXEL
                })
            })
    })
}

/// At 100 percent the whole source fits into the output.
fn overlay_spot(pose: &Pose, source: (f32, f32), width: u32, height: u32) -> Spot {
    let fit = (width as f32 / source.0).min(height as f32 / source.1);

    spot(pose, source, fit, width, height)
}

fn clip_spot(
    pose: &Pose,
    placement: &Placement,
    source: (f32, f32),
    width: u32,
    height: u32,
) -> Spot {
    if placement.is_fitted {
        let ([x, y], [half_width, half_height]) = layer::cropped(placement, source.0, source.1);
        let (sin, cos) = pose.rotation_degrees.to_radians().sin_cos();
        let across = 2.0 * (half_width * cos.abs() + half_height * sin.abs());
        let down = 2.0 * (half_width * sin.abs() + half_height * cos.abs());
        let fit = (width as f32 / across).min(height as f32 / down);
        let mut spot = spot(pose, source, fit, width, height);
        spot.center.0 -= (cos * x - sin * y) * spot.zoom;
        spot.center.1 -= (sin * x + cos * y) * spot.zoom;
        return spot;
    }

    let cover = (width as f32 / source.0).max(height as f32 / source.1);

    spot(pose, source, cover, width, height)
}

fn spot(pose: &Pose, source: (f32, f32), full: f32, width: u32, height: u32) -> Spot {
    Spot {
        source,
        center: (
            pose.center_x / CENTER_UNITS * width as f32,
            pose.center_y / CENTER_UNITS * height as f32,
        ),
        zoom: full * pose.scale_percent.max(1.0) / 100.0,
    }
}

/// A title's center, kept inside the frame.
fn thousandths(value: i32, side: u32) -> f32 {
    value.clamp(0, CENTER_UNITS as i32) as f32 / CENTER_UNITS * side as f32
}

pub struct Incoming<'a> {
    pub picture: Picture<'a>,
    pub kind: TransitionKind,
    /// From 0 to 1.
    pub progress: f32,
}

/// The words of a caption with times, at one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaidWords {
    /// How many words are said, the one being said included.
    pub count: usize,
    /// The word being said; the first one before any is. `None` when no word has a frame.
    pub current: Option<usize>,
    /// No word after that one has a frame.
    pub is_last: bool,
}

pub struct CaptionLayer<'a> {
    pub text: &'a str,
    pub style: CaptionStyle,
    /// The changes to the style, of the track and of the phrase.
    pub look: TextLook,
    /// How far into the caption the playhead is.
    pub progress_percent: u32,
    /// `None` when the times of the words are not known.
    pub words_said: Option<SaidWords>,
    /// How much of the word being said has sounded.
    pub word_percent: u32,
    /// The numbers of the key words of `text`.
    pub keys: Vec<usize>,
    pub key_look: TextLook,
    pub words_per_line: Option<u32>,
    /// The center in thousandths of the height; `None` sits above the bottom margin.
    pub center_y: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    /// For the window.
    Bgra8,
    /// SDR export: BT.709, limited range.
    Nv12,
    /// HDR export: BT.2020 HLG, limited range.
    P010Hlg,
}

#[derive(Clone, Debug)]
pub enum RenderedFrame {
    Bgra {
        width: u32,
        height: u32,
        bytes: Vec<u8>,
    },
    Yuv(VideoFrame),
}

/// A box in output pixels. It can reach outside the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct Letter {
    pub bytes: Range<usize>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Measures titles without a GPU, for the selection frame in the editor.
pub struct TitleRuler {
    fonts: Fonts,
}

impl Default for TitleRuler {
    fn default() -> Self {
        Self {
            fonts: Fonts::new(),
        }
    }
}

impl TitleRuler {
    /// The box of a title in the output.
    pub fn bounds(&mut self, title: &Title, width: u32, height: u32) -> Bounds {
        let zoom = zoom(width, height);
        let block = text::title_block(&mut self.fonts, title, height as f32 / zoom);
        let (box_width, box_height) = (block.width * zoom, block.height * zoom);
        let (x, y) = title_corner(title, box_width, box_height, width, height);

        Bounds {
            x,
            y,
            width: box_width.ceil() as u32,
            height: box_height.ceil() as u32,
        }
    }

    pub fn title_letters(&mut self, title: &Title, width: u32, height: u32) -> Vec<Letter> {
        let zoom = zoom(width, height);
        let block = text::title_block(&mut self.fonts, title, height as f32 / zoom);
        let (x, y) = title_corner(
            title,
            block.width * zoom,
            block.height * zoom,
            width,
            height,
        );
        let shown = text::title_text(title);

        letters(&block, &shown, &title.text, (x, y), zoom)
    }

    pub fn caption_letters(
        &mut self,
        caption: &CaptionLayer,
        width: u32,
        height: u32,
    ) -> Vec<Letter> {
        let zoom = zoom(width, height);
        let lines = shaped(&mut self.fonts, caption, width, height);
        let said = said(caption, &lines);
        let block = lines.block(lines.page(said), said, &marks(caption));
        let corner = caption_corner(
            caption.center_y,
            block.width * zoom,
            block.height * zoom,
            width,
            height,
        );

        letters(&block, &lines.text, caption.text, corner, zoom)
    }

    /// Bounds at the first displayed frame of each caption page.
    pub fn caption_pages<'a>(
        &mut self,
        frames: impl IntoIterator<Item = (i64, CaptionLayer<'a>)>,
        width: u32,
        height: u32,
    ) -> Vec<(i64, Bounds)> {
        let mut lines: Option<((&str, Vec<usize>), CaptionLines)> = None;
        let mut previous = None;
        frames
            .into_iter()
            .filter_map(|(at, caption)| {
                let text = shown_text(&caption);
                let set = (text, shown_keys(&caption));
                if lines.as_ref().is_none_or(|(shown, _)| *shown != set) {
                    lines = Some((set, shaped(&mut self.fonts, &caption, width, height)));
                }
                let (_, lines) = lines.as_ref()?;
                let page = lines.page(said(&caption, lines));
                (previous.replace((text, page)) != Some((text, page))).then(|| {
                    let bounds = caption_page_bounds(lines, page, caption.center_y, width, height);
                    (at, bounds)
                })
            })
            .collect()
    }

    /// The box of a caption in the output.
    pub fn caption_bounds(&mut self, caption: &CaptionLayer, width: u32, height: u32) -> Bounds {
        let lines = shaped(&mut self.fonts, caption, width, height);
        let said = said(caption, &lines);
        caption_page_bounds(&lines, lines.page(said), caption.center_y, width, height)
    }
}

fn shaped(fonts: &mut Fonts, caption: &CaptionLayer, width: u32, height: u32) -> CaptionLines {
    text::caption_lines(fonts, &setting(caption, width, height))
}

fn setting(caption: &CaptionLayer, width: u32, height: u32) -> CaptionSetting {
    CaptionSetting {
        text: shown_text(caption).to_owned(),
        style: caption.style,
        look: caption.look.clone(),
        words_per_line: caption.words_per_line,
        is_inset: is_inset(caption, width, height),
        keys: shown_keys(caption),
        key_look: caption.key_look.clone(),
    }
}

/// The key words, counted in the text that is set.
fn shown_keys(caption: &CaptionLayer) -> Vec<usize> {
    if caption.style != CaptionStyle::OneWord {
        return caption.keys.clone();
    }
    let is_key = current_word(caption).is_some_and(|word| caption.keys.contains(&word));
    Vec::from_iter(is_key.then_some(0))
}

/// What of the caption is set in type: all of it, or the one word being said.
fn shown_text<'a>(caption: &CaptionLayer<'a>) -> &'a str {
    if caption.style != CaptionStyle::OneWord {
        return caption.text;
    }
    let word = current_word(caption).and_then(|index| caption.text.split_whitespace().nth(index));
    word.unwrap_or_default()
}

/// The number of the word being said; the first one before any is. `None` when no word has a
/// frame to be said in.
fn current_word(caption: &CaptionLayer) -> Option<usize> {
    let current = match caption.words_said {
        Some(said) => said.current?,
        None => {
            let bytes = text::said_bytes(caption.text, caption.progress_percent);
            let said = caption.text[..bytes].split_whitespace().count();
            said.saturating_sub(1)
        }
    };
    let last = caption.text.split_whitespace().count().saturating_sub(1);

    Some(current.min(last))
}

/// The words set apart from the others: the key words, and without any, in the styles that mark,
/// the one being said.
fn marks(caption: &CaptionLayer) -> Vec<usize> {
    let keys = shown_keys(caption);
    match caption.style {
        _ if !keys.is_empty() => keys,
        CaptionStyle::OneWord => Vec::new(),
        CaptionStyle::Accent | CaptionStyle::Marker => Vec::from_iter(current_word(caption)),
        _ => Vec::new(),
    }
}

fn caption_page_bounds(
    lines: &CaptionLines,
    page: usize,
    center_y: Option<i32>,
    width: u32,
    height: u32,
) -> Bounds {
    let zoom = zoom(width, height);
    let block = lines.block(page, 0, &[]);
    let (box_width, box_height) = (block.width * zoom, block.height * zoom);
    let (x, y) = caption_corner(center_y, box_width, box_height, width, height);

    Bounds {
        x,
        y,
        width: box_width.ceil() as u32,
        height: box_height.ceil() as u32,
    }
}

pub struct Compositor {
    fonts: Fonts,
    painter: Painter,
    captions: Recent<CaptionSetting, Arc<CaptionLines>>,
    /// Empty after a failure, so that the next frame starts on a new device.
    gpu: Option<Gpu>,
}

impl Compositor {
    pub fn new() -> Result<Self> {
        Ok(Self {
            fonts: Fonts::new(),
            painter: Painter::new(),
            captions: Recent::new(CACHED_CAPTIONS),
            gpu: Some(Gpu::new()?),
        })
    }

    /// For the preview, where any effect can come next.
    pub fn new_for_preview() -> Result<Self> {
        let compositor = Self::new()?;
        if let Some(gpu) = &compositor.gpu {
            gpu.build_ahead();
        }

        Ok(compositor)
    }

    /// Makes later frames tell their time on the GPU, for benchmarks.
    pub fn start_timing(&mut self) {
        if let Some(gpu) = &mut self.gpu {
            gpu.start_timing();
        }
    }

    /// `None` before the first timed frame, and on a GPU that cannot time itself.
    pub fn gpu_time(&self) -> Option<Duration> {
        self.gpu.as_ref()?.timer.as_ref()?.last
    }

    pub fn render(
        &mut self,
        scene: &FrameScene,
        width: u32,
        height: u32,
        output: Output,
    ) -> Result<RenderedFrame> {
        validate(scene, width, height)?;

        let mut gpu = match self.gpu.take() {
            Some(gpu) => gpu,
            None => Gpu::new()?,
        };
        let overlays = self.place_text(&mut gpu, scene, width, height);
        let frame = gpu.draw(scene, &overlays, width, height, output)?;
        self.gpu = Some(gpu);

        Ok(frame)
    }

    fn place_text(
        &mut self,
        gpu: &mut Gpu,
        scene: &FrameScene,
        width: u32,
        height: u32,
    ) -> Vec<Placed> {
        let zoom = zoom(width, height);
        let max_height = height as f32 / zoom;
        let (fonts, painter) = (&mut self.fonts, &mut self.painter);
        let mut placed = Vec::new();

        // With no word to show, not even the plate of the text is drawn.
        let caption = scene.caption.as_ref();
        if let Some(caption) = caption.filter(|caption| !shown_text(caption).is_empty()) {
            let style = caption.style;
            let is_inset = is_inset(caption, width, height);
            let lines = self
                .captions
                .get_or_insert_with(setting(caption, width, height), || {
                    Arc::new(shaped(fonts, caption, width, height))
                })
                .clone();
            let said = said(caption, &lines);
            let page = lines.page(said);
            let marks = marks(caption);
            let key = TextKey {
                text: lines.text.clone(),
                look: caption.look.clone(),
                kind: TextKind::Caption {
                    style,
                    page,
                    said_bytes: if matches!(
                        style,
                        CaptionStyle::CurrentWord | CaptionStyle::Typewriter
                    ) {
                        said
                    } else {
                        0
                    },
                },
                zoom_bits: zoom.to_bits(),
                height_bits: u32::from(is_inset),
                marks: marks.clone(),
                key_look: caption.key_look.clone(),
            };

            let image = gpu.text(key, || {
                let block = lines.block(page, said, &marks);
                let raster = painter.paint(fonts, &block, zoom, MAX_SIDE);
                (raster, block.width * zoom, block.height * zoom)
            });
            let (x, y) = caption_corner(
                caption.center_y,
                image.box_width,
                image.box_height,
                width,
                height,
            );
            placed.push(Placed { image, x, y });
        }

        let shown = scene
            .titles
            .iter()
            .filter(|(_, pose)| pose.opacity_percent > 0 && pose.scale_percent > 0);
        let bar = scene.progress_bar.filter(|(_, filled)| *filled > 0);
        for &(title, pose) in shown.take(MAX_TEXTS - placed.len()) {
            let grown = zoom * pose.scale_percent as f32 / 100.0;
            let key = TextKey {
                text: title.text.clone(),
                look: title.look.clone(),
                kind: TextKind::Title {
                    style: title.style,
                    scale_percent: title.scale_percent,
                    pose: TextPose {
                        shift_x: 0,
                        shift_y: 0,
                        ..pose
                    },
                },
                zoom_bits: zoom.to_bits(),
                height_bits: max_height.to_bits(),
                marks: Vec::new(),
                key_look: TextLook::default(),
            };

            let image = gpu.text(key, || {
                let mut block = text::title_block(fonts, title, max_height);
                text::hide_letters(&mut block, title, pose);
                let mut raster = painter.paint(fonts, &block, grown, MAX_SIDE);
                raster.blur((pose.blur as f32 / 10.0 * zoom).round() as usize);
                raster.fade(pose.opacity_percent);
                (raster, block.width * grown, block.height * grown)
            });
            let (x, y) = title_corner(title, image.box_width, image.box_height, width, height);
            let shift = |thousandths: i32, side: u32| {
                (thousandths as f32 / CENTER_UNITS * side as f32).round() as i32
            };
            placed.push(Placed {
                image,
                x: x + shift(pose.shift_x, width),
                y: y + shift(pose.shift_y, height),
            });
        }

        if let Some((bar, filled)) = bar {
            let key = TextKey {
                text: String::new(),
                look: TextLook::default(),
                kind: TextKind::Solid(bar.color),
                zoom_bits: 0,
                height_bits: 0,
                marks: Vec::new(),
                key_look: TextLook::default(),
            };
            let mut image = gpu.text(key, || {
                let [_, red, green, blue] = bar.color.to_be_bytes();
                let raster = Raster {
                    width: 1,
                    height: 1,
                    padding: 0,
                    rgba: vec![red, green, blue, u8::MAX],
                };
                (raster, 1.0, 1.0)
            });
            image.width = filled.min(width);
            let (y, thick) = bar.vertical_bounds(height);
            image.height = thick;
            placed.push(Placed {
                image,
                x: 0,
                y: y as i32,
            });
        }

        placed
    }
}

fn letters(
    block: &text::Block,
    shown: &str,
    stored: &str,
    (left, top): (i32, i32),
    zoom: f32,
) -> Vec<Letter> {
    block
        .cells
        .iter()
        .map(|cell| Letter {
            bytes: text::same_place(shown, stored, cell.bytes.start)
                ..text::same_place(shown, stored, cell.bytes.end),
            x: left as f32 + cell.area.x * zoom,
            y: top as f32 + cell.area.y * zoom,
            width: cell.area.width * zoom,
            height: cell.area.height * zoom,
        })
        .collect()
}

/// Pixels per reference unit, so that text looks the same at any output size.
fn zoom(width: u32, height: u32) -> f32 {
    width.min(height).clamp(1, MAX_SIDE) as f32 / REFERENCE_SHORT_SIDE
}

/// How many bytes of the set caption have been said.
fn said(caption: &CaptionLayer, lines: &CaptionLines) -> usize {
    match (caption.style, caption.words_said) {
        (CaptionStyle::OneWord, _) => lines.text.len(),
        (CaptionStyle::Typewriter, words_said) => text::typed_bytes(
            &lines.text,
            words_said,
            caption.word_percent,
            caption.progress_percent,
        ),
        (_, Some(said)) => text::word_bytes(&lines.text, said.count),
        (_, None) => text::said_bytes(&lines.text, caption.progress_percent),
    }
}

/// Whether a caption placed by hand or by default has to stay clear of the platform's buttons.
fn is_inset(caption: &CaptionLayer, width: u32, height: u32) -> bool {
    caption.center_y.is_some() && height > width
}

/// In the middle of the width.
fn caption_corner(
    center_y: Option<i32>,
    box_width: f32,
    box_height: f32,
    width: u32,
    height: u32,
) -> (i32, i32) {
    let lowest = height as f32 - box_height;
    let top = match center_y {
        Some(center) => {
            (thousandths(center, height) - box_height / 2.0).clamp(0.0, lowest.max(0.0))
        }
        None => lowest - CAPTION_BOTTOM_MARGIN * zoom(width, height),
    };

    (
        ((width as f32 - box_width) / 2.0).round() as i32,
        top.round() as i32,
    )
}

fn title_corner(
    title: &Title,
    box_width: f32,
    box_height: f32,
    width: u32,
    height: u32,
) -> (i32, i32) {
    let center = thousandths;

    (
        (center(title.center_x, width) - box_width / 2.0).round() as i32,
        (center(title.center_y, height) - box_height / 2.0).round() as i32,
    )
}

/// Frames and sizes come from media and project files: check them before they reach the GPU.
fn validate(scene: &FrameScene, width: u32, height: u32) -> Result<()> {
    ensure!(
        scene.effect_layers.len() <= MAX_ACTIVE_EFFECT_LAYERS,
        "too many effect layers"
    );
    ensure!(
        scene.progress_bar.is_none_or(|(bar, _)| bar.is_valid()),
        "invalid progress bar"
    );
    let sides = 1..=MAX_SIDE;
    ensure!(
        sides.contains(&width) && sides.contains(&height),
        "cannot render a {width}x{height} frame"
    );

    let incoming = scene.incoming.as_ref().map(|incoming| &incoming.picture);
    for picture in scene.picture.iter().chain(incoming) {
        ensure!(
            picture.frame.layout != PixelLayout::Rgba,
            "a clip cannot be an RGBA picture"
        );
        validate_picture(picture.frame)?;
        if let Some(ClipLayout {
            backdrop: Backdrop::Image(image),
            ..
        }) = &picture.layout
        {
            validate_picture(image)?;
        }
    }
    for overlay in &scene.overlays {
        validate_picture(overlay.frame)?;
    }

    Ok(())
}

fn validate_picture(frame: &VideoFrame) -> Result<()> {
    let sides = 1..=MAX_SIDE;
    ensure!(
        sides.contains(&frame.width) && sides.contains(&frame.height),
        "cannot read a {}x{} picture",
        frame.width,
        frame.height
    );

    let pixels = frame.width as usize * frame.height as usize;
    let chroma_samples = frame.width.div_ceil(2) as usize * frame.height.div_ceil(2) as usize * 2;
    let (luma, chroma) = match frame.layout {
        PixelLayout::Nv12 => (pixels, chroma_samples),
        PixelLayout::P010 => (pixels * 2, chroma_samples * 2),
        PixelLayout::Rgba => (pixels * 4, 0),
    };
    ensure!(
        frame.luma.len() == luma && frame.chroma.len() == chroma,
        "the picture planes do not match its size"
    );

    Ok(())
}
