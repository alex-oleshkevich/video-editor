use std::sync::atomic::AtomicBool;

use anyhow::Result;
use editor_core::TimeBase;
use editor_speech::{SPEECH_RATE, SpeechOptions, Transcriber, Transcript};
use ffmpeg::ChannelLayout;
use ffmpeg::format::{Sample, sample};
use ffmpeg::frame;
use ffmpeg_next as ffmpeg;

use super::measure::BLOCK;
use crate::audio::SAMPLE_RATE;
use crate::raw::Resampler;

/// Gives the sound of a source to the speech library in the form it takes.
pub(super) struct Listener<'a> {
    transcriber: Transcriber<'a>,
    resampler: Option<Resampler>,
    stereo: Vec<f32>,
    mono: Vec<f32>,
}

impl<'a> Listener<'a> {
    pub(super) fn new(options: &SpeechOptions<'a>, cancel: &'a AtomicBool) -> Result<Self> {
        Ok(Self {
            transcriber: Transcriber::new(options, cancel)?,
            resampler: None,
            stereo: Vec::new(),
            mono: Vec::new(),
        })
    }

    /// Takes a block of the source's sound, stereo at 48 kHz.
    pub(super) fn push(&mut self, block: &[f32]) -> Result<()> {
        let mut input = frame::Audio::new(
            Sample::F32(sample::Type::Packed),
            BLOCK,
            ChannelLayout::STEREO,
        );
        input.set_rate(SAMPLE_RATE);
        for (target, pair) in input
            .plane_mut::<(f32, f32)>(0)
            .iter_mut()
            .zip(block.as_chunks::<2>().0)
        {
            *target = (pair[0], pair[1]);
        }
        let resampler = match &mut self.resampler {
            Some(resampler) => resampler,
            slot => slot.insert(Resampler::new(&input, SPEECH_RATE)?),
        };

        self.stereo.clear();
        resampler.convert(Some(&input), &mut self.stereo)?;
        self.pass_on()
    }

    pub(super) fn finish(mut self, time_base: TimeBase) -> Result<Transcript> {
        if let Some(resampler) = &mut self.resampler {
            self.stereo.clear();
            resampler.convert(None, &mut self.stereo)?;
            self.pass_on()?;
        }

        self.transcriber.finish(time_base)
    }

    fn pass_on(&mut self) -> Result<()> {
        let pairs = self.stereo.as_chunks::<2>().0;
        self.mono.clear();
        self.mono
            .extend(pairs.iter().map(|pair| (pair[0] + pair[1]) * 0.5));

        self.transcriber.push(&self.mono)
    }
}
