use std::fmt::Write as _;

use anyhow::{Context, Result};
use editor_core::{
    ColorInfo, Matrix, Overlay, PixelLayout, Rotation, Sticker, StickerAppearance, StickerKind,
    Transfer, VideoFrame,
};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;

/// The side of the drawing space, which the paths below are in.
const SPACE: f32 = 100.0;
const PERCENT: f32 = 100.0;
const MIN_SIDE: u32 = 16;
const MAX_SIDE: u32 = 2048;
const MARKER_WIDTHS: u32 = 3;

/// The overlay's drawing as its picture in this frame, at the size it has on the output, so it is
/// sharp at any size.
pub fn sticker_frame(
    overlay: &Overlay,
    sticker: Sticker,
    frames_in: i64,
    (width, height): (u32, u32),
) -> Result<VideoFrame> {
    let scale = overlay.pose_at(frames_in).scale_percent / PERCENT;
    let side = (width.min(height) as f32 * scale).round() as u32;
    let side = side.clamp(MIN_SIDE, MAX_SIDE);
    let appeared = if sticker.appearance == StickerAppearance::AtOnce || sticker.appear_frames == 0
    {
        1.0
    } else {
        (frames_in as f32 / sticker.appear_frames as f32).clamp(0.0, 1.0)
    };

    let tree = usvg::Tree::from_str(&svg(sticker, appeared), &usvg::Options::default())
        .context("cannot read a sticker drawing")?;
    let mut pixmap = Pixmap::new(side, side).context("cannot hold a sticker")?;
    let zoom = side as f32 / SPACE;
    resvg::render(
        &tree,
        Transform::from_scale(zoom, zoom),
        &mut pixmap.as_mut(),
    );

    // Premultiplied, as the compositor takes photos with see-through parts.
    Ok(VideoFrame {
        width: side,
        height: side,
        layout: PixelLayout::Rgba,
        color: ColorInfo {
            matrix: Matrix::Bt709,
            transfer: Transfer::Sdr,
            is_full_range: true,
        },
        rotation: Rotation::None,
        ticks: 0,
        luma: pixmap.take(),
        chroma: Vec::new(),
    })
}

/// The finished drawing as SVG, for a picture of it in the interface.
pub fn sticker_sample(sticker: Sticker) -> String {
    svg(sticker, 1.0)
}

/// The lines of a kind with their lengths, in the order a hand would draw them.
fn strokes(kind: StickerKind) -> &'static [(&'static str, f32)] {
    match kind {
        StickerKind::ArrowCurved => &[
            ("M15 30 C45 10 80 30 75 70", 95.0),
            ("M60 60 L75 72 L84 55", 39.0),
        ],
        StickerKind::ArrowStraight => &[("M12 50 H86", 74.0), ("M68 32 L86 50 L68 68", 51.0)],
        StickerKind::ArrowWavy => &[
            ("M10 68 C20 30 40 30 45 52 C50 74 68 74 86 34", 128.0),
            ("M70 36 L87 32 L88 50", 36.0),
        ],
        StickerKind::ArrowDown => &[("M50 12 V84", 72.0), ("M32 66 L50 86 L68 66", 54.0)],
        StickerKind::Ellipse => &[(
            "M50 22 C78 20 92 34 90 52 C88 72 66 80 46 78 C24 76 8 64 10 48 C12 30 34 22 60 24",
            229.0,
        )],
        StickerKind::Underline => &[
            ("M14 52 C40 42 66 42 88 50", 76.0),
            ("M24 70 C44 62 62 62 80 68", 58.0),
        ],
        StickerKind::Marker => &[("M12 58 L88 46", 77.0)],
        StickerKind::Burst => &[
            ("M50 26 V10", 16.0),
            ("M67 33 L78 22", 16.0),
            ("M74 50 H90", 16.0),
            ("M67 67 L78 78", 16.0),
            ("M50 74 V90", 16.0),
            ("M33 67 L22 78", 16.0),
            ("M26 50 H10", 16.0),
            ("M33 33 L22 22", 16.0),
        ],
        StickerKind::Square => &[("M18 18 H82 V82 H18 Z", 256.0)],
        StickerKind::Corners => &[
            ("M18 38 V18 H38", 40.0),
            ("M62 18 H82 V38", 40.0),
            ("M82 62 V82 H62", 40.0),
            ("M38 82 H18 V62", 40.0),
        ],
        StickerKind::Dashed => &[("M18 18 H82 V82 H18 Z", 256.0)],
        StickerKind::Circle => &[(
            "M50 14 C70 14 86 30 86 50 C86 70 70 86 50 86 C30 86 14 70 14 50 C14 30 30 14 50 14 Z",
            227.0,
        )],
        StickerKind::Check => &[("M16 54 L40 76 L84 28", 98.0)],
        StickerKind::Cross => &[("M24 24 L76 76", 74.0), ("M76 24 L24 76", 74.0)],
        StickerKind::Exclaim => &[("M50 16 V62", 46.0), ("M50 82 V83", 1.0)],
        StickerKind::Heart => &[(
            "M50 82 C20 62 10 46 16 32 C24 16 44 18 50 34 C56 18 76 16 84 32 C90 46 80 62 50 82 Z",
            0.0,
        )],
    }
}

fn svg(sticker: Sticker, appeared: f32) -> String {
    let color = format!("#{:06x}", sticker.color);
    let (opacity, drawn) = match sticker.appearance {
        StickerAppearance::Drawn => (1.0, appeared),
        _ => (appeared, 1.0),
    };
    let width = match sticker.kind {
        StickerKind::Marker => sticker.thickness * MARKER_WIDTHS,
        _ => sticker.thickness,
    };
    let fill = match sticker.kind {
        StickerKind::Heart => color.as_str(),
        _ => "none",
    };
    // A dashed or filled shape cannot be traced, so it is uncovered from the left.
    let is_wiped = matches!(sticker.kind, StickerKind::Dashed | StickerKind::Heart);
    let dashes = match sticker.kind {
        StickerKind::Dashed => r#" stroke-dasharray="10 8""#,
        _ => "",
    };

    let mut paths = String::new();
    let strokes = strokes(sticker.kind);
    let mut left = drawn * strokes.iter().map(|(_, length)| length).sum::<f32>();
    for &(path, length) in strokes {
        if is_wiped || drawn >= 1.0 {
            let _ = write!(paths, r#"<path d="{path}"{dashes}/>"#);
        } else if left > 0.0 {
            let shown = left.min(length);
            let _ = write!(
                paths,
                r#"<path d="{path}" stroke-dasharray="{shown} {length}"/>"#
            );
        }
        left -= length;
    }
    let wiped = if is_wiped { drawn } else { 1.0 };

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{SPACE}" height="{SPACE}"><clipPath id="wipe"><rect width="{shown}" height="{SPACE}"/></clipPath><g clip-path="url(#wipe)" opacity="{opacity}" fill="{fill}" stroke="{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round">{paths}</g></svg>"#,
        shown = (wiped * SPACE).max(0.001),
    )
}
