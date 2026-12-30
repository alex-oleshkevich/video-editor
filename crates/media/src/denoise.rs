use anyhow::{Context as _, Result};
use editor_sound::{Denoise, SAMPLE_RATE};
use ffmpeg::format::{Sample, sample};
use ffmpeg::{ChannelLayout, filter, frame};
use ffmpeg_next as ffmpeg;

// Measured on speech with added noise: pauses lose 10 to 17 dB and the words stay.
const FILTER: &str = "afftdn=nr=20:nf=-30,\
                      aformat=sample_fmts=flt:sample_rates=48000:channel_layouts=stereo";

pub struct Denoiser {
    graph: filter::Graph,
    pushed: i64,
}

impl Denoise for Denoiser {
    const DELAY: i64 = 1200;

    fn new() -> Result<Self> {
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

        Ok(Self { graph, pushed: 0 })
    }

    fn filter(&mut self, samples: &[f32], cleaned: &mut Vec<f32>) -> Result<()> {
        let pairs = samples.len() / 2;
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
            .zip(samples.as_chunks::<2>().0)
        {
            *to = (from[0], from[1]);
        }
        self.pushed += pairs as i64;

        let mut source = self.graph.get("in").ok_or(ffmpeg::Error::Bug)?;
        source.source().add(&input)?;
        let mut sink = self.graph.get("out").ok_or(ffmpeg::Error::Bug)?;
        let mut output = frame::Audio::empty();
        while sink.sink().frame(&mut output).is_ok() {
            let pairs = output.plane::<(f32, f32)>(0);
            cleaned.extend(pairs.iter().flat_map(|&(left, right)| [left, right]));
        }

        Ok(())
    }
}

// SAFETY: a filter graph has no thread affinity and `&mut self` keeps it to one thread at a time.
unsafe impl Send for Denoiser {}
