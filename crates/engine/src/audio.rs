use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::time::Instant;

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use editor_core::{Project, TransitionKind, VideoId};
use editor_media::{AudioMixer, SAMPLE_RATE};

const CHANNELS: u16 = 2;
const BLOCK_SAMPLES: usize = 1024 * CHANNELS as usize;
/// About 85 ms of sound ready ahead.
const QUEUED_BLOCKS: usize = 4;
const NANOS_PER_SECOND: i64 = 1_000_000_000;
/// The device asks for sound in uneven steps, so the clock follows it slowly.
const CLOCK_SMOOTHING: i64 = 16;

/// The time since the first audible sample. The picture follows it.
#[derive(Clone)]
pub struct Clock {
    base: Instant,
    started_nanos: Arc<AtomicI64>,
}

impl Clock {
    pub fn start_now() -> Self {
        Self {
            base: Instant::now(),
            started_nanos: Arc::new(AtomicI64::new(0)),
        }
    }

    pub fn micros(&self) -> i64 {
        let now = self.base.elapsed().as_nanos() as i64;
        (now - self.started_nanos.load(Ordering::Relaxed)).max(0) / 1000
    }

    fn correct(&self, played_nanos: i64, is_first: bool) {
        let measured = self.base.elapsed().as_nanos() as i64 - played_nanos;
        let started = self.started_nanos.load(Ordering::Relaxed);
        let next = if is_first {
            measured
        } else {
            started + (measured - started) / CLOCK_SMOOTHING
        };

        self.started_nanos.store(next, Ordering::Relaxed);
    }
}

/// Plays the sound from a frame until it is dropped.
pub struct AudioRun {
    _stream: cpal::Stream,
    pub clock: Clock,
}

impl AudioRun {
    pub fn start(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        from_frame: i64,
    ) -> Result<Self> {
        let mut mixer = AudioMixer::new(&folder, project, video_id)?;
        mixer.seek(from_frame)?;

        Self::play(mixer)
    }

    fn play(mixer: AudioMixer) -> Result<Self> {
        let (ready, to_play) = sync_channel(QUEUED_BLOCKS);
        let (played, to_reuse) = sync_channel(QUEUED_BLOCKS * 2);
        std::thread::Builder::new()
            .name("audio-mixer".into())
            .spawn(move || mix(mixer, &ready, &to_reuse))?;

        let clock = Clock::start_now();
        let mut speaker = Speaker {
            to_play,
            played,
            block: Vec::new(),
            position: 0,
            played_frames: 0,
            clock: clock.clone(),
        };
        let stream = open_output(move |samples, info| speaker.play(samples, info))?;
        stream.play()?;

        Ok(Self {
            _stream: stream,
            clock,
        })
    }
}

/// One sound file by itself, from its start until the value is dropped.
pub struct FileSound {
    _stop: Sender<()>,
}

impl FileSound {
    pub fn play(path: PathBuf) -> Result<Self> {
        Self::start(AudioMixer::of_file(path))
    }

    /// The sound of a transition, to hear before it is chosen.
    pub fn swoosh(kind: TransitionKind, micros: i64) -> Result<Self> {
        Self::start(AudioMixer::of_swoosh(kind, micros))
    }

    // The stream stays on the thread that made it, and opening the device may take seconds.
    fn start(mixer: AudioMixer) -> Result<Self> {
        let (stop, stopped) = channel::<()>();
        std::thread::Builder::new()
            .name("file-sound".into())
            .spawn(move || match AudioRun::play(mixer) {
                Ok(_run) => {
                    let _ = stopped.recv();
                }
                Err(error) => tracing::warn!(%error, "cannot play a sound"),
            })?;

        Ok(Self { _stop: stop })
    }
}

fn open_output(
    play: impl FnMut(&mut [f32], &cpal::OutputCallbackInfo) + Send + 'static,
) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .context("no sound output")?;
    let config = cpal::StreamConfig {
        channels: CHANNELS,
        sample_rate: SAMPLE_RATE,
        buffer_size: cpal::BufferSize::Default,
    };

    Ok(device.build_output_stream(
        config,
        play,
        |error| tracing::warn!(%error, "sound output failed"),
        None,
    )?)
}

/// The system reads its sound libraries from the disk at the first opening, which can take
/// seconds on a busy disk. The first playback must not wait for that.
pub fn warm_up_output() {
    let opening = std::thread::Builder::new()
        .name("audio-warm-up".into())
        .spawn(|| {
            let _ = open_output(|samples, _| samples.fill(0.0));
        });
    if let Err(error) = opening {
        tracing::warn!(%error, "cannot prepare the sound output");
    }
}

/// Ends when the stream is dropped: then nobody takes the blocks.
fn mix(mut mixer: AudioMixer, ready: &SyncSender<Vec<f32>>, to_reuse: &Receiver<Vec<f32>>) {
    loop {
        let mut block = to_reuse.try_recv().unwrap_or_default();
        block.resize(BLOCK_SAMPLES, 0.0);

        if let Err(error) = mixer.fill(&mut block) {
            tracing::warn!(%error, "sound mixing failed");
            block.fill(0.0);
        }
        if ready.send(block).is_err() {
            return;
        }
    }
}

/// Runs on the sound thread of the system, so it must not wait or allocate.
struct Speaker {
    to_play: Receiver<Vec<f32>>,
    played: SyncSender<Vec<f32>>,
    block: Vec<f32>,
    position: usize,
    played_frames: i64,
    clock: Clock,
}

impl Speaker {
    fn play(&mut self, samples: &mut [f32], info: &cpal::OutputCallbackInfo) {
        let timestamp = info.timestamp();
        let latency = timestamp
            .playback
            .duration_since(timestamp.callback)
            .as_nanos() as i64;
        let played_nanos = self.played_frames * NANOS_PER_SECOND / i64::from(SAMPLE_RATE);
        self.clock
            .correct(played_nanos - latency, self.played_frames == 0);

        for sample in samples.iter_mut() {
            if self.position == self.block.len() {
                let Ok(next) = self.to_play.try_recv() else {
                    *sample = 0.0;
                    continue;
                };
                let _ = self
                    .played
                    .try_send(std::mem::replace(&mut self.block, next));
                self.position = 0;
            }

            *sample = self.block[self.position];
            self.position += 1;
        }
        self.played_frames += (samples.len() / usize::from(CHANNELS)) as i64;
    }
}
