use std::path::Path;

use anyhow::{Context as _, Result, bail};
use editor_core::{PixelLayout, Rotation, Transfer, VideoFrame, apple_log_to_srgb};
use ffmpeg::format::Pixel;
use ffmpeg::frame;
use ffmpeg_next as ffmpeg;

use crate::decoder::{Decoder, row_bytes};
use crate::probe::{self, MAX_SIDE};
use crate::raw::{Scaler, Shape};

pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Calls `on_ready` with the index into `positions`, in the order the pictures are decoded.
/// Its error ends the work.
pub fn thumbnails(
    path: &Path,
    positions: &[i64],
    height: u32,
    mut on_ready: impl FnMut(usize, Thumbnail) -> Result<()>,
) -> Result<()> {
    if height == 0 || height > MAX_SIDE {
        bail!("a thumbnail height must be 1 to {MAX_SIDE}");
    }

    let mut decoder = Decoder::open(path)?;
    let mut order: Vec<usize> = (0..positions.len()).collect();
    order.sort_by_key(|&index| positions[index]);

    let mut scaler = None;
    for index in order {
        let picture = decoder.frame_at(positions[index])?;
        let thumbnail = render(&mut scaler, &picture, height)
            .with_context(|| format!("cannot make a thumbnail of {}", probe::file_name(path)))?;
        on_ready(index, thumbnail)?;
    }

    Ok(())
}

pub(crate) fn to_ffmpeg(picture: &VideoFrame) -> Result<frame::Video> {
    let format = match picture.layout {
        PixelLayout::Nv12 => Pixel::NV12,
        PixelLayout::P010 => Pixel::P010LE,
        PixelLayout::Rgba => bail!("an RGBA picture is only drawn over others"),
    };
    let (luma_row, chroma_row) = row_bytes(picture.width, picture.layout);
    let chroma_rows = picture.height.div_ceil(2) as usize;
    if picture.luma.len() != luma_row * picture.height as usize
        || picture.chroma.len() != chroma_row * chroma_rows
    {
        bail!("the planes do not match the picture size");
    }

    let mut converted = frame::Video::new(format, picture.width, picture.height);
    for (plane, bytes, row) in [
        (0, &picture.luma, luma_row),
        (1, &picture.chroma, chroma_row),
    ] {
        let stride = converted.stride(plane);
        for (target, source) in converted
            .data_mut(plane)
            .chunks_mut(stride)
            .zip(bytes.chunks(row))
        {
            target[..row].copy_from_slice(source);
        }
    }

    Ok(converted)
}

fn render(scaler: &mut Option<Scaler>, picture: &VideoFrame, height: u32) -> Result<Thumbnail> {
    let is_sideways = matches!(
        picture.rotation,
        Rotation::Clockwise90 | Rotation::Clockwise270
    );
    let (upright_width, upright_height) = if is_sideways {
        (picture.height, picture.width)
    } else {
        (picture.width, picture.height)
    };
    let width = (u64::from(upright_width) * u64::from(height) / u64::from(upright_height))
        .clamp(1, u64::from(MAX_SIDE)) as u32;
    Ok(Thumbnail {
        width,
        height,
        bgra: upright(scaler, picture, width, height)?,
    })
}

/// The whole picture, turned upright and scaled to exactly this size, in BGRA.
pub(crate) fn upright(
    scaler: &mut Option<Scaler>,
    picture: &VideoFrame,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let is_sideways = matches!(
        picture.rotation,
        Rotation::Clockwise90 | Rotation::Clockwise270
    );
    let (scaled_width, scaled_height) = if is_sideways {
        (height, width)
    } else {
        (width, height)
    };

    let source = to_ffmpeg(picture)?;
    let scaled = Scaler::convert(
        scaler,
        &source,
        Shape {
            format: source.format(),
            width: picture.width,
            height: picture.height,
            is_full_range: picture.color.is_full_range,
        },
        Shape {
            format: Pixel::BGRA,
            width: scaled_width,
            height: scaled_height,
            is_full_range: true,
        },
        picture.color.matrix,
    )?;

    let mut bgra = turn(&scaled, picture.rotation, width, height);
    if picture.color.transfer == Transfer::AppleLog {
        for pixel in bgra.as_chunks_mut::<4>().0 {
            let signal = [pixel[2], pixel[1], pixel[0]].map(|code| f32::from(code) / 255.0);
            let shown = apple_log_to_srgb(signal).map(|value| (value * 255.0).round() as u8);
            [pixel[2], pixel[1], pixel[0]] = shown;
        }
    }

    Ok(bgra)
}

fn turn(picture: &frame::Video, rotation: Rotation, width: u32, height: u32) -> Vec<u8> {
    let (width, height) = (width as usize, height as usize);
    let (source, stride) = (picture.data(0), picture.stride(0));
    let mut bgra = Vec::with_capacity(width * height * 4);

    for y in 0..height {
        for x in 0..width {
            let (column, row) = match rotation {
                Rotation::None => (x, y),
                Rotation::Clockwise90 => (y, width - 1 - x),
                Rotation::Clockwise180 => (width - 1 - x, height - 1 - y),
                Rotation::Clockwise270 => (height - 1 - y, x),
            };
            let start = row * stride + column * 4;
            bgra.extend_from_slice(&source[start..start + 4]);
        }
    }

    bgra
}
