use std::fmt::Write as _;
use std::io::Read;

use crate::operation::MAX_TEXT_CHARS;
use crate::{Caption, CaptionId, CaptionWord, FrameRate};

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CAPTIONS: usize = 2_000;
const MICROS_PER_MILLI: i64 = 1_000;
const MICROS_PER_SECOND: i64 = 1_000_000;
const SECONDS_PER_MINUTE: i64 = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Ass,
}

#[derive(Debug)]
pub enum SubtitleError {
    Encoding,
    Invalid,
}

pub fn read_subtitles(
    file: impl Read,
    format: SubtitleFormat,
    rate: FrameRate,
    duration: i64,
) -> Result<(Vec<Caption>, bool), SubtitleError> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SubtitleError::Invalid)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(SubtitleError::Invalid);
    }

    let source = decode(&bytes).ok_or(SubtitleError::Encoding)?;
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    parse_subtitles(&source, format, rate, duration).ok_or(SubtitleError::Invalid)
}

fn parse_subtitles(
    source: &str,
    format: SubtitleFormat,
    rate: FrameRate,
    duration: i64,
) -> Option<(Vec<Caption>, bool)> {
    if source
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return None;
    }
    let source = source
        .split_inclusive('\n')
        .map(|line| if line.trim().is_empty() { "\n" } else { line })
        .collect::<String>();
    let (source, separator) = match format {
        SubtitleFormat::Ass => (source.split_once("[Events]")?.1, "\n"),
        SubtitleFormat::Vtt => {
            let (header, cues) = source.split_once("\n\n")?;
            if header.split_whitespace().next()? != "WEBVTT" {
                return None;
            }
            (cues, "\n\n")
        }
        SubtitleFormat::Srt => (source.as_str(), "\n\n"),
    };

    let mut captions = Vec::new();
    let mut was_cut = false;
    let mut count = 0;
    let video_end = rate.frames_to_micros(duration);
    for block in source
        .split(separator)
        .map(str::trim)
        .filter(|block| !block.is_empty())
    {
        let (start, end, text) = match format {
            SubtitleFormat::Ass => {
                let Some(dialogue) = block.strip_prefix("Dialogue:") else {
                    continue;
                };
                let fields: Vec<_> = dialogue.splitn(10, ',').collect();
                (
                    *fields.get(1)?,
                    fields.get(2)?.trim(),
                    fields
                        .get(9)?
                        .replace("\\N", "\n")
                        .replace("\\n", "\n")
                        .replace("\\h", " "),
                )
            }
            _ => {
                if format == SubtitleFormat::Vtt
                    && matches!(
                        block.split_whitespace().next()?,
                        "NOTE" | "STYLE" | "REGION"
                    )
                {
                    continue;
                }
                let (header, rest) = block.split_once('\n').unwrap_or((block, ""));
                let (timing, text) = if header.contains("-->") {
                    (header, rest)
                } else {
                    rest.split_once('\n').unwrap_or((rest, ""))
                };
                let (start, end) = timing.split_once("-->")?;
                (start, end.split_whitespace().next()?, text.to_owned())
            }
        };
        count += 1;
        if count > MAX_CAPTIONS || text.chars().count() > MAX_TEXT_CHARS {
            return None;
        }
        let start = timestamp(start.trim(), format)?;
        let end = timestamp(end, format)?;
        if end < start {
            return None;
        }
        let text = plain_text(&text, format);
        if end == start || text.is_empty() {
            continue;
        }

        was_cut |= end > video_end;
        if start >= video_end {
            continue;
        }
        let start = rate.nearest_frame(start).min(duration - 1);
        let end = rate
            .nearest_frame(end.min(video_end))
            .clamp(start + 1, duration);
        let duration = end - start;
        let word_count = text.split_whitespace().count() as i128;
        let words = text
            .split_whitespace()
            .enumerate()
            .map(|(index, word)| {
                let boundary =
                    |index: usize| (index as i128 * i128::from(duration) / word_count) as i64;
                CaptionWord {
                    start: boundary(index),
                    duration: boundary(index + 1) - boundary(index),
                    text: word.to_owned(),
                    is_key: false,
                }
            })
            .collect();
        captions.push(Caption {
            caption_id: CaptionId::new(),
            start,
            duration,
            text,
            look: None,
            style: None,
            words,
            anchor_music_id: None,
        });
    }
    captions.sort_by_key(|caption| caption.start);
    (count != 0).then_some((captions, was_cut))
}

fn decode(bytes: &[u8]) -> Option<String> {
    let (bytes, little_endian) = match bytes {
        [0xff, 0xfe, bytes @ ..] => (bytes, true),
        [0xfe, 0xff, bytes @ ..] => (bytes, false),
        _ => {
            return String::from_utf8(
                bytes
                    .strip_prefix(b"\xef\xbb\xbf")
                    .unwrap_or(bytes)
                    .to_vec(),
            )
            .ok();
        }
    };
    let (units, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    char::decode_utf16(units.iter().map(|&unit| {
        if little_endian {
            u16::from_le_bytes(unit)
        } else {
            u16::from_be_bytes(unit)
        }
    }))
    .collect::<Result<String, _>>()
    .ok()
}

fn timestamp(value: &str, format: SubtitleFormat) -> Option<i64> {
    let (separator, digits) = match format {
        SubtitleFormat::Srt => (',', 3),
        SubtitleFormat::Vtt => ('.', 3),
        SubtitleFormat::Ass => ('.', 2),
    };
    let (clock, fraction) = value.split_once(separator)?;
    if fraction.len() != digits
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b':' | b',' | b'.'))
    {
        return None;
    }
    let (clock, seconds) = clock.rsplit_once(':')?;
    let (hours, minutes) = match clock.split_once(':') {
        Some((hours, minutes)) => (hours.parse::<i64>().ok()?, minutes),
        None if format == SubtitleFormat::Vtt => (0, clock),
        None => return None,
    };
    let (minutes, seconds) = (minutes.parse::<i64>().ok()?, seconds.parse::<i64>().ok()?);
    if minutes >= SECONDS_PER_MINUTE || seconds >= SECONDS_PER_MINUTE {
        return None;
    }
    let seconds = hours
        .checked_mul(SECONDS_PER_MINUTE)?
        .checked_add(minutes)?
        .checked_mul(SECONDS_PER_MINUTE)?
        .checked_add(seconds)?;
    let fraction = fraction.parse::<i64>().ok()?;
    let unit = if format == SubtitleFormat::Ass {
        MICROS_PER_SECOND / 100
    } else {
        MICROS_PER_MILLI
    };
    seconds
        .checked_mul(MICROS_PER_SECOND)?
        .checked_add(fraction * unit)
}

fn plain_text(mut text: &str, format: SubtitleFormat) -> String {
    let mut plain = String::new();
    while let Some(index) = text.find(if format == SubtitleFormat::Ass {
        &['<', '{'][..]
    } else {
        &['<'][..]
    }) {
        let (before, tag) = text.split_at(index);
        plain.push_str(before);
        let end = if tag.starts_with("{\\") { '}' } else { '>' };
        let is_tag = tag.starts_with("{\\")
            || (tag.starts_with('<')
                && tag
                    .as_bytes()
                    .get(1)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'/'));
        if is_tag && let Some((_, rest)) = tag.split_once(end) {
            text = rest;
        } else {
            plain.push(if tag.starts_with('<') { '<' } else { '{' });
            text = &tag[1..];
        }
    }
    plain.push_str(text);
    let plain = plain.trim();
    if format == SubtitleFormat::Vtt {
        plain
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    } else {
        plain.to_owned()
    }
}

pub fn write_subtitles(captions: &[Caption], rate: FrameRate, is_vtt: bool) -> String {
    let mut subtitles = if is_vtt {
        "WEBVTT\n\n".to_owned()
    } else {
        String::new()
    };
    let separator = if is_vtt { '.' } else { ',' };
    let clock = |frame| {
        let ms = rate.frames_to_micros(frame) / MICROS_PER_MILLI;
        let sec = ms / MICROS_PER_MILLI;
        let min = sec / SECONDS_PER_MINUTE;
        let (hours, min, sec, ms) = (
            min / SECONDS_PER_MINUTE,
            min % SECONDS_PER_MINUTE,
            sec % SECONDS_PER_MINUTE,
            ms % MICROS_PER_MILLI,
        );
        format!("{hours:02}:{min:02}:{sec:02}{separator}{ms:03}")
    };
    for (index, caption) in captions.iter().enumerate() {
        if !is_vtt {
            let _ = writeln!(subtitles, "{}", index + 1);
        }
        let text = caption
            .text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let text = if is_vtt {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            text
        };
        let _ = writeln!(
            subtitles,
            "{} --> {}\n{text}\n",
            clock(caption.start),
            clock(caption.start + caption.duration)
        );
    }
    subtitles
}
