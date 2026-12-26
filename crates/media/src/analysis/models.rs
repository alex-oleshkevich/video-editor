use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use ffmpeg_next::ffi;
use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::RANGE;

use super::check_cancel;

// Applies to the connection and to each read, not to the whole download.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);
// Tries in a row that add nothing before the download gives up.
const MAX_FAILED_TRIES: u32 = 3;
const CHUNK: usize = 64 * 1024;

pub struct Model {
    pub name: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub url: &'static str,
}

/// Speech models, the default first. MIT, from ggerganov/whisper.cpp.
pub const LOCAL_MODELS: &[Model] = &[
    Model {
        name: "Whisper large-v3-turbo",
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
    },
    Model {
        name: "Whisper small",
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
    },
];

/// Downloads `model` into `folder`, going on from what an earlier try left. `progress` is 0 to 1.
pub fn download(
    model: &Model,
    folder: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<PathBuf> {
    let target = folder.join(model.file);
    if fs::metadata(&target).is_ok_and(|file| file.len() == model.size) {
        return Ok(target);
    }
    fs::create_dir_all(folder).context("cannot make the model folder")?;
    let part = folder.join(format!("{}.part", model.file));

    let mut failed = 0;
    loop {
        let before = length(&part);
        if before == model.size {
            break;
        }
        if let Err(error) = fetch(model, &part, cancel, progress) {
            check_cancel(cancel)?;
            failed = if length(&part) > before {
                0
            } else {
                failed + 1
            };
            if failed == MAX_FAILED_TRIES {
                return Err(error.context(format!("cannot download {}", model.name)));
            }
        }
    }

    if sha256(&part)? != model.sha256 {
        fs::remove_file(&part)?;
        bail!("the downloaded {} is damaged", model.name);
    }
    fs::rename(&part, &target).context("cannot save the model")?;

    Ok(target)
}

fn length(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |file| file.len())
}

fn fetch(
    model: &Model,
    part: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<()> {
    let client = Client::builder()
        .https_only(true)
        .connect_timeout(NETWORK_TIMEOUT)
        .timeout(NETWORK_TIMEOUT)
        .build()?;
    let mut done = length(part);
    if done > model.size {
        done = 0;
    }
    let mut request = client.get(model.url);
    if done > 0 {
        request = request.header(RANGE, format!("bytes={done}-"));
    }
    let mut response = request.send()?.error_for_status()?;
    // A server without ranges sends the whole file again.
    if response.status() != StatusCode::PARTIAL_CONTENT {
        done = 0;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(part)?;
    file.set_len(done)?;
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(done))?;

    let mut chunk = vec![0; CHUNK];
    loop {
        check_cancel(cancel)?;
        let count = response.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        done += count as u64;
        if done > model.size {
            drop(file);
            fs::remove_file(part)?;
            bail!("the server sends more than the model's size");
        }
        file.write_all(&chunk[..count])?;
        progress(done as f32 / model.size as f32);
    }
    if done < model.size {
        bail!("the connection closed too early");
    }

    Ok(())
}

fn sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut chunk = vec![0; CHUNK];
    let mut digest = [0u8; 32];

    // SAFETY: the context is made, used and freed here, and each length matches its buffer.
    unsafe {
        let context = ffi::av_sha_alloc();
        if context.is_null() || ffi::av_sha_init(context, 256) != 0 {
            ffi::av_free(context.cast());
            bail!("cannot start a checksum");
        }
        let result = loop {
            match file.read(&mut chunk) {
                Ok(0) => break Ok(()),
                Ok(count) => ffi::av_sha_update(context, chunk.as_ptr(), count),
                Err(error) => break Err(error),
            }
        };
        ffi::av_sha_final(context, digest.as_mut_ptr());
        ffi::av_free(context.cast());
        result?;
    }

    Ok(digest.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    }))
}
