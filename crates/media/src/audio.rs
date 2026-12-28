use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
use editor_core::TimeBase;
use ffmpeg::format::context::Input;
use ffmpeg::{codec, decoder, frame};
use ffmpeg_next as ffmpeg;

use crate::analysis::level_db;
use crate::probe;
use crate::raw::{Resampler, read_packet};

/// Stereo f32, interleaved.
pub const SAMPLE_RATE: u32 = 48_000;
pub const PEAKS_PER_SECOND: u32 = 50;
const LEVELS_PER_SECOND: u32 = 100;

// A break in the timestamps longer than this is not filled with silence.
const MAX_GAP: i64 = 60 * SAMPLE_RATE as i64;
// Smaller differences are rounding in the timestamps.
const MIN_GAP: i64 = SAMPLE_RATE as i64 / 50;
// A day of sound; a file with broken timestamps cannot ask for more.
const MAX_PEAKS: usize = 24 * 3600 * PEAKS_PER_SECOND as usize;
const MAX_LEVELS: usize = 24 * 3600 * LEVELS_PER_SECOND as usize;
// Decoding starts this far before a seek target, so the first samples are whole.
const PREROLL_MICROS: i64 = 100_000;

// A position counts sample pairs from the first picture (or first sound).
pub(crate) struct AudioReader {
    name: String,
    input: Input,
    stream_index: usize,
    codec: decoder::Audio,
    time_base: TimeBase,
    origin_micros: i64,
    resampler: Option<Resampler>,
    /// Samples from `position` on.
    buffer: Vec<f32>,
    position: i64,
    /// Sample pairs still to drop from what is decoded next.
    skip: i64,
    /// Whether the timestamps have placed the buffer since the last seek.
    is_placed: bool,
    is_ended: bool,
}

impl AudioReader {
    /// `None` when the file has no sound.
    pub(crate) fn open(path: &Path) -> Result<Option<Self>> {
        let name = probe::file_name(path);
        let input = probe::open_input(path)?;
        let Some(stream) = probe::audio_stream(&input) else {
            return Ok(None);
        };

        let origin_micros =
            match probe::video_stream(&input).or_else(|| probe::audio_stream(&input)) {
                Some(first) if first.start_time() != ffmpeg::ffi::AV_NOPTS_VALUE => {
                    probe::time_base(&first)?.ticks_to_micros(first.start_time())
                }
                _ => 0,
            };
        let codec = codec::Context::from_parameters(stream.parameters())
            .and_then(|context| context.decoder().audio())
            .with_context(|| format!("cannot decode the sound of {name}"))?;

        let (stream_index, time_base) = (stream.index(), probe::time_base(&stream)?);

        Ok(Some(Self {
            stream_index,
            time_base,
            origin_micros,
            codec,
            name,
            input,
            resampler: None,
            buffer: Vec::new(),
            position: 0,
            skip: 0,
            is_placed: false,
            is_ended: false,
        }))
    }

    pub(crate) fn seek(&mut self, position: i64) -> Result<()> {
        let source_micros = (i128::from(position) * 1_000_000 / i128::from(SAMPLE_RATE)) as i64;
        let micros = self
            .origin_micros
            .saturating_add(source_micros)
            .saturating_sub(PREROLL_MICROS);

        // mp3 refuses a bound before its first packet; then any landing place will do.
        if self.input.seek(micros, ..micros).is_err() {
            self.input
                .seek(micros, ..)
                .with_context(|| format!("cannot seek in {}", self.name))?;
        }
        self.codec.flush();
        self.resampler = None;
        self.buffer.clear();
        self.position = position;
        self.skip = 0;
        self.is_placed = false;
        self.is_ended = false;

        Ok(())
    }

    /// Fills `samples` from the current position and returns how many sample pairs the file had.
    pub(crate) fn read(&mut self, samples: &mut [f32]) -> Result<usize> {
        while self.buffer.len() < samples.len() && !self.is_ended {
            self.decode()?;
        }

        let count = samples.len().min(self.buffer.len());
        samples[..count].copy_from_slice(&self.buffer[..count]);
        samples[count..].fill(0.0);
        self.buffer.drain(..count);
        self.position += count as i64 / 2;

        Ok(count / 2)
    }

    fn decode(&mut self) -> Result<()> {
        let mut decoded = frame::Audio::empty();

        match self.codec.receive_frame(&mut decoded) {
            Ok(()) => self.append(&decoded),
            Err(ffmpeg::Error::Eof) => {
                if let Some(resampler) = &mut self.resampler {
                    resampler.convert(None, &mut self.buffer)?;
                }
                self.is_ended = true;
                Ok(())
            }
            Err(ffmpeg::Error::Other {
                errno: ffmpeg::error::EAGAIN,
            }) => self.feed(),
            // A broken packet costs its own samples only.
            Err(ffmpeg::Error::InvalidData) => Ok(()),
            Err(error) => Err(anyhow!(error))
                .with_context(|| format!("cannot decode the sound of {}", self.name)),
        }
    }

    fn feed(&mut self) -> Result<()> {
        let mut packet = ffmpeg::Packet::empty();

        loop {
            if !read_packet(&mut self.input, &mut packet, &self.name)? {
                self.codec.send_eof()?;
                return Ok(());
            }
            if packet.stream() == self.stream_index {
                match self.codec.send_packet(&packet) {
                    Ok(()) | Err(ffmpeg::Error::InvalidData) => return Ok(()),
                    Err(error) => {
                        return Err(anyhow!(error))
                            .with_context(|| format!("cannot decode the sound of {}", self.name));
                    }
                }
            }
        }
    }

    fn append(&mut self, decoded: &frame::Audio) -> Result<()> {
        let expected = self.position + self.buffer.len() as i64 / 2 - self.skip;
        if let Some(pts) = decoded.timestamp().or_else(|| decoded.pts()) {
            let micros = self
                .time_base
                .ticks_to_micros(pts)
                .saturating_sub(self.origin_micros);
            let start = (i128::from(micros) * i128::from(SAMPLE_RATE) / 1_000_000) as i64;
            let gap = start.saturating_sub(expected);

            if !self.is_placed {
                // The first sound after a seek is placed exactly; a late start is silence.
                let target = self.position;
                let silence = start.saturating_sub(target).clamp(0, MAX_GAP);
                self.buffer.resize(silence as usize * 2, 0.0);
                self.skip = target.saturating_sub(start).max(0);
                self.is_placed = true;
            } else if gap > MIN_GAP && gap <= MAX_GAP {
                self.buffer
                    .resize(self.buffer.len() + gap as usize * 2, 0.0);
            }
        }

        let resampler = match &mut self.resampler {
            Some(resampler) if resampler.accepts(decoded) => resampler,
            slot => slot.insert(Resampler::new(decoded, SAMPLE_RATE)?),
        };

        let start = self.buffer.len();
        resampler.convert(Some(decoded), &mut self.buffer)?;

        let skipped = (self.skip as usize).min((self.buffer.len() - start) / 2);
        self.buffer.drain(start..start + skipped * 2);
        self.skip -= skipped as i64;

        Ok(())
    }
}

/// The level of each hundredth of a second of the sound, in dB of full scale. It decodes the
/// whole file. Empty for a file without sound.
pub fn levels(path: &Path) -> Result<Vec<f32>> {
    let Some(mut reader) = AudioReader::open(path)? else {
        return Ok(Vec::new());
    };

    let mut block = vec![0.0; (SAMPLE_RATE / LEVELS_PER_SECOND) as usize * 2];
    let mut mono = vec![0.0; block.len() / 2];
    let mut levels = Vec::new();
    while levels.len() < MAX_LEVELS && reader.read(&mut block)? > 0 {
        for (sample, pair) in mono.iter_mut().zip(block.as_chunks::<2>().0) {
            *sample = (pair[0] + pair[1]) * 0.5;
        }
        levels.push(level_db(&mono));
    }

    Ok(levels)
}

/// The loudest sample in each fiftieth of a second, 0 to 255. Empty for a file without sound.
pub fn waveform(path: &Path) -> Result<Vec<u8>> {
    let Some(mut reader) = AudioReader::open(path)? else {
        return Ok(Vec::new());
    };

    let mut bucket = vec![0.0; (SAMPLE_RATE / PEAKS_PER_SECOND) as usize * 2];
    let mut peaks = Vec::new();
    while peaks.len() < MAX_PEAKS {
        let count = reader.read(&mut bucket)?;
        if count == 0 {
            break;
        }

        let peak = bucket[..count * 2]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        peaks.push((peak.min(1.0) * f32::from(u8::MAX)).round() as u8);
    }

    Ok(peaks)
}
