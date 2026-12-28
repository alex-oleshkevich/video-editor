use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use editor_core::{ColorInfo, Matrix, PixelLayout, Rotation, TimeBase, Transfer, VideoFrame};
use ffmpeg::codec::threading;
use ffmpeg::format::Pixel;
use ffmpeg::format::context::Input;
use ffmpeg::format::stream::Stream;
use ffmpeg::{codec, color, decoder, frame};
use ffmpeg_next as ffmpeg;
use tracing::warn;

use crate::apple_log;
use crate::probe::{self, MAX_SIDE};
use crate::raw::{self, HwDevice, Scaler, Shape};

const SD_LONG_SIDE: u32 = 720;
const SD_SHORT_SIDE: u32 = 576;
// Past this distance ahead it seeks, for files whose keyframe index is not complete.
const MAX_FORWARD_MICROS: i64 = 10_000_000;
// A keyframe closer than this is reached as fast by decoding on.
const MIN_SKIP_MICROS: i64 = 500_000;
const MAX_BROKEN_PICTURES: u32 = 64;
// A week: past any real video, and small enough for the time arithmetic.
const MAX_POSITION_MICROS: i64 = 7 * 24 * 3600 * 1_000_000;

struct Picture {
    ticks: i64,
    frame: frame::Video,
}

pub struct Decoder {
    path: PathBuf,
    name: String,
    input: Input,
    stream_index: usize,
    codec: decoder::Video,
    time_base: TimeBase,
    rotation: Rotation,
    scaler: Option<Scaler>,
    keeps_alpha: bool,
    /// FFmpeg reads no mark of Apple Log, so the file is asked once.
    is_apple_log: bool,
    /// The time of the first picture: position 0.
    first_ticks: i64,
    held: Picture,
    /// Decoded ahead, to know where `held` stops. `None` after the last picture.
    next: Option<Picture>,
    /// Pictures before this are not whole. `None` until the keyframe after a seek is read.
    floor: Option<i64>,
    shown: Option<Arc<VideoFrame>>,
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(device) = raw::vaapi_device()
            && let Ok(decoder) = Self::start(path, Some(device))
            && decoder.is_hardware()
        {
            return Ok(decoder);
        }

        Self::start(path, None)
    }

    /// For a picture drawn over others: a source with transparency gives RGBA pictures.
    pub fn open_with_alpha(path: &Path) -> Result<Self> {
        Ok(Self {
            keeps_alpha: true,
            ..Self::open(path)?
        })
    }

    pub fn is_hardware(&self) -> bool {
        self.held.frame.format() == Pixel::VAAPI
    }

    fn start(path: &Path, device: Option<&HwDevice>) -> Result<Self> {
        let name = probe::file_name(path);
        let input = probe::open_input(path)?;
        let stream = probe::video_stream(&input).with_context(|| format!("{name} has no video"))?;
        let (width, height, _) = raw::picture_parameters(&stream);
        probe::check_size(width.max(0) as u32, height.max(0) as u32)
            .with_context(|| format!("cannot use {name}"))?;

        let mut decoder = Self {
            codec: open_codec(&stream, device).with_context(|| format!("cannot decode {name}"))?,
            stream_index: stream.index(),
            time_base: probe::time_base(&stream)?,
            rotation: probe::rotation(raw::stream_matrix(&stream)),
            path: path.to_path_buf(),
            name,
            input,
            scaler: None,
            keeps_alpha: false,
            is_apple_log: apple_log::is_marked(path),
            first_ticks: 0,
            held: Picture {
                ticks: 0,
                frame: frame::Video::empty(),
            },
            next: None,
            floor: Some(i64::MIN),
            shown: None,
        };
        decoder.held = decoder
            .decode()?
            .with_context(|| format!("{} has no picture that can be decoded", decoder.name))?;
        decoder.first_ticks = decoder.held.ticks;
        decoder.next = decoder.decode()?;

        Ok(decoder)
    }

    /// The picture shown at `ticks`: the last one that starts at or before it.
    pub fn frame_at(&mut self, ticks: i64) -> Result<Arc<VideoFrame>> {
        match self.picture_at(ticks) {
            // Some drivers fail on streams they say they support, open-GOP HEVC for one.
            Err(_) if self.is_hardware() => {
                warn!("hardware decode failed");
                *self = Self {
                    keeps_alpha: self.keeps_alpha,
                    ..Self::start(&self.path, None)?
                };
                self.picture_at(ticks)
            }
            result => result,
        }
    }

    fn picture_at(&mut self, ticks: i64) -> Result<Arc<VideoFrame>> {
        let last = self.time_base.micros_to_ticks(MAX_POSITION_MICROS);
        let target = self.first_ticks.saturating_add(ticks.clamp(0, last));
        if target < self.held.ticks || self.is_far_ahead(target) {
            self.seek(target)?;
        }

        while self.next.as_ref().is_some_and(|next| next.ticks <= target) {
            if let Some(next) = self.next.take() {
                self.held = next;
                self.shown = None;
                self.next = self.decode()?;
            }
        }

        if let Some(shown) = &self.shown {
            return Ok(shown.clone());
        }
        let shown = Arc::new(
            self.convert()
                .with_context(|| format!("cannot read a picture of {}", self.name))?,
        );
        self.shown = Some(shown.clone());

        Ok(shown)
    }

    fn is_far_ahead(&mut self, target: i64) -> bool {
        let Some(position) = self.next.as_ref().map(|next| next.ticks) else {
            return false;
        };
        if target <= position {
            return false;
        }

        let skip = self.time_base.micros_to_ticks(MIN_SKIP_MICROS);
        target.saturating_sub(position) > self.time_base.micros_to_ticks(MAX_FORWARD_MICROS)
            || raw::keyframe_before(&mut self.input, self.stream_index, target)
                .is_some_and(|keyframe| keyframe > position.saturating_add(skip))
    }

    fn seek(&mut self, target: i64) -> Result<()> {
        let second = self.time_base.micros_to_ticks(1_000_000).max(1);
        let mut from = target;
        let mut step = second;

        loop {
            // Some demuxers seek by decode time, so the file's start is asked for from before it.
            let is_from_start = from < self.first_ticks.saturating_sub(second);
            // One microsecond more, so that rounding down cannot miss a keyframe at `from`.
            let micros = self.time_base.ticks_to_micros(from).saturating_add(1);
            self.input
                .seek(micros, ..micros)
                .with_context(|| format!("cannot seek in {}", self.name))?;
            // On Intel a flushed VA-API decoder fails to decode after some dozens of seeks.
            if self.is_hardware() {
                let stream = self
                    .input
                    .stream(self.stream_index)
                    .with_context(|| format!("cannot seek in {}", self.name))?;
                self.codec = open_codec(&stream, raw::vaapi_device())
                    .with_context(|| format!("cannot decode {}", self.name))?;
            } else {
                self.codec.flush();
            }
            // From the start everything is taken, keyframe or not.
            self.floor = is_from_start.then_some(i64::MIN);

            match self.decode()? {
                Some(picture) if picture.ticks <= target || is_from_start => {
                    self.held = picture;
                    self.shown = None;
                    self.next = self.decode()?;
                    return Ok(());
                }
                None if is_from_start => bail!("cannot seek in {}", self.name),
                // The demuxer landed after the target: start further back.
                _ => {
                    from = from.saturating_sub(step);
                    step = step.saturating_mul(2);
                }
            }
        }
    }

    fn decode(&mut self) -> Result<Option<Picture>> {
        let mut broken = 0;

        loop {
            let mut frame = frame::Video::empty();
            match self.codec.receive_frame(&mut frame) {
                Ok(()) => {
                    let ticks = frame
                        .timestamp()
                        .or_else(|| frame.pts())
                        .unwrap_or_else(|| self.held.ticks.saturating_add(1));

                    if self.floor.is_some_and(|floor| ticks >= floor) {
                        return Ok(Some(Picture { ticks, frame }));
                    }
                }
                Err(ffmpeg::Error::Eof) => return Ok(None),
                Err(ffmpeg::Error::Other {
                    errno: ffmpeg::error::EAGAIN,
                }) => self.feed()?,
                Err(error) => {
                    broken += 1;
                    if broken > MAX_BROKEN_PICTURES {
                        return Err(anyhow!(error))
                            .with_context(|| format!("cannot decode {}", self.name));
                    }
                }
            }
        }
    }

    fn feed(&mut self) -> Result<()> {
        let mut packet = ffmpeg::Packet::empty();

        loop {
            if !raw::read_packet(&mut self.input, &mut packet, &self.name)? {
                self.codec.send_eof()?;
                return Ok(());
            }
            if packet.stream() != self.stream_index {
                continue;
            }
            if self.floor.is_none() && packet.is_key() {
                self.floor = Some(packet.pts().unwrap_or(i64::MIN));
            }
            if self.floor.is_some() {
                match self.codec.send_packet(&packet) {
                    Ok(()) | Err(ffmpeg::Error::InvalidData) => return Ok(()),
                    Err(error) => {
                        return Err(anyhow!(error))
                            .with_context(|| format!("cannot decode {}", self.name));
                    }
                }
            }
        }
    }

    fn convert(&mut self) -> Result<VideoFrame> {
        let decoded = &self.held.frame;
        let rotation = match raw::frame_matrix(decoded) {
            Some(degrees) => probe::rotation(Some(degrees)),
            None => self.rotation,
        };
        let downloaded;
        let picture = if decoded.format() == Pixel::VAAPI {
            downloaded = raw::download(decoded)?;
            &downloaded
        } else {
            decoded
        };
        let (width, height) = (picture.width(), picture.height());
        probe::check_size(width, height)?;

        let (depth, is_rgb) = raw::pixel_info(picture.format());
        let (format, layout) = if self.keeps_alpha && raw::has_alpha(picture.format()) {
            (Pixel::RGBA, PixelLayout::Rgba)
        } else if depth > 8 {
            (Pixel::P010LE, PixelLayout::P010)
        } else {
            (Pixel::NV12, PixelLayout::Nv12)
        };
        let mut color = color_info(decoded, (width, height));
        if self.is_apple_log {
            color.transfer = Transfer::AppleLog;
            color.matrix = Matrix::Bt2020;
        }
        let is_source_full_range = is_rgb || color.is_full_range;
        color.is_full_range &= !is_rgb;
        color.is_full_range |= layout == PixelLayout::Rgba;

        let converted;
        // A bottom-up picture has a negative stride; swscale turns it over.
        let is_bottom_up = (picture.stride(0) as isize) < 0;
        let picture = if picture.format() == format && !is_bottom_up {
            picture
        } else {
            let source = Shape {
                format: picture.format(),
                width,
                height,
                is_full_range: is_source_full_range,
            };
            let target = Shape {
                format,
                width,
                height,
                is_full_range: color.is_full_range,
            };
            converted = Scaler::convert(&mut self.scaler, picture, source, target, color.matrix)?;
            &converted
        };

        let (luma_row, chroma_row) = row_bytes(width, layout);
        let mut luma = packed(picture, 0, luma_row, height as usize);
        let chroma = if layout == PixelLayout::Rgba {
            premultiply(&mut luma);
            Vec::new()
        } else {
            packed(picture, 1, chroma_row, height.div_ceil(2) as usize)
        };

        Ok(VideoFrame {
            width,
            height,
            layout,
            color,
            rotation,
            ticks: self.held.ticks.saturating_sub(self.first_ticks),
            luma,
            chroma,
        })
    }
}

fn open_codec(stream: &Stream, device: Option<&HwDevice>) -> Result<decoder::Video> {
    let parameters = stream.parameters();
    let id = parameters.id();
    // The default AV1 decoder is dav1d, which cannot use the video card.
    let codec = if id == codec::Id::AV1 && device.is_some() {
        decoder::find_by_name("av1")
    } else {
        decoder::find(id)
    };
    let codec = codec.context("no decoder for this codec")?;

    let mut context = codec::Context::new_with_codec(codec);
    context.set_parameters(parameters)?;
    raw::limit_pixels(&mut context, i64::from(MAX_SIDE) * i64::from(MAX_SIDE));
    match device {
        Some(device) => raw::decode_with(&mut context, device),
        None => context.set_threading(threading::Config {
            kind: threading::Type::Frame,
            ..Default::default()
        }),
    }

    Ok(context.decoder().open_as(codec)?.video()?)
}

fn color_info(picture: &frame::Video, (width, height): (u32, u32)) -> ColorInfo {
    let matrix = match picture.color_space() {
        color::Space::BT709 => Matrix::Bt709,
        color::Space::BT470BG | color::Space::SMPTE170M => Matrix::Bt601,
        color::Space::BT2020NCL | color::Space::BT2020CL => Matrix::Bt2020,
        // Unmarked video is read as Android reads it, so both apps show the same colors.
        _ if width.max(height) <= SD_LONG_SIDE && width.min(height) <= SD_SHORT_SIDE => {
            Matrix::Bt601
        }
        _ => Matrix::Bt709,
    };
    let transfer = match picture.color_transfer_characteristic() {
        color::TransferCharacteristic::SMPTE2084 => Transfer::Pq,
        color::TransferCharacteristic::ARIB_STD_B67 => Transfer::Hlg,
        _ => Transfer::Sdr,
    };

    ColorInfo {
        matrix,
        transfer,
        is_full_range: picture.color_range() == color::Range::JPEG,
    }
}

fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
}

pub(crate) fn row_bytes(width: u32, layout: PixelLayout) -> (usize, usize) {
    let sample = match layout {
        PixelLayout::Nv12 => 1,
        PixelLayout::P010 => 2,
        PixelLayout::Rgba => return (width as usize * 4, 0),
    };

    (
        width as usize * sample,
        width.div_ceil(2) as usize * 2 * sample,
    )
}

fn packed(picture: &frame::Video, plane: usize, row: usize, rows: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(row * rows);
    for line in picture.data(plane).chunks(picture.stride(plane)).take(rows) {
        bytes.extend_from_slice(&line[..row]);
    }

    bytes
}
