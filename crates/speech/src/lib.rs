mod models;
mod pauses;
mod recognise;

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

pub use models::{LOCAL_MODELS, Model, SMALL_MODEL};
pub use pauses::{fillers, level_db, pauses, quiet_level, quiet_runs, repeats};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use recognise::speech_worker;
pub use recognise::{SpeechOptions, Transcriber, Transcript, Word, speech_runs_here};

/// Of the sound that `Transcriber` takes: mono f32.
pub const SPEECH_RATE: u32 = 16_000;

/// Ticks of the analysis time base, counted from the first picture (or first sound).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

pub fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("cancelled");
    }

    Ok(())
}
