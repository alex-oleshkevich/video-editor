use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Half a second of small pieces waits for a slow disk.
const QUEUED_PIECES: usize = 64;
const LOOK_AGAIN: Duration = Duration::from_millis(20);
/// An hour: a forgotten recording must not fill the disk.
const MAX_SECONDS: u64 = 60 * 60;
const BYTES_PER_SAMPLE: u32 = 2;
const SPEECH_RATE: u32 = 16_000;
const SPEECH_SECONDS: u64 = 5 * 60;
const SHORTEST_SPEECH_PARTS_OF_A_SECOND: u32 = 3;
// 1% of full scale: nothing louder than this is not worth paying for.
const SILENT_PEAK: u16 = 328;
const HEADER_BYTES: u32 = 44;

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

/// The microphone being written into a WAV file, until it is stopped or dropped.
pub struct Recording {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    worker: Option<JoinHandle<Result<(), RecordFailure>>>,
}

impl Recording {
    /// Opening the microphone takes a moment, so it happens on the thread that records.
    /// `path` must not exist yet.
    pub fn start(path: PathBuf) -> io::Result<Self> {
        Self::start_as(path, false)
    }

    /// For speech recognition: mono, 16 kHz at most, five minutes at most.
    pub fn start_speech(path: PathBuf) -> io::Result<Self> {
        Self::start_as(path, true)
    }

    fn start_as(path: PathBuf, is_speech: bool) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0));
        let worker = std::thread::Builder::new().name("record".into()).spawn({
            let (stop, level) = (stop.clone(), level.clone());
            move || record(path, &stop, &level, is_speech)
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

    /// Ends the recording and closes its file. It waits for the disk.
    pub fn finish(mut self) -> Result<(), RecordFailure> {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.take().map_or(Ok(()), |worker| {
            worker.join().unwrap_or(Err(RecordFailure::Refused))
        })
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn record(
    path: PathBuf,
    stop: &AtomicBool,
    level: &Arc<AtomicU32>,
    is_speech: bool,
) -> Result<(), RecordFailure> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or(RecordFailure::NoMicrophone)?;
    let config = device
        .default_input_config()
        .map_err(|error| opening_failed(&error))?
        .config();
    let (pieces, to_write) = sync_channel::<Vec<f32>>(QUEUED_PIECES);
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
                let _ = pieces.try_send(samples.to_vec());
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

    let is_done = || stop.load(Ordering::Relaxed) || is_lost.load(Ordering::Relaxed);
    let written = if is_speech {
        let mut mono = Mono::new(config.channels, config.sample_rate);
        let format = (mono.to, 1, SPEECH_SECONDS);
        let convert = |piece: Vec<f32>| mono.take(&piece);
        write_wav(path, format, &to_write, convert, is_done)
    } else {
        let format = (config.sample_rate, config.channels, MAX_SECONDS);
        write_wav(path, format, &to_write, |piece| piece, is_done)
    };
    written.map_err(|_| RecordFailure::Disk)?;

    if is_lost.load(Ordering::Relaxed) {
        Err(RecordFailure::Lost)
    } else {
        Ok(())
    }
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
    (rate, channels, max_seconds): (u32, u16, u64),
    pieces: &Receiver<Vec<f32>>,
    mut convert: impl FnMut(Vec<f32>) -> Vec<f32>,
    is_done: impl Fn() -> bool,
) -> io::Result<()> {
    let mut file = BufWriter::new(File::create_new(path)?);
    file.write_all(&header(rate, channels, 0))?;
    let most = max_seconds * u64::from(rate) * u64::from(channels);
    let mut written = 0;

    let mut wrote = Ok(());
    while wrote.is_ok() && !is_done() && written < most {
        match pieces.recv_timeout(LOOK_AGAIN) {
            Ok(piece) => {
                for sample in convert(piece) {
                    let sample = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                    wrote = wrote.and_then(|()| file.write_all(&sample.to_le_bytes()));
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

/// Each sample out is the mean of the frames that fall into it.
struct Mono {
    channels: u16,
    from: u32,
    to: u32,
    phase: u32,
    sum: f32,
    count: u16,
}

impl Mono {
    fn new(channels: u16, from: u32) -> Self {
        Self {
            channels: channels.max(1),
            from,
            to: from.min(SPEECH_RATE),
            phase: 0,
            sum: 0.0,
            count: 0,
        }
    }

    fn take(&mut self, piece: &[f32]) -> Vec<f32> {
        let mut out = Vec::new();
        for frame in piece.chunks_exact(usize::from(self.channels)) {
            self.sum += frame.iter().sum::<f32>() / f32::from(self.channels);
            self.count += 1;
            self.phase += self.to;
            if self.phase >= self.from {
                self.phase -= self.from;
                out.push(self.sum / f32::from(self.count));
                self.sum = 0.0;
                self.count = 0;
            }
        }

        out
    }
}

/// The length in seconds, rounded up, of a speech recording; `None` when it is too short or silent.
pub fn speech_seconds(wav: &[u8]) -> Option<u32> {
    let rate = u32::from_le_bytes(wav.get(24..28)?.try_into().ok()?);
    let mut samples = wav.get(HEADER_BYTES as usize..)?.chunks_exact(2);
    let count = u32::try_from(samples.len()).ok()?;
    let is_long = rate > 0 && count >= rate / SHORTEST_SPEECH_PARTS_OF_A_SECOND;
    let is_heard = samples
        .any(|sample| i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > SILENT_PEAK);

    (is_long && is_heard).then(|| count.div_ceil(rate))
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
