use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anyhow::Result;
use editor_core::{MediaId, SpokenWord, TimeBase};
use editor_sound::{SAMPLE_RATE, SoundFile};
use editor_speech::{SPEECH_RATE, SpeechOptions, Transcriber, Word, check_cancel};
use serde::{Deserialize, Serialize};

use crate::sound::Resampler;

const BLOCK_PAIRS: usize = 4_800;
const MICROS: TimeBase = TimeBase {
    numerator: 1,
    denominator: 1_000_000,
};

/// The part of a source that the video plays with its sound.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeardPart {
    pub media_id: MediaId,
    pub path: PathBuf,
    pub from_micros: i64,
    pub to_micros: i64,
}

/// What the phone needs to recognise speech.
pub struct Recogniser {
    pub model: PathBuf,
    /// A two-letter code; `None` detects it.
    pub language: Option<String>,
    /// The language of the phone.
    pub own_language: Option<String>,
    pub cache_folder: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SpeechProgress {
    pub done_micros: i64,
    pub total_micros: i64,
    /// What was heard last.
    pub text: String,
}

/// One pass over the speech of a video. Another thread can watch it and stop it.
#[derive(Default)]
pub struct Listening {
    is_cancelled: AtomicBool,
    progress: Mutex<SpeechProgress>,
    heard: Mutex<HashMap<MediaId, Vec<SpokenWord>>>,
}

impl Listening {
    pub fn cancel(&self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> SpeechProgress {
        lock(&self.progress).clone()
    }

    /// The words of each source, with times from its start.
    pub fn heard(&self) -> HashMap<MediaId, Vec<SpokenWord>> {
        lock(&self.heard).clone()
    }

    /// Slow: call it on a background thread.
    pub fn listen<F: SoundFile>(&self, parts: &[HeardPart], recogniser: &Recogniser) -> Result<()> {
        let length = |part: &HeardPart| part.to_micros - part.from_micros;
        lock(&self.progress).total_micros = parts.iter().map(length).sum();

        let mut done = 0;
        for part in parts {
            let words = self.listen_to::<F>(part, done, recogniser)?;
            lock(&self.heard).insert(part.media_id, words);
            done += length(part);
            lock(&self.progress).done_micros = done;
        }

        Ok(())
    }

    fn listen_to<F: SoundFile>(
        &self,
        part: &HeardPart,
        done_before: i64,
        recogniser: &Recogniser,
    ) -> Result<Vec<SpokenWord>> {
        let Some(mut file) = F::open(&part.path)? else {
            return Ok(Vec::new());
        };
        let on_piece = |micros: i64, words: Vec<Word>| {
            let mut progress = lock(&self.progress);
            progress.done_micros = (done_before + micros).min(progress.total_micros);
            if !words.is_empty() {
                let texts: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
                progress.text = texts.join(" ");
            }
        };
        let options = SpeechOptions {
            model: recogniser.model.clone(),
            language: recogniser.language.clone(),
            own_language: recogniser.own_language.clone(),
            cache_folder: Some(recogniser.cache_folder.clone()),
            on_piece: Some(&on_piece),
            // Leaves the phone room to play the video meanwhile.
            is_background: true,
        };
        let mut transcriber = Transcriber::new(&options, &self.is_cancelled)?;
        let mut resampler = Resampler::new(SAMPLE_RATE, SPEECH_RATE);

        let pairs = |micros: i64| micros * i64::from(SAMPLE_RATE) / MICROS.denominator as i64;
        file.seek(pairs(part.from_micros))?;
        let mut left = pairs(part.to_micros - part.from_micros).max(0) as usize;
        let mut block = vec![0.0; BLOCK_PAIRS * 2];
        let mut resampled = Vec::new();
        while left > 0 {
            check_cancel(&self.is_cancelled)?;
            let count = file.read(&mut block)?.min(left);
            if count == 0 {
                break;
            }
            left -= count;
            resampler.convert(&block.as_chunks::<2>().0[..count], &mut resampled);
            pass_on(&mut resampled, &mut transcriber)?;
        }
        resampler.finish(&mut resampled);
        pass_on(&mut resampled, &mut transcriber)?;

        let words = transcriber.finish(MICROS)?.words;
        Ok(words
            .into_iter()
            .map(|word| SpokenWord {
                start: part.from_micros + word.start,
                end: part.from_micros + word.end,
                text: word.text,
            })
            .collect())
    }
}

fn pass_on(stereo: &mut Vec<f32>, transcriber: &mut Transcriber) -> Result<()> {
    let pairs = stereo.as_chunks::<2>().0;
    let mono: Vec<f32> = pairs.iter().map(|pair| (pair[0] + pair[1]) * 0.5).collect();
    stereo.clear();

    transcriber.push(&mono)
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}
