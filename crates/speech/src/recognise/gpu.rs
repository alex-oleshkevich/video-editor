use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{MAX_PIECE, RecognisedPiece, open_state, recognise_piece, speech_runs_here};

const ARGUMENT: &str = "--speech-worker";
const WORKSPACE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_MESSAGE_BYTES: u64 = 16 * 1024 * 1024;
const CANCEL_POLL: Duration = Duration::from_millis(50);
const PIECE_TIMEOUT: Duration = Duration::from_secs(180);
static ENABLED: AtomicBool = AtomicBool::new(false);

/// The chosen language, the person's own one and the sound.
type Request = (Option<String>, Option<String>, Vec<f32>);

pub(super) struct Worker {
    child: Child,
    requests: Sender<Request>,
    results: Receiver<RecognisedPiece>,
}

impl Worker {
    pub(super) fn start(model: &Path, threads: i32) -> Option<Self> {
        if !ENABLED.load(Ordering::Relaxed) {
            return None;
        }
        let child = Command::new(std::env::current_exe().ok()?)
            .arg(ARGUMENT)
            .env_remove("GGML_VK_VISIBLE_DEVICES")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let (requests, pending) = mpsc::channel();
        let (completed, results) = mpsc::channel();
        let mut worker = Self {
            child,
            requests,
            results,
        };
        let mut input = worker.child.stdin.take()?;
        let mut output = BufReader::new(worker.child.stdout.take()?);
        let model = model.to_owned();

        std::thread::Builder::new()
            .spawn(move || {
                let _ = (|| -> Result<()> {
                    write_message(&mut input, &(model, threads))?;
                    for request in pending {
                        write_message(&mut input, &request)?;
                        let result = read_message(&mut output)?.context("speech worker stopped")?;
                        completed.send(result)?;
                    }
                    Ok(())
                })();
            })
            .ok()?;
        Some(worker)
    }

    pub(super) fn recognise(
        &self,
        samples: &[f32],
        language: Option<&str>,
        own_language: Option<&str>,
        cancel: &AtomicBool,
    ) -> Option<RecognisedPiece> {
        let language = language.map(str::to_owned);
        let own_language = own_language.map(str::to_owned);
        self.requests
            .send((language, own_language, samples.to_vec()))
            .ok()?;
        let started = Instant::now();
        while !cancel.load(Ordering::Relaxed) && started.elapsed() < PIECE_TIMEOUT {
            match self.results.recv_timeout(CANCEL_POLL) {
                Ok(piece) => return Some(piece),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => (),
            }
        }
        None
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // A Vulkan failure can abort or leave the driver stuck inside a call.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn speech_worker() -> Option<Result<()>> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == ARGUMENT)
    {
        return Some(run());
    }
    ENABLED.store(true, Ordering::Relaxed);
    None
}

fn run() -> Result<()> {
    ensure!(speech_runs_here(), "speech recognition needs AVX2 and FMA");
    let (model, threads): (PathBuf, i32) = read_message(&mut std::io::stdin().lock())?
        .context("missing speech worker configuration")?;
    ensure!(
        (1..=super::MAX_THREADS as i32).contains(&threads),
        "invalid speech thread count"
    );

    let (requests, pending) = mpsc::sync_channel::<Request>(1);
    std::thread::Builder::new().spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Ok(Some(request)) = read_message(&mut input) {
            if requests.send(request).is_err() {
                return;
            }
        }
        // The parent can close the pipe while a native inference call is still running.
        std::process::exit(0);
    })?;

    whisper_rs::install_logging_hooks();
    let required = model.metadata()?.len().saturating_add(WORKSPACE_BYTES);
    let device = whisper_rs::vulkan::list_devices()
        .into_iter()
        .find(|device| device.vram.free as u64 >= required);
    let Some(device) = device else {
        return Ok(());
    };
    let mut state = open_state(&model, Some(device.id))?;
    let cancel = AtomicBool::new(false);
    for (language, own_language, samples) in pending {
        ensure!(samples.len() <= MAX_PIECE, "invalid speech piece length");
        let piece = recognise_piece(
            &mut state,
            &samples,
            language.as_deref(),
            own_language.as_deref(),
            threads,
            &cancel,
        )?;
        write_message(&mut std::io::stdout().lock(), &piece)?;
    }
    Ok(())
}

fn read_message<T: DeserializeOwned>(input: &mut impl BufRead) -> Result<Option<T>> {
    let mut line = Vec::new();
    if input.take(MAX_MESSAGE_BYTES).read_until(b'\n', &mut line)? == 0 {
        return Ok(None);
    }
    ensure!(line.last() == Some(&b'\n'), "invalid speech worker message");
    Ok(Some(serde_json::from_slice(&line)?))
}

fn write_message(output: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *output, value)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}
