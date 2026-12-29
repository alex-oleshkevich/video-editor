use std::collections::HashMap;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};

use anyhow::{Context as _, Result, anyhow, bail};
use editor_core::{ColorInfo, FrameRate, Matrix, PixelLayout, Rotation, Transfer, VideoFrame};
use ffmpeg::format::context::Output;
use ffmpeg::format::{Pixel, Sample, sample};
use ffmpeg::{ChannelLayout, Dictionary, Rational, codec, color, encoder, format, frame};
use ffmpeg_next as ffmpeg;
use serde::{Deserialize, Serialize};
use tracing::{debug, info};

use crate::audio::SAMPLE_RATE;
use crate::memory::give_memory_back;
use crate::part_file::PartFile;
use crate::picture::to_ffmpeg;
use crate::probe;
use crate::raw::{self, HwFrames, Scaler, Shape};

// H.264 at quality 75 takes about 12 Mbit/s for 1080x1920 at 30 fps.
// Variable bit rate lands under its target. AV1 is shown as an upper bound, so it is not cut.
const SPENT_SHARE: f64 = 0.87;
const BITS_PER_PIXEL: f64 = 0.193;
const DEFAULT_QUALITY: f64 = 75.0;
// This many points of quality double the bit rate.
const QUALITY_PER_DOUBLING: f64 = 25.0;
const HDR_BIT_RATE_FACTOR: f64 = 1.25;
// Rough sizes of a still picture, for the estimate shown before the export.
const PNG_BYTES_PER_PIXEL: f64 = 1.5;
const JPEG_BYTES_PER_PIXEL: f64 = 0.2;
const JPEG_QUANTIZER: &str = "2";
const KEYFRAME_SECONDS: u32 = 2;
const TRIAL_WIDTH: u32 = 640;
const TRIAL_HEIGHT: u32 = 360;

const VIDEO_STREAM: usize = 0;

/// What an export saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    VideoWithSound,
    VideoOnly,
    SoundOnly,
    Png,
    Jpeg,
}

impl Content {
    pub fn has_video(self) -> bool {
        matches!(self, Self::VideoWithSound | Self::VideoOnly)
    }

    pub fn has_sound(self) -> bool {
        matches!(self, Self::VideoWithSound | Self::SoundOnly)
    }

    pub fn is_still(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioCodec {
    Aac,
    Opus,
}

#[derive(Clone, Debug)]
pub struct ExportSettings {
    pub content: Content,
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub video_codec: VideoCodec,
    pub audio_codec: AudioCodec,
    pub quality_percent: u32,
    /// Chosen by the person; `None` lets the quality decide.
    pub video_bit_rate: Option<u64>,
    pub audio_bit_rate: u64,
    pub is_hdr: bool,
    pub is_loudness_even: bool,
    /// The frame a still picture shows.
    pub still_frame: i64,
}

impl ExportSettings {
    pub fn file_extension(&self) -> &'static str {
        self.container().1
    }

    /// The name FFmpeg has for the container, and the file extension.
    fn container(&self) -> (&'static str, &'static str) {
        let is_webm = self.video_codec == VideoCodec::Vp9
            && (self.content == Content::VideoOnly || self.audio_codec == AudioCodec::Opus);

        match (self.content, self.audio_codec) {
            (Content::Png, _) => ("image2", "png"),
            (Content::Jpeg, _) => ("image2", "jpg"),
            (Content::SoundOnly, AudioCodec::Aac) => ("ipod", "m4a"),
            (Content::SoundOnly, AudioCodec::Opus) => ("opus", "opus"),
            _ if is_webm => ("webm", "webm"),
            _ => ("mp4", "mp4"),
        }
    }

    pub fn estimated_bytes(&self, frames: i64) -> u64 {
        let pixels = f64::from(self.width) * f64::from(self.height);
        match self.content {
            Content::Png => return (pixels * PNG_BYTES_PER_PIXEL) as u64,
            Content::Jpeg => return (pixels * JPEG_BYTES_PER_PIXEL) as u64,
            Content::VideoWithSound | Content::VideoOnly | Content::SoundOnly => {}
        }
        let micros = self.frame_rate.frames_to_micros(frames.max(0)).max(0) as u64;
        let spent_share = match (self.video_bit_rate, self.video_codec) {
            (Some(_), _) | (None, VideoCodec::Av1) => 1.0,
            (None, _) => SPENT_SHARE,
        };
        let video = if self.content.has_video() {
            (self.planned_video_bit_rate() as f64 * spent_share) as u64
        } else {
            0
        };
        let audio = if self.content.has_sound() {
            self.audio_bit_rate
        } else {
            0
        };

        (u128::from(video + audio) * u128::from(micros) / 8_000_000) as u64
    }

    pub fn planned_video_bit_rate(&self) -> u64 {
        self.video_bit_rate
            .unwrap_or_else(|| self.automatic_video_bit_rate())
    }

    pub fn automatic_video_bit_rate(&self) -> u64 {
        let pixels_per_second =
            f64::from(self.width) * f64::from(self.height) * f64::from(self.frame_rate.numerator)
                / f64::from(self.frame_rate.denominator.max(1));
        let quality = f64::from(self.quality_percent.clamp(1, 100));
        let codec_factor = match self.video_codec {
            VideoCodec::H264 => 1.0,
            VideoCodec::Vp9 => 0.7,
            VideoCodec::Hevc => 0.65,
            VideoCodec::Av1 => 0.55,
        };
        let hdr_factor = if self.is_hdr {
            HDR_BIT_RATE_FACTOR
        } else {
            1.0
        };

        (pixels_per_second
            * BITS_PER_PIXEL
            * ((quality - DEFAULT_QUALITY) / QUALITY_PER_DOUBLING).exp2()
            * codec_factor
            * hdr_factor) as u64
    }
}

/// The encoders for a codec, hardware first. None of them is GPL.
fn encoder_names(codec: VideoCodec, is_hdr: bool) -> &'static [&'static str] {
    match codec {
        VideoCodec::H264 if is_hdr => &[],
        VideoCodec::H264 => &[
            "h264_vaapi",
            "h264_videotoolbox",
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "libopenh264",
        ],
        VideoCodec::Hevc => &[
            "hevc_vaapi",
            "hevc_videotoolbox",
            "hevc_nvenc",
            "hevc_qsv",
            "hevc_amf",
        ],
        VideoCodec::Av1 => &["av1_vaapi", "av1_nvenc", "av1_qsv", "av1_amf", "libsvtav1"],
        VideoCodec::Vp9 if is_hdr => &[],
        VideoCodec::Vp9 => &["vp9_vaapi", "vp9_qsv", "libvpx-vp9"],
    }
}

/// What this computer can really encode, tried once.
pub fn available_codecs(is_hdr: bool) -> Vec<VideoCodec> {
    [
        VideoCodec::H264,
        VideoCodec::Hevc,
        VideoCodec::Av1,
        VideoCodec::Vp9,
    ]
    .into_iter()
    .filter(|&codec| can_encode_video(codec, TRIAL_WIDTH, TRIAL_HEIGHT, is_hdr))
    .collect()
}

type Trial = (VideoCodec, u32, u32, bool);
/// The encoder that opened in each trial.
static TRIED: OnceLock<Mutex<HashMap<Trial, Option<&'static str>>>> = OnceLock::new();

/// What an earlier trial found, without trying; safe for the UI thread.
pub fn tried_video(video_codec: VideoCodec, width: u32, height: u32, is_hdr: bool) -> Option<bool> {
    tried_encoder((video_codec, width, height, is_hdr)).map(|encoder| encoder.is_some())
}

/// An earlier trial found that only the software AV1 encoder writes these settings here.
pub fn is_software_av1(settings: &ExportSettings) -> bool {
    let ExportSettings {
        video_codec,
        width,
        height,
        is_hdr,
        ..
    } = *settings;

    tried_encoder((video_codec, width, height, is_hdr)) == Some(Some("libsvtav1"))
}

fn tried_encoder(trial: Trial) -> Option<Option<&'static str>> {
    let tried = TRIED.get_or_init(Mutex::default);
    tried
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&trial)
        .copied()
}

/// A failed trial may have been a passing fault of the GPU, so it is tried again.
pub fn forget_failed_trials() {
    if let Some(tried) = TRIED.get() {
        let mut tried = tried.lock().unwrap_or_else(PoisonError::into_inner);
        tried.retain(|_, encoder| encoder.is_some());
    }
}

#[derive(Debug)]
struct NoEncoder(String);

impl Display for NoEncoder {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NoEncoder {}

/// Why an export could not be written, so the person can always be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportFailure {
    NoEncoder,
    /// The disk or the folder refused the file.
    Io(io::ErrorKind),
    /// The innermost cause in the words of the system or of FFmpeg. It holds no path.
    Other(String),
}

impl ExportFailure {
    pub fn of(error: &anyhow::Error) -> Self {
        if error.is::<NoEncoder>() {
            return Self::NoEncoder;
        }

        let kind = error.chain().find_map(|cause| {
            if let Some(error) = cause.downcast_ref::<io::Error>() {
                return Some(error.kind());
            }

            match cause.downcast_ref::<ffmpeg::Error>()? {
                ffmpeg::Error::Other { errno } => match *errno {
                    ffmpeg::error::ENOSPC => Some(io::ErrorKind::StorageFull),
                    ffmpeg::error::EACCES => Some(io::ErrorKind::PermissionDenied),
                    ffmpeg::error::EROFS => Some(io::ErrorKind::ReadOnlyFilesystem),
                    _ => None,
                },
                _ => None,
            }
        });

        match kind {
            Some(
                kind @ (io::ErrorKind::StorageFull
                | io::ErrorKind::QuotaExceeded
                | io::ErrorKind::PermissionDenied
                | io::ErrorKind::ReadOnlyFilesystem
                | io::ErrorKind::NotFound),
            ) => Self::Io(kind),
            _ => Self::Other(error.root_cause().to_string()),
        }
    }
}

/// An encoder can take a codec and still refuse a size, so each size is tried once.
pub fn can_encode_video(video_codec: VideoCodec, width: u32, height: u32, is_hdr: bool) -> bool {
    let found = tried_video(video_codec, width, height, is_hdr);
    found.unwrap_or_else(|| {
        let settings = ExportSettings {
            content: Content::VideoOnly,
            width,
            height,
            frame_rate: FrameRate::THIRTY,
            video_codec,
            audio_codec: AudioCodec::Aac,
            quality_percent: DEFAULT_QUALITY as u32,
            video_bit_rate: None,
            audio_bit_rate: 0,
            is_hdr,
            is_loudness_even: false,
            still_frame: 0,
        };
        let small = ExportSettings {
            width: TRIAL_WIDTH,
            height: TRIAL_HEIGHT,
            ..settings.clone()
        };
        let mut names = encoder_names(video_codec, is_hdr).iter().copied();
        let opened = names.find(|&name| {
            // SVT-AV1 takes every size of the export list, and its trial at 4K holds gigabytes.
            let settings = if name == "libsvtav1" {
                &small
            } else {
                &settings
            };
            try_encoder(name, settings, false).is_ok()
        });
        give_memory_back();
        TRIED
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((video_codec, width, height, is_hdr), opened);
        opened.is_some()
    })
}

pub fn can_encode_audio(codec: AudioCodec) -> bool {
    raw::init();
    encoder::find_by_name(audio_encoder(codec).0).is_some()
}

fn audio_encoder(codec: AudioCodec) -> (&'static str, Sample) {
    match codec {
        AudioCodec::Aac => ("aac", Sample::F32(sample::Type::Planar)),
        AudioCodec::Opus => ("libopus", Sample::F32(sample::Type::Packed)),
    }
}

/// Writes one BGRA picture as a PNG or a JPEG.
pub fn save_still(
    path: &Path,
    content: Content,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<()> {
    raw::init();
    probe::check_size(width, height)?;
    let name = probe::file_name(path);
    if bgra.len() != width as usize * height as usize * 4 {
        bail!("the picture for {name} does not match its size");
    }

    let is_jpeg = content == Content::Jpeg;
    let (codec_name, format, matrix) = if is_jpeg {
        ("mjpeg", Pixel::YUVJ420P, Matrix::Bt601)
    } else {
        ("png", Pixel::RGB24, Matrix::Bt709)
    };
    let mut source = frame::Video::new(Pixel::BGRA, width, height);
    let stride = source.stride(0);
    for (target, row) in source
        .data_mut(0)
        .chunks_mut(stride)
        .zip(bgra.chunks_exact(width as usize * 4))
    {
        target[..row.len()].copy_from_slice(row);
    }
    let shape = Shape {
        format: Pixel::BGRA,
        width,
        height,
        is_full_range: true,
    };
    let target = Shape { format, ..shape };
    let mut picture = Scaler::convert(&mut None, &source, shape, target, matrix)?;
    picture.set_pts(Some(0));

    let found = encoder::find_by_name(codec_name)
        .with_context(|| format!("FFmpeg was built without the {codec_name} encoder"))?;
    let mut video = codec::Context::new_with_codec(found).encoder().video()?;
    video.set_width(width);
    video.set_height(height);
    video.set_format(format);
    video.set_time_base(Rational::new(1, 1));
    let mut options = Dictionary::new();
    if is_jpeg {
        video.set_color_range(color::Range::JPEG);
        options.set("qmin", JPEG_QUANTIZER);
        options.set("qmax", JPEG_QUANTIZER);
    }
    let mut encoder = video.open_as_with(found, options)?;
    encoder.send_frame(&picture)?;
    encoder.send_eof()?;
    let mut packet = ffmpeg::Packet::empty();
    encoder.receive_packet(&mut packet)?;

    let bytes = packet.data().context("the encoder returned nothing")?;
    PartFile::create(path)
        .and_then(|mut part| {
            part.file().write_all(bytes)?;
            part.publish()
        })
        .with_context(|| format!("cannot save {name}"))
}

fn try_encoder(name: &'static str, settings: &ExportSettings, global_header: bool) -> Result<()> {
    let mut video = VideoEncoder::open(name, settings, global_header)?;
    let pixels = (settings.width * settings.height) as usize;
    let (layout, sample_bytes) = if settings.is_hdr {
        (PixelLayout::P010, 2)
    } else {
        (PixelLayout::Nv12, 1)
    };
    video.encode(&VideoFrame {
        width: settings.width,
        height: settings.height,
        layout,
        color: ColorInfo {
            matrix: Matrix::Bt709,
            transfer: Transfer::Sdr,
            is_full_range: false,
        },
        rotation: Rotation::None,
        ticks: 0,
        luma: vec![0; pixels * sample_bytes],
        chroma: vec![0; pixels / 2 * sample_bytes],
    })?;
    video.encoder.send_eof()?;
    video.encoder.receive_packet(&mut ffmpeg::Packet::empty())?;

    Ok(())
}

struct VideoEncoder {
    name: &'static str,
    encoder: ffmpeg::encoder::video::Encoder,
    surfaces: Option<HwFrames>,
    /// What the encoder reads, before any upload.
    format: Pixel,
    scaler: Option<Scaler>,
    is_hdr: bool,
    count: i64,
}

impl VideoEncoder {
    fn open(name: &'static str, settings: &ExportSettings, global_header: bool) -> Result<Self> {
        raw::init();
        let found = encoder::find_by_name(name).context("FFmpeg was built without this encoder")?;
        let mut context = codec::Context::new_with_codec(found);
        if global_header {
            context.set_flags(codec::Flags::GLOBAL_HEADER);
        }

        let is_software = name.starts_with("lib");
        let uploaded = if settings.is_hdr {
            Pixel::P010LE
        } else {
            Pixel::NV12
        };
        let mut surfaces = None;
        let format = if name.ends_with("_vaapi") {
            let device = raw::new_vaapi_device().context("there is no VA-API device")?;
            let frames = HwFrames::new(&device, uploaded, settings.width, settings.height)?;
            frames.attach(&mut context);
            surfaces = Some(frames);
            uploaded
        } else if !is_software {
            uploaded
        } else if settings.is_hdr {
            Pixel::YUV420P10LE
        } else {
            Pixel::YUV420P
        };
        if is_software {
            // Zero lets the encoder pick its thread count.
            context.set_threading(codec::threading::Config {
                kind: codec::threading::Type::Frame,
                ..Default::default()
            });
        }

        let FrameRate {
            numerator,
            denominator,
        } = settings.frame_rate;
        let (numerator, denominator) = (i32::try_from(numerator)?, i32::try_from(denominator)?);
        let mut video = context.encoder().video()?;
        video.set_width(settings.width);
        video.set_height(settings.height);
        video.set_format(if surfaces.is_some() {
            Pixel::VAAPI
        } else {
            format
        });
        video.set_time_base(Rational::new(denominator, numerator));
        video.set_frame_rate(Some(Rational::new(numerator, denominator)));
        let gop = settings
            .frame_rate
            .numerator
            .saturating_mul(KEYFRAME_SECONDS);
        video.set_gop((gop / settings.frame_rate.denominator).max(1));
        let bit_rate = usize::try_from(settings.planned_video_bit_rate())?;
        video.set_bit_rate(bit_rate);
        if !is_software {
            // A peak above the average asks the driver for a variable bit rate, which spends
            // less on a still picture. A chosen rate is held to. VideoToolbox takes the peak as a
            // hard limit for each second and falls far below the average, so it gets none.
            let peak = match settings.video_bit_rate {
                Some(_) if name.ends_with("_videotoolbox") => 0,
                Some(_) => bit_rate,
                None => bit_rate + bit_rate / 2,
            };
            video.set_max_bit_rate(peak);
        }
        let (space, primaries, transfer) = color_tags(settings.is_hdr);
        video.set_colorspace(space);
        video.set_color_primaries(primaries);
        video.set_color_transfer_characteristic(transfer);
        video.set_color_range(color::Range::MPEG);

        let mut options = Dictionary::new();
        match name {
            "libsvtav1" => {
                options.set("preset", "10");
                // A chosen rate needs constant bit rate, which SVT has only with low delay. It
                // looks worse at the same size, so the quality slider keeps variable bit rate.
                let rate_control = match settings.video_bit_rate {
                    Some(_) => "rc=2:pred-struct=1:irefresh-type=2",
                    None => "undershoot-pct=0:overshoot-pct=100",
                };
                options.set("svtav1-params", rate_control);
            }
            "libvpx-vp9" => {
                options.set("deadline", "good");
                options.set("cpu-used", "4");
                options.set("row-mt", "1");
                // Its variable rate spends up to three times a chosen one on noisy footage.
                if settings.video_bit_rate.is_some() {
                    options.set("minrate", &bit_rate.to_string());
                    options.set("maxrate", &bit_rate.to_string());
                }
            }
            _ => {}
        }

        Ok(Self {
            name,
            encoder: video.open_as_with(found, options)?,
            surfaces,
            format,
            scaler: None,
            is_hdr: settings.is_hdr,
            count: 0,
        })
    }

    fn encode(&mut self, picture: &VideoFrame) -> Result<()> {
        let mut converted = to_ffmpeg(picture)?;
        if converted.format() != self.format {
            let source = Shape {
                format: converted.format(),
                width: picture.width,
                height: picture.height,
                is_full_range: false,
            };
            let target = Shape {
                format: self.format,
                ..source
            };
            converted = Scaler::convert(
                &mut self.scaler,
                &converted,
                source,
                target,
                picture.color.matrix,
            )?;
        }

        let (space, primaries, transfer) = color_tags(self.is_hdr);
        converted.set_color_space(space);
        converted.set_color_primaries(primaries);
        converted.set_color_transfer_characteristic(transfer);
        converted.set_color_range(color::Range::MPEG);
        converted.set_pts(Some(self.count));

        if let Some(surfaces) = &self.surfaces {
            converted = surfaces.upload(&converted)?;
        }
        self.encoder.send_frame(&converted)?;
        self.count += 1;

        Ok(())
    }
}

fn color_tags(
    is_hdr: bool,
) -> (
    color::Space,
    color::Primaries,
    color::TransferCharacteristic,
) {
    if is_hdr {
        (
            color::Space::BT2020NCL,
            color::Primaries::BT2020,
            color::TransferCharacteristic::ARIB_STD_B67,
        )
    } else {
        (
            color::Space::BT709,
            color::Primaries::BT709,
            color::TransferCharacteristic::BT709,
        )
    }
}

struct AudioEncoder {
    encoder: ffmpeg::encoder::audio::Encoder,
    /// Samples that do not fill a packet yet.
    pending: Vec<f32>,
    count: i64,
}

impl AudioEncoder {
    fn open(codec: AudioCodec, bit_rate: u64, global_header: bool) -> Result<Self> {
        let (name, format) = audio_encoder(codec);
        let found = encoder::find_by_name(name)
            .with_context(|| format!("FFmpeg was built without the {name} encoder"))?;
        let mut context = codec::Context::new_with_codec(found);
        if global_header {
            context.set_flags(codec::Flags::GLOBAL_HEADER);
        }

        let mut audio = context.encoder().audio()?;
        audio.set_rate(SAMPLE_RATE as i32);
        audio.set_channel_layout(ChannelLayout::STEREO);
        audio.set_format(format);
        audio.set_bit_rate(usize::try_from(bit_rate)?);
        audio.set_time_base(Rational::new(1, SAMPLE_RATE as i32));

        Ok(Self {
            encoder: audio.open_as(found)?,
            pending: Vec::new(),
            count: 0,
        })
    }

    fn encode(&mut self, samples: &[f32]) -> Result<()> {
        let count = samples.len() / 2;
        let mut audio = frame::Audio::new(self.encoder.format(), count, ChannelLayout::STEREO);
        audio.set_rate(SAMPLE_RATE);
        audio.set_pts(Some(self.count));

        if audio.is_packed() {
            for (target, pair) in audio
                .plane_mut::<(f32, f32)>(0)
                .iter_mut()
                .zip(samples.as_chunks::<2>().0)
            {
                *target = (pair[0], pair[1]);
            }
        } else {
            for channel in 0..2 {
                for (target, pair) in audio
                    .plane_mut::<f32>(channel)
                    .iter_mut()
                    .zip(samples.as_chunks::<2>().0)
                {
                    *target = pair[channel];
                }
            }
        }
        self.encoder.send_frame(&audio)?;
        self.count += count as i64;

        Ok(())
    }
}

fn write_packets(
    encoder: &mut ffmpeg::encoder::Encoder,
    output: &mut Output,
    stream_index: usize,
    time_base: Rational,
) -> Result<u64> {
    let mut bytes = 0;
    let stream_time_base = output
        .stream(stream_index)
        .context("the output lost a stream")?
        .time_base();
    let mut packet = ffmpeg::Packet::empty();
    let encoder_is_video = encoder.medium() == ffmpeg::media::Type::Video;

    loop {
        match encoder.receive_packet(&mut packet) {
            Ok(()) => {
                // Without it the container does not count the last picture's length.
                if encoder_is_video && packet.duration() == 0 {
                    packet.set_duration(1);
                }
                packet.set_stream(stream_index);
                packet.rescale_ts(time_base, stream_time_base);
                bytes += packet.size() as u64;
                packet.write_interleaved(output)?;
            }
            Err(ffmpeg::Error::Eof)
            | Err(ffmpeg::Error::Other {
                errno: ffmpeg::error::EAGAIN,
            }) => return Ok(bytes),
            Err(error) => return Err(anyhow!(error)),
        }
    }
}

pub struct Exporter {
    name: String,
    /// The file being written; `None` once it has its final name.
    part: Option<PartFile>,
    output: Option<Output>,
    video: Option<VideoEncoder>,
    audio: Option<AudioEncoder>,
    width: u32,
    height: u32,
    video_bytes: u64,
}

impl Exporter {
    pub fn create(path: &Path, settings: &ExportSettings) -> Result<Self> {
        raw::init();
        let name = probe::file_name(path);
        probe::check_size(settings.width, settings.height)?;
        if !settings.width.is_multiple_of(2) || !settings.height.is_multiple_of(2) {
            bail!("an export needs an even width and height");
        }
        if settings.frame_rate.numerator == 0 || settings.frame_rate.denominator == 0 {
            bail!("an export needs a frame rate");
        }

        if settings.content.is_still() {
            bail!("a still picture is not a stream");
        }

        let part = PartFile::create(path).with_context(|| format!("cannot create {name}"))?;
        let url = part
            .url()
            .with_context(|| format!("cannot create {name}: the file name cannot be used"))?;
        let (container, _) = settings.container();
        let mut output =
            format::output_as(&url, container).with_context(|| format!("cannot create {name}"))?;

        match Self::start(&mut output, settings) {
            Ok((video, audio)) => Ok(Self {
                video_bytes: 0,
                name,
                part: Some(part),
                output: Some(output),
                video,
                audio,
                width: settings.width,
                height: settings.height,
            }),
            Err(error) => {
                // Closed before the part file is removed.
                drop(output);
                Err(error).with_context(|| format!("cannot export to {name}"))
            }
        }
    }

    fn start(
        output: &mut Output,
        settings: &ExportSettings,
    ) -> Result<(Option<VideoEncoder>, Option<AudioEncoder>)> {
        let global_header = output
            .format()
            .flags()
            .contains(format::Flags::GLOBAL_HEADER);

        let video = settings
            .content
            .has_video()
            .then(|| Self::video_encoder(settings, global_header))
            .transpose()?;
        let audio = settings
            .content
            .has_sound()
            .then(|| {
                AudioEncoder::open(settings.audio_codec, settings.audio_bit_rate, global_header)
            })
            .transpose()?;
        info!(
            video_encoder = video.as_ref().map(|video| video.name),
            width = settings.width,
            height = settings.height,
            is_hdr = settings.is_hdr,
            "export started"
        );

        if let Some(video) = &video {
            let frame_rate = video.encoder.frame_rate();
            let mut stream = output.add_stream_with(&video.encoder)?;
            stream.set_time_base(video.encoder.time_base());
            stream.set_avg_frame_rate(frame_rate);
            if settings.video_codec == VideoCodec::Hevc {
                // Apple players read HEVC in mp4 only under this tag.
                raw::set_codec_tag(&mut stream, *b"hvc1");
            }
        }
        if let Some(audio) = &audio {
            let mut stream = output.add_stream_with(&audio.encoder)?;
            stream.set_time_base(audio.encoder.time_base());
        }

        if matches!(settings.container().0, "mp4" | "ipod") {
            let mut options = Dictionary::new();
            options.set("movflags", "+faststart");
            output.write_header_with(options)?;
        } else {
            output.write_header()?;
        }

        Ok((video, audio))
    }

    fn video_encoder(settings: &ExportSettings, global_header: bool) -> Result<VideoEncoder> {
        encoder_names(settings.video_codec, settings.is_hdr)
            .iter()
            .find_map(|name| {
                try_encoder(name, settings, global_header)
                    .and_then(|()| VideoEncoder::open(name, settings, global_header))
                    .inspect_err(|error| {
                        debug!(
                            video_encoder = name,
                            error = %format_args!("{error:#}"),
                            "video encoder unavailable"
                        );
                    })
                    .ok()
            })
            .ok_or_else(|| {
                let range = if settings.is_hdr { " in HDR" } else { "" };
                anyhow::Error::new(NoEncoder(format!(
                    "this computer cannot encode {:?}{range}",
                    settings.video_codec
                )))
            })
    }

    pub fn encoder_name(&self) -> Option<&'static str> {
        self.video.as_ref().map(|video| video.name)
    }

    /// The bytes of picture written so far; the encoder holds the last few frames back.
    pub fn video_bytes(&self) -> u64 {
        self.video_bytes
    }

    pub fn push_video(&mut self, frame: &VideoFrame) -> Result<()> {
        let video = self.video.as_mut().context("this export has no video")?;
        let layout = if video.is_hdr {
            PixelLayout::P010
        } else {
            PixelLayout::Nv12
        };
        if frame.width != self.width || frame.height != self.height || frame.layout != layout {
            bail!(
                "a picture for {} must be {} by {} in {layout:?}",
                self.name,
                self.width,
                self.height
            );
        }

        video
            .encode(frame)
            .with_context(|| format!("cannot encode a picture of {}", self.name))?;
        let time_base = video.encoder.time_base();
        self.video_bytes += write_packets(
            &mut video.encoder,
            self.output.as_mut().context("the export is finished")?,
            VIDEO_STREAM,
            time_base,
        )
        .with_context(|| format!("cannot write {}", self.name))?;

        Ok(())
    }

    pub fn push_audio(&mut self, samples: &[f32]) -> Result<()> {
        let stream_index = usize::from(self.video.is_some());
        let audio = self.audio.as_mut().context("this export has no sound")?;
        audio.pending.extend_from_slice(samples);
        let packet = audio.encoder.frame_size() as usize * 2;
        let time_base = audio.encoder.time_base();
        let mut pending = std::mem::take(&mut audio.pending);
        let output = self.output.as_mut().context("the export is finished")?;

        let mut chunks = pending.chunks_exact(packet);
        for chunk in &mut chunks {
            audio
                .encode(chunk)
                .and_then(|()| write_packets(&mut audio.encoder, output, stream_index, time_base))
                .with_context(|| format!("cannot write the sound of {}", self.name))?;
        }
        let used = pending.len() - chunks.remainder().len();
        pending.drain(..used);
        audio.pending = pending;

        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.flush()
            .with_context(|| format!("cannot finish {}", self.name))?;
        // The file is closed before it is renamed.
        self.output = None;

        if let Some(part) = self.part.take() {
            part.publish()
                .with_context(|| format!("cannot save {}", self.name))?;
        }

        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let output = self.output.as_mut().context("the export is finished")?;

        if let Some(audio) = &mut self.audio {
            let rest = std::mem::take(&mut audio.pending);
            if rest.len() >= 2 {
                audio.encode(&rest)?;
            }
            audio.encoder.send_eof()?;
            let time_base = audio.encoder.time_base();
            let stream_index = usize::from(self.video.is_some());
            write_packets(&mut audio.encoder, output, stream_index, time_base)?;
        }
        if let Some(video) = &mut self.video {
            video.encoder.send_eof()?;
            let time_base = video.encoder.time_base();
            write_packets(&mut video.encoder, output, VIDEO_STREAM, time_base)?;
        }

        output.write_trailer()?;

        Ok(())
    }
}

impl Drop for Exporter {
    fn drop(&mut self) {
        // The output is closed before the part file is removed: Windows keeps open files.
        self.output = None;
    }
}
