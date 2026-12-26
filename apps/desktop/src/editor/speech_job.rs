use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, anyhow};
use editor_core::{MediaId, SpokenWord};
use editor_media::{Analysis, LOCAL_MODELS, Model, SpeechOptions, analyze, download};

use crate::files;

// A cancelled job can still be winding down: the next one waits for it.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

pub type Heard = HashMap<MediaId, Vec<SpokenWord>>;

/// Work on its own thread. Dropping it cancels the work.
pub struct Job<T> {
    cancel: Arc<AtomicBool>,
    percent: Arc<AtomicU32>,
    result: Receiver<Result<T>>,
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl<T: Send + 'static> Job<T> {
    fn start(
        work: impl FnOnce(&AtomicBool, &mut dyn FnMut(f32)) -> Result<T> + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let percent = Arc::new(AtomicU32::new(0));
        let (sender, result) = mpsc::channel();
        let (cancelled, done) = (cancel.clone(), percent.clone());
        std::thread::spawn(move || {
            let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
            let mut progress = |share: f32| done.store((share * 100.0) as u32, Ordering::Relaxed);
            let _ = sender.send(work(&cancelled, &mut progress));
        });

        Self {
            cancel,
            percent,
            result,
        }
    }

    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Relaxed).min(100)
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
    Job::start(move |cancel, progress| {
        download(model, &files::models_folder(), cancel, progress).inspect_err(|error| {
            tracing::warn!(error = format!("{error:#}"), "no speech model");
        })
    })
}

/// The words of each source, from the project's analysis files where they can be used again.
pub fn recognise(
    project: PathBuf,
    sources: Vec<(MediaId, PathBuf)>,
    model: &'static Model,
    language: Option<&'static str>,
) -> Job<Heard> {
    Job::start(move |cancel, progress| {
        let options = SpeechOptions {
            model: files::models_folder().join(model.file),
            language: language.map(str::to_owned),
        };
        let count = sources.len() as f32;

        let mut heard = Heard::new();
        for (index, (media_id, path)) in sources.into_iter().enumerate() {
            let stored = Analysis::load(&project, media_id).filter(|analysis| {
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
                    if analysis.save(&project, media_id).is_err() {
                        tracing::warn!(%media_id, "cannot save the analysis");
                    }
                    analysis
                }
            };

            let micros = |tick| analysis.time_base.ticks_to_micros(tick);
            let words = analysis
                .transcript
                .iter()
                .flat_map(|transcript| &transcript.words)
                .map(|word| SpokenWord {
                    start: micros(word.start),
                    end: micros(word.end),
                    text: word.text.clone(),
                })
                .collect();
            heard.insert(media_id, words);
        }

        Ok(heard)
    })
}
