use std::path::Path;

use anyhow::{Context as _, Result};
use ffmpeg::format::context::{Input, Output};
use ffmpeg::{Rational, codec, encoder, format, media};
use ffmpeg_next as ffmpeg;

use crate::probe::open_input;

const MICROS_PER_SECOND: i128 = 1_000_000;

struct Track {
    input: Input,
    index: usize,
    time_base: Rational,
    start: i64,
    length_micros: i64,
}

fn micros(ticks: i64, time_base: Rational) -> i64 {
    let micros = i128::from(ticks) * i128::from(time_base.numerator()) * MICROS_PER_SECOND;
    (micros / i128::from(time_base.denominator().max(1))) as i64
}

fn track(path: &Path, kind: media::Type, output: &mut Output) -> Result<Option<Track>> {
    let input = open_input(path)?;
    let Some(stream) = input.streams().best(kind) else {
        return Ok(None);
    };
    output
        .add_stream(encoder::find(codec::Id::None))?
        .set_parameters(stream.parameters());

    let time_base = stream.time_base();
    let length = micros(stream.duration(), time_base);
    let track = Track {
        index: stream.index(),
        time_base,
        start: stream.start_time().max(0),
        length_micros: if length > 0 { length } else { input.duration() },
        input,
    };

    Ok(Some(track))
}

fn copy(mut track: Track, output: &mut Output, to_index: usize, end_micros: i64) -> Result<()> {
    let to_base = output
        .stream(to_index)
        .context("the stream is gone")?
        .time_base();

    for (stream, mut packet) in track.input.packets() {
        if stream.index() != track.index {
            continue;
        }
        packet.set_pts(packet.pts().map(|pts| pts - track.start));
        packet.set_dts(packet.dts().map(|dts| dts - track.start));
        if micros(packet.pts().unwrap_or(0), track.time_base) >= end_micros {
            continue;
        }
        packet.rescale_ts(track.time_base, to_base);
        packet.set_position(-1);
        packet.set_stream(to_index);
        packet.write_interleaved(output)?;
    }

    Ok(())
}

/// A new MP4 with the picture of one file and the sound of another, as long as the picture.
pub fn with_sound_of(picture: &Path, sound: &Path, to: &Path) -> Result<()> {
    let to = to.to_str().context("the path is not text")?;
    let mut output = format::output_as(&format!("file:{to}"), "mp4")?;
    let picture = track(picture, media::Type::Video, &mut output)?.context("no picture")?;
    let sound = track(sound, media::Type::Audio, &mut output)?;
    output.write_header()?;

    let length = picture.length_micros;
    copy(picture, &mut output, 0, i64::MAX)?;
    if let Some(sound) = sound {
        copy(sound, &mut output, 1, length)?;
    }
    output.write_trailer()?;

    Ok(())
}
