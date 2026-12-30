use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use anyhow::{Result, anyhow};
use editor_core::{Caption, Media, MediaId, Operation, Project, SpokenWord, VideoId};
use editor_media::{
    Analysis, LOCAL_MODELS, Model, SpeechOptions, Word, analyze, download, lower_priority,
};

use crate::files;
use crate::language::Language;

// A cancelled job can still be winding down: the next one waits for it.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
static REQUESTED: AtomicUsize = AtomicUsize::new(0);
static PREFETCH: Mutex<Weak<AtomicBool>> = Mutex::new(Weak::new());

const PREFETCH_NICENESS: i32 = 10;

pub type Heard = HashMap<MediaId, Vec<SpokenWord>>;

#[derive(Default)]
pub struct SpeechProgress {
    pub through_micros: i64,
    pub words: Vec<Word>,
}

/// Work on its own thread. Dropping it cancels the work.
pub struct Job<T> {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicU32>,
    result: Receiver<Result<T>>,
    speech: Arc<Mutex<SpeechProgress>>,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Job<T> {
    fn start(
        background: bool,
        work: impl FnOnce(&AtomicBool, &mut dyn FnMut(f32), &Mutex<SpeechProgress>) -> Result<T>
        + Send
        + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let percent = Arc::new(AtomicU32::new(0));
        let (sender, result) = mpsc::channel();
        let (cancelled, done) = (cancel.clone(), percent.clone());
        let speech = Arc::new(Mutex::new(SpeechProgress::default()));
        let snapshot = speech.clone();
        if !background {
            REQUESTED.fetch_add(1, Ordering::SeqCst);
        }
        std::thread::spawn(move || {
            if !background
                && let Some(prefetch) = PREFETCH
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .upgrade()
            {
                prefetch.store(true, Ordering::Relaxed);
            }
            let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
            if !background {
                REQUESTED.fetch_sub(1, Ordering::SeqCst);
            } else {
                let mut prefetch = PREFETCH.lock().unwrap_or_else(PoisonError::into_inner);
                if REQUESTED.load(Ordering::SeqCst) != 0 {
                    cancelled.store(true, Ordering::Relaxed);
                    return;
                }
                *prefetch = Arc::downgrade(&cancelled);
            }
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            if background {
                // The decoder threads this worker starts inherit it.
                lower_priority(PREFETCH_NICENESS);
            }
            let mut progress = |share: f32| done.store((share * 100.0) as u32, Ordering::Relaxed);
            let _ = sender.send(work(&cancelled, &mut progress, &snapshot));
        });

        Self {
            cancel,
            percent,
            result,
            speech,
        }
    }

    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Relaxed).min(100)
    }

    pub fn was_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn speech_progress<R>(&self, read: impl FnOnce(&SpeechProgress) -> R) -> R {
        read(&self.speech.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// `None` while the work goes on.
    pub fn result(&self) -> Option<Result<T>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(anyhow!("the work stopped"))),
        }
    }
}

/// The best speech model that is on this computer.
pub fn installed_model() -> Option<&'static Model> {
    let folder = files::models_folder();
    LOCAL_MODELS.iter().find(|model| {
        fs::metadata(folder.join(model.file)).is_ok_and(|file| file.len() == model.size)
    })
}

pub fn fetch_model(model: &'static Model) -> Job<PathBuf> {
    Job::start(false, move |cancel, progress, _| {
        download(model, &files::models_folder(), cancel, progress).inspect_err(|error| {
            tracing::warn!(error = format!("{error:#}"), "no speech model");
        })
    })
}

/// The media on the timeline that can be heard, each once.
pub fn audible(project: &Project, video_id: VideoId) -> Vec<&Media> {
    let mut seen = HashSet::new();

    project
        .video(video_id)
        .into_iter()
        .flat_map(|video| {
            video
                .clips
                .iter()
                .filter(|clip| video.is_clip_audible(clip))
        })
        .filter(|clip| seen.insert(clip.media_id))
        .filter_map(|clip| project.media(clip.media_id))
        .filter(|media| media.has_audio)
        .collect()
}

/// New captions in place of the old ones, as one step of the history.
pub fn replace_captions(project: &Project, video_id: VideoId, captions: Vec<Caption>) -> Operation {
    let placed = project.video(video_id).and_then(|video| {
        video
            .default_caption_center_y()
            .map(|center_y| Operation::SetCaptionSettings {
                video_id,
                words_per_line: video.words_per_line,
                center_y: Some(center_y),
                key_look: video.caption_key_look.clone(),
            })
    });
    let old = project.video(video_id).into_iter();
    let deleted = old
        .flat_map(|video| &video.captions)
        .map(|caption| Operation::DeleteCaption {
            video_id,
            caption_id: caption.caption_id,
        });
    let added = captions
        .into_iter()
        .map(|caption| Operation::AddCaption { video_id, caption });

    Operation::Batch {
        operations: deleted.chain(added).chain(placed).collect(),
    }
}

/// The words of each source, from the project's analysis files where they can be used again.
pub fn recognise(
    project: PathBuf,
    sources: Vec<(MediaId, PathBuf)>,
    model: &'static Model,
    language: Option<&'static str>,
) -> Job<Heard> {
    recognise_with(project, sources, model, language, |analysis, _| {
        let micros = |tick| analysis.time_base.ticks_to_micros(tick);
        analysis
            .transcript
            .iter()
            .flat_map(|transcript| &transcript.words)
            .map(|word| SpokenWord {
                start: micros(word.start),
                end: micros(word.end),
                text: word.text.clone(),
            })
            .collect()
    })
}

pub fn recognise_with<T: Send + 'static>(
    project: PathBuf,
    sources: Vec<(MediaId, PathBuf)>,
    model: &'static Model,
    language: Option<&'static str>,
    describe: impl Fn(&Analysis, MediaId) -> T + Send + 'static,
) -> Job<HashMap<MediaId, T>> {
    recognise_sources(project, sources, model, language, describe)
}

pub fn prefetch(
    project: PathBuf,
    media_id: MediaId,
    path: PathBuf,
    model: Option<&'static Model>,
) -> Job<bool> {
    Job::start(true, move |cancel, progress, speech| {
        let stored = Analysis::load_for_source(&project, media_id, &path);
        if stored
            .as_ref()
            .is_some_and(|analysis| model.is_none() || analysis.transcript.is_some())
        {
            return Ok(false);
        }

        let on_piece = |through_micros, _| {
            speech
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .through_micros = through_micros;
        };
        let options = model.map(|model| SpeechOptions {
            model: files::models_folder().join(model.file),
            language: None,
            own_language: Some(Language::current().code().to_owned()),
            cache_folder: Some(files::speech_cache_folder()),
            on_piece: Some(&on_piece),
            is_background: true,
        });
        let analysis = analyze(&path, options.as_ref(), cancel, progress)?;
        anyhow::ensure!(!cancel.load(Ordering::Relaxed), "the work stopped");
        analysis.save(&project, media_id)?;
        Ok(true)
    })
}

fn recognise_sources<T: Send + 'static>(
    project: PathBuf,
    sources: Vec<(MediaId, PathBuf)>,
    model: &'static Model,
    language: Option<&'static str>,
    describe: impl Fn(&Analysis, MediaId) -> T + Send + 'static,
) -> Job<HashMap<MediaId, T>> {
    Job::start(false, move |cancel, progress, speech| {
        let count = sources.len() as f32;
        let on_piece = |through_micros, words| {
            let mut snapshot = speech.lock().unwrap_or_else(PoisonError::into_inner);
            snapshot.through_micros = through_micros;
            snapshot.words.extend(words);
        };
        let options = SpeechOptions {
            model: files::models_folder().join(model.file),
            language: language.map(str::to_owned),
            own_language: Some(Language::current().code().to_owned()),
            cache_folder: Some(files::speech_cache_folder()),
            on_piece: (count == 1.0).then_some(&on_piece),
            is_background: false,
        };

        let mut heard = HashMap::new();
        for (index, (media_id, path)) in sources.into_iter().enumerate() {
            anyhow::ensure!(!cancel.load(Ordering::Relaxed), "the work stopped");
            let stored = Analysis::load_for_source(&project, media_id, &path).filter(|analysis| {
                analysis.transcript.as_ref().is_some_and(|transcript| {
                    language.is_none_or(|language| transcript.language == language)
                })
            });
            let analysis = match stored {
                Some(analysis) => analysis,
                None => {
                    let mut share = |done: f32| progress((index as f32 + done) / count);
                    let analysis =
                        analyze(&path, Some(&options), cancel, &mut share).inspect_err(|_| {
                            if !cancel.load(Ordering::Relaxed) {
                                tracing::warn!(%media_id, "cannot recognise the speech");
                            }
                        })?;
                    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "the work stopped");
                    if analysis.save(&project, media_id).is_err() {
                        tracing::warn!(%media_id, "cannot save the analysis");
                    }
                    analysis
                }
            };

            heard.insert(media_id, describe(&analysis, media_id));
        }

        Ok(heard)
    })
}
