use std::path::Path;

use anyhow::{Context as _, Result, bail};
use editor_core::{MAX_MEDIA_MICROS, MediaKind, Rotation, TimeBase};
use ffmpeg::format::context::Input;
use ffmpeg::format::stream::{Disposition, Stream};
use ffmpeg::{Dictionary, color, format, media};
use ffmpeg_next as ffmpeg;

use crate::decoder::Decoder;
use crate::raw;

pub(crate) const MAX_SIDE: u32 = 8192;

// Demuxers that read other files (playlists, concat lists) are left out on purpose.
const DEMUXERS: &str = "mov,matroska,avi,mpegts,mpeg,flv,asf,gif,mp3,wav,flac,ogg,aac,aiff,\
                        image2,jpeg_pipe,png_pipe,webp_pipe";

#[derive(Debug)]
pub struct ProbedMedia {
    pub kind: MediaKind,
    pub time_base: TimeBase,
    pub duration: i64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub is_hdr: bool,
}

pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn open_input(path: &Path) -> Result<Input> {
    raw::init();
    let name = file_name(path);
    let Some(path) = path.to_str() else {
        bail!("cannot open {name}: the file name is not valid UTF-8");
    };

    let mut options = Dictionary::new();
    options.set("protocol_whitelist", "file");
    options.set("format_whitelist", DEMUXERS);

    // The prefix keeps a name with a colon from being read as a protocol.
    format::input_with_dictionary(&format!("file:{path}"), options)
        .map_err(|error| raw::SourceReadError::new(name.clone(), error))
        .with_context(|| format!("cannot open {name}"))
}

pub(crate) fn video_stream(input: &Input) -> Option<Stream<'_>> {
    input.streams().find(|stream| {
        stream.parameters().medium() == media::Type::Video
            && !stream.disposition().contains(Disposition::ATTACHED_PIC)
    })
}

pub(crate) fn audio_stream(input: &Input) -> Option<Stream<'_>> {
    input.streams().best(media::Type::Audio)
}

pub(crate) fn time_base(stream: &Stream) -> Result<TimeBase> {
    let rational = stream.time_base();
    let (numerator, denominator) = (rational.numerator(), rational.denominator());
    if numerator <= 0 || denominator <= 0 {
        bail!("a stream has no time base");
    }

    Ok(TimeBase {
        numerator: numerator as u32,
        denominator: denominator as u32,
    })
}

pub(crate) fn rotation(clockwise_degrees: Option<f64>) -> Rotation {
    let quarter_turns = (clockwise_degrees.unwrap_or(0.0) / 90.0).round() as i64;

    match quarter_turns.rem_euclid(4) {
        1 => Rotation::Clockwise90,
        2 => Rotation::Clockwise180,
        3 => Rotation::Clockwise270,
        _ => Rotation::None,
    }
}

pub(crate) fn check_size(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        bail!("the picture is {width} by {height}; a side must be 1 to {MAX_SIDE}");
    }

    Ok(())
}

pub fn probe(path: &Path) -> Result<ProbedMedia> {
    let name = file_name(path);
    let mut input = open_input(path)?;
    let has_audio = audio_stream(&input).is_some();

    let Some(video) = video_stream(&input) else {
        let stream = audio_stream(&input)
            .with_context(|| format!("{name} has no video, picture or sound"))?;
        let (index, time_base) = (stream.index(), time_base(&stream)?);
        let longest = time_base.micros_to_ticks(MAX_MEDIA_MICROS);
        let duration = duration(&mut input, index, time_base)?.clamp(0, longest);

        return Ok(ProbedMedia {
            kind: MediaKind::Audio,
            time_base,
            duration,
            width: 0,
            height: 0,
            has_audio: true,
            is_hdr: false,
        });
    };

    let demuxer = input.format();
    if demuxer.name() == "image2" || demuxer.name().ends_with("_pipe") {
        // A photo states its orientation in the picture itself, so it is decoded.
        let picture = Decoder::open(path)?.frame_at(0)?;
        let (width, height) = upright(picture.width, picture.height, picture.rotation);

        return Ok(ProbedMedia {
            kind: MediaKind::Image,
            time_base: TimeBase::MICROS,
            duration: 0,
            width,
            height,
            has_audio: false,
            is_hdr: false,
        });
    }

    let (index, time_base) = (video.index(), time_base(&video)?);
    let (width, height, transfer) = raw::picture_parameters(&video);
    let (width, height) = (width.max(0) as u32, height.max(0) as u32);
    check_size(width, height).with_context(|| format!("cannot use {name}"))?;
    let (width, height) = upright(width, height, rotation(raw::stream_matrix(&video)));
    let longest = time_base.micros_to_ticks(MAX_MEDIA_MICROS);
    let duration = duration(&mut input, index, time_base)?.clamp(0, longest);

    Ok(ProbedMedia {
        kind: MediaKind::Video,
        time_base,
        duration,
        width,
        height,
        has_audio,
        is_hdr: matches!(
            transfer,
            color::TransferCharacteristic::SMPTE2084 | color::TransferCharacteristic::ARIB_STD_B67
        ),
    })
}

fn upright(width: u32, height: u32, rotation: Rotation) -> (u32, u32) {
    match rotation {
        Rotation::Clockwise90 | Rotation::Clockwise270 => (height, width),
        Rotation::None | Rotation::Clockwise180 => (width, height),
    }
}

/// In ticks of `time_base`. Matroska states only the file's length, a browser recording none.
fn duration(input: &mut Input, stream_index: usize, time_base: TimeBase) -> Result<i64> {
    let stated = input
        .stream(stream_index)
        .map_or(0, |stream| stream.duration());
    if stated > 0 {
        return Ok(stated);
    }
    if input.duration() > 0 {
        return Ok(time_base.micros_to_ticks(input.duration()));
    }

    let mut first = None;
    let mut end = 0;
    let mut packet = ffmpeg::Packet::empty();
    while let Ok(true) = raw::read_packet(input, &mut packet, "") {
        if packet.stream() == stream_index
            && let Some(pts) = packet.pts()
        {
            first.get_or_insert(pts);
            end = end.max(pts.saturating_add(packet.duration()));
        }
    }

    Ok(end.saturating_sub(first.unwrap_or(0)))
}
