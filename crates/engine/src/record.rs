use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Half a second of small pieces waits for a slow disk.
const QUEUED_PIECES: usize = 64;
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// An hour: a forgotten recording must not fill the disk.
const MAX_SECONDS: u64 = 60 * 60;
const BYTES_PER_SAMPLE: u32 = 2;
const HEADER_BYTES: u32 = 44;
const SPEECH_RATE: u32 = 16_000;
pub const MAX_SPEECH_SECONDS: u32 = 5 * 60;
/// 100 ms of 16 kHz PCM16.
const SPEECH_PIECE_BYTES: usize = 3_200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordFailure {
    NoMicrophone,
    /// The system refused to open it, for example without permission.
    Refused,
    /// It was there and went away; what was said until then is kept.
    Lost,
    /// The file cannot be written; what fitted is kept.
    Disk,
}

/// The microphone being recorded, until it is stopped or dropped.
pub struct Recording {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    worker: Option<JoinHandle<Result<(), RecordFailure>>>,
}

impl Recording {
    /// Into a WAV file. `path` must not exist yet.
    pub fn start(path: PathBuf) -> io::Result<Self> {
        Self::spawn(|stop, level| record(path, stop, level))
    }

    /// Speech for recognition: `on_piece` gets short pieces of mono PCM16 at 16 kHz, for five minutes
    /// at most. Nothing is written to the disk.
    pub fn start_speech(on_piece: impl FnMut(Vec<u8>) + Send + 'static) -> io::Result<Self> {
        Self::spawn(|stop, level| record_speech(stop, level, on_piece))
    }

    /// Opening the microphone takes a moment, so it happens on the thread that records.
    fn spawn(
        record: impl FnOnce(&AtomicBool, &Arc<AtomicU32>) -> Result<(), RecordFailure> + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let worker = std::thread::Builder::new().name("record".into()).spawn({
            let (stop, level) = (stop.clone(), level.clone());
            move || record(&stop, &level)
        })?;

        Ok(Self {
            stop,
            level,
            worker: Some(worker),
        })
    }

    /// The loudest sample of the last piece, 0 to 1.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// True once it has ended, by a failure or by the time limit.
    pub fn is_over(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Ends the recording. It waits for the thread that records and its disk.
    pub fn finish(mut self) -> Result<(), RecordFailure> {
        self.stop.store(true, Ordering::Relaxed);
        self.worker
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or(Err(RecordFailure::Refused))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Microphone {
    rate: u32,
    channels: u16,
    pieces: Receiver<Vec<f32>>,
    is_lost: Arc<AtomicBool>,
    // It records until it is dropped.
    _stream: cpal::Stream,
}

fn open_microphone(level: &Arc<AtomicU32>) -> Result<Microphone, RecordFailure> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or(RecordFailure::NoMicrophone)?;
    let config = device
        .default_input_config()
        .map_err(|error| opening_failed(&error))?
        .config();
    let (to_pieces, pieces) = sync_channel::<Vec<f32>>(QUEUED_PIECES);
    let is_lost = Arc::new(AtomicBool::new(false));

    let level = level.clone();
    let lost = is_lost.clone();
    let stream = device
        .build_input_stream(
            config,
            move |samples: &[f32], _| {
                let peak = samples.iter().fold(0.0f32, |most, s| most.max(s.abs()));
                level.store(peak.to_bits(), Ordering::Relaxed);
                // A full queue drops the piece: the sound thread of the system must not wait.
                let _ = to_pieces.try_send(samples.to_vec());
            },
            move |error| {
                tracing::warn!(%error, "sound input failed");
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
                ) {
                    lost.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|error| opening_failed(&error))?;
    stream.play().map_err(|error| opening_failed(&error))?;

    Ok(Microphone {
        rate: config.sample_rate,
        channels: config.channels,
        pieces,
        is_lost,
        _stream: stream,
    })
}

fn record(path: PathBuf, stop: &AtomicBool, level: &Arc<AtomicU32>) -> Result<(), RecordFailure> {
    let microphone = open_microphone(level)?;
    let is_lost = || microphone.is_lost.load(Ordering::Relaxed);
    write_wav(
        path,
        microphone.rate,
        microphone.channels,
        &microphone.pieces,
        || stop.load(Ordering::Relaxed) || is_lost(),
    )
    .map_err(|_| RecordFailure::Disk)?;

    if is_lost() {
        Err(RecordFailure::Lost)
    } else {
        Ok(())
    }
}

fn record_speech(
    stop: &AtomicBool,
    level: &Arc<AtomicU32>,
    mut on_piece: impl FnMut(Vec<u8>),
) -> Result<(), RecordFailure> {
    let microphone = open_microphone(level)?;
    let is_lost = || microphone.is_lost.load(Ordering::Relaxed);
    let until = Instant::now() + Duration::from_secs(MAX_SPEECH_SECONDS.into());
    let mut resampler = Resampler::new(microphone.rate);
    let mut piece = Vec::with_capacity(SPEECH_PIECE_BYTES);
    while Instant::now() < until && !stop.load(Ordering::Relaxed) && !is_lost() {
        let frames = match microphone.pieces.recv_timeout(LOOK_AGAIN) {
            Ok(frames) => frames,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                microphone.is_lost.store(true, Ordering::Relaxed);
                continue;
            }
        };
        for frame in frames.chunks_exact(microphone.channels.into()) {
            resampler.take(mean(frame), |sample| piece.extend(pcm(sample)));
            if piece.len() >= SPEECH_PIECE_BYTES {
                on_piece(std::mem::replace(
                    &mut piece,
                    Vec::with_capacity(SPEECH_PIECE_BYTES),
                ));
            }
        }
    }
    if !piece.is_empty() {
        on_piece(piece);
    }

    if is_lost() {
        Err(RecordFailure::Lost)
    } else {
        Ok(())
    }
}

/// To exactly 16 kHz: the mean of the samples that fall into one, or one repeated for several.
/// The phase goes on from piece to piece.
struct Resampler {
    rate: u32,
    phase: u32,
    sum: f32,
    count: u32,
}

impl Resampler {
    fn new(rate: u32) -> Self {
        Self {
            rate,
            phase: 0,
            sum: 0.0,
            count: 0,
        }
    }

    fn take(&mut self, sample: f32, mut out: impl FnMut(f32)) {
        self.sum += sample;
        self.count += 1;
        self.phase += SPEECH_RATE;
        if self.phase < self.rate {
            return;
        }
        let mean = self.sum / self.count as f32;
        while self.phase >= self.rate {
            self.phase -= self.rate;
            out(mean);
        }
        self.sum = 0.0;
        self.count = 0;
    }
}

fn mean(samples: &[f32]) -> f32 {
    samples.iter().sum::<f32>() / samples.len() as f32
}

fn pcm(sample: f32) -> [u8; BYTES_PER_SAMPLE as usize] {
    ((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes()
}

fn opening_failed(error: &cpal::Error) -> RecordFailure {
    tracing::warn!(%error, "cannot open the microphone");
    match error.kind() {
        cpal::ErrorKind::DeviceNotAvailable => RecordFailure::NoMicrophone,
        _ => RecordFailure::Refused,
    }
}

/// 16-bit PCM. The header is completed also after a failed write, so that what fitted plays.
fn write_wav(
    path: PathBuf,
    rate: u32,
    channels: u16,
    pieces: &Receiver<Vec<f32>>,
    is_done: impl Fn() -> bool,
) -> io::Result<()> {
    let mut file = BufWriter::new(File::create_new(path)?);
    file.write_all(&header(rate, channels, 0))?;
    let most = MAX_SECONDS * u64::from(rate) * u64::from(channels);
    let mut written = 0;

    let mut wrote = Ok(());
    while wrote.is_ok() && !is_done() && written < most {
        match pieces.recv_timeout(LOOK_AGAIN) {
            Ok(piece) => {
                for sample in piece {
                    wrote = wrote.and_then(|()| file.write_all(&pcm(sample)));
                    written += 1;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let flushed = file.flush();
    // Only what reached the file is named in the header.
    let mut file = file.into_parts().0;
    let length = file
        .metadata()?
        .len()
        .saturating_sub(u64::from(HEADER_BYTES));
    let block = u64::from(u32::from(channels) * BYTES_PER_SAMPLE);
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&header(rate, channels, (length / block * block) as u32))?;

    wrote.and(flushed)
}

fn header(rate: u32, channels: u16, data_bytes: u32) -> [u8; HEADER_BYTES as usize] {
    let block = channels * BYTES_PER_SAMPLE as u16;
    let mut header = [0; HEADER_BYTES as usize];
    let parts: [&[u8]; 13] = [
        b"RIFF",
        &(HEADER_BYTES - 8 + data_bytes).to_le_bytes(),
        b"WAVE",
        b"fmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(),
        &channels.to_le_bytes(),
        &rate.to_le_bytes(),
        &(rate * u32::from(block)).to_le_bytes(),
        &block.to_le_bytes(),
        &(8 * BYTES_PER_SAMPLE as u16).to_le_bytes(),
        b"data",
        &data_bytes.to_le_bytes(),
    ];
    let mut at = 0;
    for part in parts {
        header[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }

    header
}
