use std::path::Path;

use anyhow::{Context as _, Result};
use ffmpeg::format::{Sample, sample};
use ffmpeg::{ChannelLayout, filter, frame};
use ffmpeg_next as ffmpeg;

use crate::audio::SAMPLE_RATE;
use crate::stretch::Stretched;

// Measured on speech with added noise: pauses lose 10 to 17 dB and the words stay.
const FILTER: &str = "afftdn=nr=20:nf=-30,\
                      aformat=sample_fmts=flt:sample_rates=48000:channel_layouts=stereo";
/// The filter gives each sample back this many sample pairs late.
const DELAY: i64 = 1200;
/// The filter hears this much before the first sample that is used.
const PREROLL: i64 = SAMPLE_RATE as i64;
// A start on this grid gives the filter the same blocks after a seek as from the beginning.
const GRID: i64 = SAMPLE_RATE as i64 / 10;
const CHUNK_PAIRS: usize = 4096;

/// The sound of one source from a position on, cleaned of steady noise when asked.
pub(crate) struct SourceSound {
    reader: Stretched,
    denoiser: Option<Denoiser>,
}

struct Denoiser {
    graph: filter::Graph,
    ready: Vec<f32>,
    /// Sample pairs of the warm-up and of the delay that are still to drop.
    skip: i64,
    chunk: Vec<f32>,
    pushed: i64,
}

impl SourceSound {
    /// `None` when the file has no sound. `position` counts like the positions of the reader,
    /// `offset` sample pairs after `source_micros`.
    pub fn open(
        path: &Path,
        speed_percent: u32,
        (source_micros, offset): (i64, i64),
        is_denoised: bool,
    ) -> Result<Option<Self>> {
        let Some(mut reader) = Stretched::open(path, speed_percent)? else {
            return Ok(None);
        };
        let position = reader.position_of(source_micros) + offset;
        if !is_denoised {
            reader.seek(position)?;
            return Ok(Some(Self {
                reader,
                denoiser: None,
            }));
        }

        let start = (position - PREROLL).max(0) / GRID * GRID;
        reader.seek(start)?;

        Ok(Some(Self {
            reader,
            denoiser: Some(Denoiser::new(position - start + DELAY)?),
        }))
    }

    /// Fills `samples` with what comes next; silence after the end.
    pub fn read(&mut self, samples: &mut [f32]) -> Result<()> {
        let Some(denoiser) = &mut self.denoiser else {
            self.reader.read(samples)?;
            return Ok(());
        };

        while denoiser.ready.len() < samples.len() {
            self.reader.read(&mut denoiser.chunk)?;
            denoiser.filter().context("cannot remove noise")?;
        }
        samples.copy_from_slice(&denoiser.ready[..samples.len()]);
        denoiser.ready.drain(..samples.len());

        Ok(())
    }
}

impl Denoiser {
    fn new(skip: i64) -> Result<Self> {
        let mut graph = filter::Graph::new();
        let input = format!(
            "sample_rate={SAMPLE_RATE}:sample_fmt=flt:channel_layout=stereo:time_base=1/{SAMPLE_RATE}"
        );
        let buffer = filter::find("abuffer").context("FFmpeg has no audio buffer")?;
        let sink = filter::find("abuffersink").context("FFmpeg has no audio sink")?;
        graph.add(&buffer, "in", &input)?;
        graph.add(&sink, "out", "")?;
        graph.output("in", 0)?.input("out", 0)?.parse(FILTER)?;
        graph.validate().context("cannot remove noise")?;

        Ok(Self {
            graph,
            ready: Vec::new(),
            skip,
            chunk: vec![0.0; CHUNK_PAIRS * 2],
            pushed: 0,
        })
    }

    /// Passes the chunk through and keeps what comes out.
    fn filter(&mut self) -> Result<(), ffmpeg::Error> {
        let pairs = self.chunk.len() / 2;
        let mut input = frame::Audio::new(
            Sample::F32(sample::Type::Packed),
            pairs,
            ChannelLayout::STEREO,
        );
        input.set_rate(SAMPLE_RATE);
        input.set_pts(Some(self.pushed));
        for (to, from) in input
            .plane_mut::<(f32, f32)>(0)
            .iter_mut()
            .zip(self.chunk.as_chunks::<2>().0)
        {
            *to = (from[0], from[1]);
        }
        self.pushed += pairs as i64;

        let mut source = self.graph.get("in").ok_or(ffmpeg::Error::Bug)?;
        source.source().add(&input)?;
        let mut sink = self.graph.get("out").ok_or(ffmpeg::Error::Bug)?;
        let mut output = frame::Audio::empty();
        while sink.sink().frame(&mut output).is_ok() {
            let cleaned = output.plane::<(f32, f32)>(0);
            let dropped = (self.skip.max(0) as usize).min(cleaned.len());
            self.skip -= dropped as i64;
            self.ready
                .extend(cleaned[dropped..].iter().flat_map(|&(l, r)| [l, r]));
        }

        Ok(())
    }
}

// SAFETY: a filter graph has no thread affinity and `&mut self` keeps it to one thread at a time.
unsafe impl Send for Denoiser {}
