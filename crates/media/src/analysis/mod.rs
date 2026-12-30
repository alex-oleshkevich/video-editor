mod beats;
mod matching;
mod measure;
mod models;
mod pauses;
mod scenes;
mod speech;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, bail};
use editor_core::{MediaId, MediaKind, TimeBase, media_path};
use serde::{Deserialize, Serialize};

pub use beats::Beats;
pub use matching::{auto_color, matched_color};
pub use measure::{PictureMeasures, SoundMeasures, measure_picture};
pub use models::{LOCAL_MODELS, Model, download};
pub(crate) use pauses::level_db;
pub use pauses::{fillers, pauses, quiet_level, repeats};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use speech::speech_worker;
pub use speech::{Transcript, Word, speech_runs_here};

use crate::probe::probe;

const VERSION: u32 = 1;
const FOLDER: &str = "analysis";
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_WORDS: usize = 100_000;
const MAX_WORD_CHARS: usize = 100;
const MAX_WORD_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
// Shares of the progress bar that the picture takes; the sound takes the rest.
const PICTURE_SHARE: f32 = 0.5;
const PICTURE_SHARE_WITH_SPEECH: f32 = 0.1;

/// Ticks of the analysis time base, counted from the first picture (or first sound).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scene {
    pub span: Span,
    pub picture: Option<PictureMeasures>,
    pub sound: Option<SoundMeasures>,
}

/// Stored as `analysis/<media_id>.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Analysis {
    pub version: u32,
    pub time_base: TimeBase,
    pub duration: i64,
    pub scenes: Vec<Scene>,
    /// Stretches without sound worth hearing; `pauses` turns them into cuts.
    pub quiet: Vec<Span>,
    pub beats: Option<Beats>,
    /// `None` when speech was not asked for or the file has no sound.
    pub transcript: Option<Transcript>,
}

impl Analysis {
    /// `None` means the file has to be analysed again.
    pub fn from_json(json: &[u8]) -> Option<Self> {
        let analysis: Self = serde_json::from_slice(json).ok()?;
        let time_base = analysis.time_base;
        if time_base.numerator == 0 || time_base.denominator == 0 {
            return None;
        }
        // Alignment can end the last word after the sound does.
        let last_tick = time_base.micros_to_ticks(MAX_WORD_MICROS);
        let has_bad_word = analysis.transcript.as_ref().is_some_and(|transcript| {
            transcript.words.len() > MAX_WORDS
                || transcript.words.iter().any(|word| {
                    word.start < 0
                        || word.end < word.start
                        || word.end > last_tick
                        || word.text.chars().count() > MAX_WORD_CHARS
                })
        });

        (analysis.version == VERSION && !has_bad_word).then_some(analysis)
    }

    /// `None` when there is none yet, or what is there cannot be used.
    pub fn load(project: &Path, media_id: MediaId) -> Option<Self> {
        let file = File::open(analysis_path(project, media_id)?).ok()?;
        Self::read(file)
    }

    pub fn load_for_source(project: &Path, media_id: MediaId, source: &Path) -> Option<Self> {
        let file = File::open(analysis_path(project, media_id)?).ok()?;
        let analyzed = file.metadata().ok()?.modified().ok()?;
        let modified = fs::metadata(source).ok()?.modified().ok()?;
        if modified > analyzed {
            return None;
        }
        Self::read(file)
    }

    fn read(file: File) -> Option<Self> {
        let mut json = Vec::new();
        file.take(MAX_BYTES).read_to_end(&mut json).ok()?;

        Self::from_json(&json)
    }

    pub fn save(&self, project: &Path, media_id: MediaId) -> Result<()> {
        let path = analysis_path(project, media_id).context("the analysis folder is not safe")?;
        fs::create_dir_all(project.join(FOLDER))?;
        let temporary = path.with_extension("json.tmp");
        // A foreign project can hold a link under this name: writing through it would change another file.
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        File::create_new(&temporary)?.write_all(&serde_json::to_vec(self)?)?;
        fs::rename(&temporary, &path)?;

        Ok(())
    }
}

/// `None` when the project has a link where the folder or the file should be.
fn analysis_path(project: &Path, media_id: MediaId) -> Option<PathBuf> {
    let is_link =
        fs::symlink_metadata(project.join(FOLDER)).is_ok_and(|folder| folder.is_symlink());
    let file = Path::new(FOLDER).join(format!("{media_id}.json"));

    (!is_link).then(|| media_path(project, &file)).flatten()
}

pub struct SpeechOptions<'a> {
    pub model: PathBuf,
    /// A two-letter code; `None` detects it.
    pub language: Option<String>,
    /// The person's own language: when detecting, it wins a close call between near languages.
    pub own_language: Option<String>,
    pub cache_folder: Option<PathBuf>,
    /// The source position and the piece's word times are in microseconds.
    pub on_piece: Option<&'a dyn Fn(i64, Vec<Word>)>,
    pub is_background: bool,
}

/// Slow: call it on a background thread. `progress` goes from 0 to 1.
pub fn analyze(
    path: &Path,
    speech: Option<&SpeechOptions<'_>>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f32),
) -> Result<Analysis> {
    let media = probe(path)?;
    let time_base = media.time_base;
    let picture_share = match (media.kind, media.has_audio) {
        (MediaKind::Audio, _) => 0.0,
        (_, false) => 1.0,
        _ if speech.is_some() => PICTURE_SHARE_WITH_SPEECH,
        _ => PICTURE_SHARE,
    };

    let mut scenes = Vec::new();
    if media.kind != MediaKind::Audio {
        scenes = scenes::find(path, &media, cancel, &mut |done| {
            progress(done * picture_share)
        })?;
    }

    let mut duration = scenes.last().map_or(0, |scene| scene.span.end);
    let mut quiet = Vec::new();
    let mut beats = None;
    let mut transcript = None;
    if media.has_audio {
        let expected = time_base.ticks_to_micros(media.duration);
        let sound = measure::listen(
            path,
            time_base,
            &mut scenes,
            speech,
            cancel,
            &mut |micros| {
                let done = (micros as f32 / expected.max(1) as f32).min(1.0);
                progress(picture_share + done * (1.0 - picture_share));
            },
        )?;
        duration = duration.max(sound.duration);
        (quiet, beats, transcript) = (sound.quiet, sound.beats, sound.transcript);
    }

    progress(1.0);

    Ok(Analysis {
        version: VERSION,
        time_base,
        duration,
        scenes,
        quiet,
        beats,
        transcript,
    })
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("cancelled");
    }

    Ok(())
}
