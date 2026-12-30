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
const HEADER_BYTES: u32 = 44;
const SPEECH_RATE: u32 = 16_000;
const MAX_SPEECH_SECONDS: usize = 5 * 60;
const MIN_SPEECH_PARTS_OF_A_SECOND: u32 = 3;
/// Nothing louder than this is not worth paying for.
const SILENT_PEAK: f32 = 0.01;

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

/// Speech for recognition: a mono WAV of 16 kHz at most. It is never written to the disk.
pub struct HeardSpeech {
    pub wav: Vec<u8>,
    pub seconds: u32,
}

/// The microphone being recorded, until it is stopped or dropped. `T` is what is left at the end.
pub struct Recording<T = ()> {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    worker: Option<JoinHandle<Result<T, RecordFailure>>>,
}

impl Recording {
    /// Into a WAV file. `path` must not exist yet.
    pub fn start(path: PathBuf) -> io::Result<Self> {
        Self::spawn(|stop, level| record(path, stop, level))
    }
}

impl Recording<Option<HeardSpeech>> {
    /// Five minutes at most. It ends with `None` when nothing was said.
    pub fn start_speech() -> io::Result<Self> {
        Self::spawn(record_speech)
    }
}

impl<T: Send + 'static> Recording<T> {
    /// Opening the microphone takes a moment, so it happens on the thread that records.
    fn spawn(
        record: impl FnOnce(&AtomicBool, &Arc<AtomicU32>) -> Result<T, RecordFailure> + Send + 'static,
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
    pub fn finish(mut self) -> Result<T, RecordFailure> {
        self.stop.store(true, Ordering::Relaxed);
        self.worker
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or(Err(RecordFailure::Refused))
    }
}

impl<T> Drop for Recording<T> {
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

/// What was said before the microphone went away is kept.
fn record_speech(
    stop: &AtomicBool,
    level: &Arc<AtomicU32>,
) -> Result<Option<HeardSpeech>, RecordFailure> {
    let microphone = open_microphone(level)?;
    let most = MAX_SPEECH_SECONDS * microphone.rate as usize;
    let mut mono = Vec::new();
    while mono.len() < most
        && !stop.load(Ordering::Relaxed)
        && !microphone.is_lost.load(Ordering::Relaxed)
    {
        if let Ok(piece) = microphone.pieces.recv_timeout(LOOK_AGAIN) {
            mono.extend(piece.chunks_exact(microphone.channels.into()).map(mean));
        }
    }
    mono.truncate(most);

    Ok(heard_speech(&mono, microphone.rate))
}

fn heard_speech(mono: &[f32], rate: u32) -> Option<HeardSpeech> {
    let is_long = mono.len() >= (rate / MIN_SPEECH_PARTS_OF_A_SECOND) as usize;
    let is_loud = mono.iter().any(|sample| sample.abs() > SILENT_PEAK);
    if !is_long || !is_loud {
        return None;
    }

    let speech_rate = rate.min(SPEECH_RATE);
    let (from, to) = (rate as usize, speech_rate as usize);
    let count = mono.len() * to / from;
    let mut wav = header(speech_rate, 1, count as u32 * BYTES_PER_SAMPLE).to_vec();
    for index in 0..count {
        let replaced = &mono[index * from / to..(index + 1) * from / to];
        wav.extend(pcm(mean(replaced)));
    }

    Some(HeardSpeech {
        wav,
        seconds: count.div_ceil(to) as u32,
    })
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
