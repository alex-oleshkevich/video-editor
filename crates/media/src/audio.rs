use std::ops::Range;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
use editor_core::{MediaId, TimeBase};
pub use editor_sound::{PEAKS_PER_SECOND, SAMPLE_RATE};
use editor_sound::{SoundBuffer, SoundFile};
use editor_speech::level_db;
use ffmpeg::format::context::Input;
use ffmpeg::{codec, decoder, frame};
use ffmpeg_next as ffmpeg;

use crate::analysis::Analysis;
use crate::denoise::Denoiser;
use crate::probe;
use crate::raw::{Resampler, read_packet};

const LEVELS_PER_SECOND: u32 = 100;

// A day of sound; a file with broken timestamps cannot ask for more.
const MAX_LEVELS: usize = 24 * 3600 * LEVELS_PER_SECOND as usize;
// Decoding starts this far before a seek target, so the first samples are whole.
const PREROLL_MICROS: i64 = 100_000;

pub struct AudioReader {
    name: String,
    input: Input,
    stream_index: usize,
    codec: decoder::Audio,
    time_base: TimeBase,
    origin_micros: i64,
    resampler: Option<Resampler>,
    buffer: SoundBuffer,
    is_ended: bool,
}

impl SoundFile for AudioReader {
    type Denoiser = Denoiser;

    fn open(path: &Path) -> Result<Option<Self>> {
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
            buffer: SoundBuffer::default(),
            is_ended: false,
        }))
    }

    fn seek(&mut self, position: i64) -> Result<()> {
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
        self.buffer = SoundBuffer::at(position);
        self.is_ended = false;

        Ok(())
    }

    fn read(&mut self, samples: &mut [f32]) -> Result<usize> {
        while self.buffer.ready() < samples.len() && !self.is_ended {
            self.decode()?;
        }

        Ok(self.buffer.take(samples))
    }

    fn words(project_dir: &Path, media_id: MediaId, source: &Path) -> Option<Vec<Range<i64>>> {
        let analysis = Analysis::load_for_source(project_dir, media_id, source)?;
        let micros = |tick| analysis.time_base.ticks_to_micros(tick);
        let words = analysis.transcript.as_ref()?.words.iter();

        Some(
            words
                .map(|word| micros(word.start)..micros(word.end))
                .collect(),
        )
    }
}

impl AudioReader {
    fn decode(&mut self) -> Result<()> {
        let mut decoded = frame::Audio::empty();

        match self.codec.receive_frame(&mut decoded) {
            Ok(()) => self.append(&decoded),
            Err(ffmpeg::Error::Eof) => {
                if let Some(resampler) = &mut self.resampler {
                    self.buffer
                        .add(None, |buffer| Ok(resampler.convert(None, buffer)?))?;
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
        let micros = decoded
            .timestamp()
            .or_else(|| decoded.pts())
            .map(|pts| self.time_base.ticks_to_micros(pts))
            .map(|micros| micros.saturating_sub(self.origin_micros));
        let resampler = match &mut self.resampler {
            Some(resampler) if resampler.accepts(decoded) => resampler,
            slot => slot.insert(Resampler::new(decoded, SAMPLE_RATE)?),
        };

        self.buffer.add(micros, |buffer| {
            Ok(resampler.convert(Some(decoded), buffer)?)
        })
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
    editor_sound::waveform::<AudioReader>(path)
}
