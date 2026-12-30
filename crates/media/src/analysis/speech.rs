use std::ffi::c_void;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, ensure};
use editor_core::TimeBase;
use ffmpeg::ChannelLayout;
use ffmpeg::format::{Sample, sample};
use ffmpeg::frame;
use ffmpeg_next as ffmpeg;
use serde::{Deserialize, Serialize};
use whisper_rs::{
    DtwMode, DtwModelPreset, FullParams, SamplingStrategy, WhisperContext,
    WhisperContextParameters, WhisperState,
};

use super::measure::BLOCK;
use super::pauses::{level_db, quiet_level};
use super::{SpeechOptions, check_cancel};
use crate::audio::SAMPLE_RATE;
use crate::part_file::PartFile;
use crate::raw::Resampler;

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod gpu;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use gpu::speech_worker;

#[cfg(unix)]
const PRIVATE_CACHE_MODE: u32 = 0o700;

const RATE: usize = 16_000;
// Whisper hears 30 s at a time, so a piece is cut at the quietest point in this range.
const MIN_PIECE: usize = 18 * RATE;
const MAX_PIECE: usize = 29 * RATE;
// Shorter input than one second gives nothing.
const SHORTEST_PIECE: usize = RATE + RATE / 10;
// 10 ms, the step of Whisper's own times.
const STEP: usize = RATE / 100;
// A piece where no 100 ms is louder than this has no voice.
const VOICE_DB: f32 = -50.0;
// Whisper's own doubt that a segment is speech.
const MAX_NO_SPEECH: f32 = 0.6;
// Speech scores above 0.5; words Whisper makes up out of noise score near 0.
const MIN_CONFIDENCE: f32 = 0.3;
// Whisper's alignment marks the end of a word this early.
const ALIGNMENT_LAG: usize = 6 * STEP;
const CORES_LEFT_FREE: usize = 2;
const MAX_BACKGROUND_THREADS: usize = 4;
const MAX_THREADS: usize = 8;
const MAX_CACHE_BYTES: u64 = 1024 * 1024;
const CACHE_VERSION: u32 = 2;
// Whisper mistakes these for one another.
const NEAR_LANGUAGES: [&str; 3] = ["ru", "uk", "be"];
// Measured: clear Ukrainian gives Russian at most 0.12 of its probability, Belarusian 0.31.
const OWN_LANGUAGE_SHARE: f32 = 0.5;

/// A word with its times in ticks of the analysis time base.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Word {
    pub start: i64,
    pub end: i64,
    pub text: String,
    /// 0 to 1.
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Transcript {
    /// A two-letter code; empty when no speech was heard.
    pub language: String,
    pub words: Vec<Word>,
}

/// Times in 16 kHz samples from the start of the source.
#[derive(Serialize, Deserialize)]
struct RawWord {
    start: usize,
    end: usize,
    text: Vec<u8>,
    probabilities: Vec<f32>,
    /// Where alignment puts the first and the last spoken token.
    #[serde(skip)]
    aligned: Option<(usize, usize)>,
}

#[derive(Serialize, Deserialize)]
struct RecognisedPiece {
    language: Option<String>,
    words: Vec<RawWord>,
}

impl RecognisedPiece {
    fn load(path: &Path) -> Option<Self> {
        if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
            return None;
        }
        let result = (|| {
            let mut bytes = Vec::new();
            File::open(path)
                .ok()?
                .take(MAX_CACHE_BYTES)
                .read_to_end(&mut bytes)
                .ok()?;
            let piece: Self = serde_json::from_slice(&bytes).ok()?;
            piece
                .words
                .iter()
                .all(|word| {
                    word.start <= word.end
                        && word.end <= MAX_PIECE + RATE
                        && !word.probabilities.is_empty()
                })
                .then_some(piece)
        })();
        if result.is_none() {
            let _ = fs::remove_file(path);
        }
        result
    }

    fn save(&self, path: &Path) -> Result<()> {
        let mut file = PartFile::create(path)?;
        serde_json::to_writer(file.file(), self)?;
        file.file().sync_all()?;
        file.publish()?;
        Ok(())
    }
}

/// The speech library is built for x86-64-v3: on an older processor it would stop the app.
pub fn speech_runs_here() -> bool {
    #[cfg(target_arch = "x86_64")]
    return std::arch::is_x86_feature_detected!("avx2")
        && std::arch::is_x86_feature_detected!("fma");

    #[cfg(not(target_arch = "x86_64"))]
    true
}

pub(super) struct Transcriber<'a> {
    state: Option<WhisperState>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    gpu: Option<gpu::Worker>,
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    try_gpu: bool,
    model: PathBuf,
    cancel: &'a AtomicBool,
    language: Option<String>,
    own_language: Option<String>,
    resampler: Option<Resampler>,
    stereo: Vec<f32>,
    /// Sound at 16 kHz not yet transcribed, starting at sample `offset`.
    sound: Vec<f32>,
    offset: usize,
    words: Vec<RawWord>,
    cache: Option<(PathBuf, DefaultHasher)>,
    on_piece: Option<&'a dyn Fn(i64, Vec<Word>)>,
    threads: i32,
}

impl<'a> Transcriber<'a> {
    pub(super) fn new(options: &SpeechOptions<'a>, cancel: &'a AtomicBool) -> Result<Self> {
        ensure!(
            speech_runs_here(),
            "speech recognition needs a newer processor, with AVX2 and FMA"
        );
        let cache = options.cache_folder.as_ref().and_then(|folder| {
            prepare_cache(folder).ok()?;
            let metadata = fs::metadata(&options.model).ok()?;
            let mut key = DefaultHasher::new();
            (
                CACHE_VERSION,
                &options.model,
                metadata.len(),
                metadata.modified().ok()?,
            )
                .hash(&mut key);
            Some((folder.clone(), key))
        });
        let cap = if options.is_background {
            MAX_BACKGROUND_THREADS
        } else {
            MAX_THREADS
        };
        let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());

        Ok(Self {
            state: None,
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            gpu: None,
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            try_gpu: true,
            model: options.model.clone(),
            cancel,
            language: options.language.clone(),
            own_language: options.own_language.clone(),
            resampler: None,
            stereo: Vec::new(),
            sound: Vec::new(),
            offset: 0,
            words: Vec::new(),
            cache,
            on_piece: options.on_piece,
            threads: cores.saturating_sub(CORES_LEFT_FREE).clamp(1, cap) as i32,
        })
    }

    /// Takes a block of the source's sound, stereo at 48 kHz.
    pub(super) fn push(&mut self, block: &[f32]) -> Result<()> {
        let mut input = frame::Audio::new(
            Sample::F32(sample::Type::Packed),
            BLOCK,
            ChannelLayout::STEREO,
        );
        input.set_rate(SAMPLE_RATE);
        for (target, pair) in input
            .plane_mut::<(f32, f32)>(0)
            .iter_mut()
            .zip(block.as_chunks::<2>().0)
        {
            *target = (pair[0], pair[1]);
        }
        let resampler = match &mut self.resampler {
            Some(resampler) => resampler,
            slot => slot.insert(Resampler::new(&input, RATE as u32)?),
        };

        self.stereo.clear();
        resampler.convert(Some(&input), &mut self.stereo)?;
        let mono = self.stereo.as_chunks::<2>().0;
        self.sound
            .extend(mono.iter().map(|pair| (pair[0] + pair[1]) * 0.5));

        while self.sound.len() >= MAX_PIECE {
            let cut = quietest(&self.sound[MIN_PIECE..MAX_PIECE]) + MIN_PIECE;
            self.transcribe(cut)?;
        }

        Ok(())
    }

    pub(super) fn finish(mut self, time_base: TimeBase) -> Result<Transcript> {
        if let Some(resampler) = &mut self.resampler {
            self.stereo.clear();
            resampler.convert(None, &mut self.stereo)?;
            let mono = self.stereo.as_chunks::<2>().0;
            self.sound
                .extend(mono.iter().map(|pair| (pair[0] + pair[1]) * 0.5));
        }
        if !self.sound.is_empty() {
            self.transcribe(self.sound.len())?;
        }

        let ticks = |sample| time_base.micros_to_ticks(micros(sample));
        let words = self
            .words
            .into_iter()
            .map(|word| placed_word(&word, ticks))
            .filter(|word| !word.text.is_empty())
            .collect();

        Ok(Transcript {
            language: self.language.unwrap_or_default(),
            words,
        })
    }

    fn transcribe(&mut self, length: usize) -> Result<()> {
        check_cancel(self.cancel)?;
        let piece: Vec<f32> = self.sound.drain(..length).collect();
        let offset = self.offset;
        self.offset += length;

        let cache_path = self.cache.as_ref().map(|(folder, model_key)| {
            let mut key = model_key.clone();
            self.language.hash(&mut key);
            self.own_language.hash(&mut key);
            piece.len().hash(&mut key);
            for sample in &piece {
                sample.to_bits().hash(&mut key);
            }
            folder.join(format!("{:016x}.json", key.finish()))
        });
        if let Some(cached) = cache_path.as_deref().and_then(RecognisedPiece::load) {
            self.append(cached, offset);
            return Ok(());
        }
        let has_voice = piece
            .chunks(STEP * 10)
            .any(|part| level_db(part) > VOICE_DB);
        if !has_voice {
            let silent = RecognisedPiece {
                language: self.language.clone(),
                words: Vec::new(),
            };
            self.save_piece(silent, offset, cache_path.as_deref());
            return Ok(());
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        if self.try_gpu {
            if self.gpu.is_none() {
                self.gpu = gpu::Worker::start(&self.model, self.threads);
            }
            if let Some(worker) = &self.gpu
                && let Some(result) = worker.recognise(
                    &piece,
                    self.language.as_deref(),
                    self.own_language.as_deref(),
                    self.cancel,
                )
            {
                self.save_piece(result, offset, cache_path.as_deref());
                return check_cancel(self.cancel);
            }
            self.gpu = None;
            self.try_gpu = false;
            check_cancel(self.cancel)?;
        }

        let state = match &mut self.state {
            Some(state) => state,
            slot => slot.insert(open_state(&self.model, None)?),
        };
        let result = recognise_piece(
            state,
            &piece,
            self.language.as_deref(),
            self.own_language.as_deref(),
            self.threads,
            self.cancel,
        )?;
        self.save_piece(result, offset, cache_path.as_deref());
        check_cancel(self.cancel)
    }

    fn save_piece(&mut self, piece: RecognisedPiece, offset: usize, cache_path: Option<&Path>) {
        if let Some(path) = cache_path {
            let _ = piece.save(path);
        }
        self.append(piece, offset);
    }

    fn append(&mut self, piece: RecognisedPiece, offset: usize) {
        self.language = piece.language;
        let first = self.words.len();
        for mut word in piece.words {
            word.start += offset;
            word.end += offset;
            self.words.push(word);
        }
        if let Some(report) = self.on_piece {
            let words = self.words[first..]
                .iter()
                .map(|word| placed_word(word, micros))
                .filter(|word| !word.text.is_empty())
                .collect();
            report(micros(self.offset), words);
        }
    }
}

fn open_state(model: &Path, device: Option<i32>) -> Result<WhisperState> {
    whisper_rs::install_logging_hooks();
    let mut parameters = WhisperContextParameters::default();
    parameters.use_gpu(device.is_some());
    if let Some(device) = device {
        parameters.gpu_device(device);
    }
    parameters.dtw_parameters.mode = alignment(model);
    // Alignment reads the attention weights, which flash attention does not keep.
    parameters.flash_attn(false);
    let context = WhisperContext::new_with_params(model, parameters)
        .context("cannot load the speech model")?;
    context
        .create_state()
        .context("cannot start the speech model")
}

fn recognise_piece(
    state: &mut WhisperState,
    piece: &[f32],
    language: Option<&str>,
    own_language: Option<&str>,
    threads: i32,
    cancel: &AtomicBool,
) -> Result<RecognisedPiece> {
    let levels: Vec<f32> = piece.chunks(STEP).map(level_db).collect();
    let padding;
    let piece: &[f32] = if piece.len() < SHORTEST_PIECE {
        let mut short = piece.to_vec();
        short.resize(SHORTEST_PIECE, 0.0);
        padding = short;
        &padding
    } else {
        piece
    };
    let preferred = match (language, own_language) {
        (None, Some(own)) if NEAR_LANGUAGES.contains(&own) => {
            wins_close_call(state, piece, own, threads)?.then_some(own)
        }
        _ => None,
    };
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_language(Some(language.or(preferred).unwrap_or("auto")));
    params.set_token_timestamps(true);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    // SAFETY: `full` calls back only while it runs, and `cancel` outlives it.
    unsafe {
        params.set_abort_callback(Some(is_cancelled));
        params.set_abort_callback_user_data(std::ptr::from_ref(cancel) as *mut c_void);
    }

    state
        .full(params, piece)
        .context("cannot transcribe the sound")?;

    let end_of_text = state.full_lang_id_from_state();
    let mut words: Vec<RawWord> = Vec::new();
    for segment in state.as_iter() {
        if segment.no_speech_probability() > MAX_NO_SPEECH {
            continue;
        }
        let first_word = words.len();
        let mut is_new_segment = true;
        for index in 0..segment.n_tokens() {
            let Some(token) = segment.get_token(index) else {
                continue;
            };
            let bytes = token.to_bytes()?;
            // Marks such as the end of text and time stamps are written "[_...]".
            if bytes.starts_with(b"[_") || bytes.starts_with(b"<|") {
                continue;
            }
            let data = token.token_data();
            // Whisper counts in hundredths of a second.
            let at = |time: i64| time.max(0) as usize * STEP;
            let (start, end) = (at(data.t0), at(data.t1));
            let is_punctuation = bytes
                .iter()
                .all(|byte| byte.is_ascii_punctuation() || *byte == b' ');
            let aligned = (data.t_dtw >= 0 && !is_punctuation).then(|| at(data.t_dtw));

            match words.last_mut() {
                Some(word) if !is_new_segment && !bytes.starts_with(b" ") => {
                    word.text.extend_from_slice(bytes);
                    word.probabilities.push(data.p);
                    word.end = word.end.max(end);
                    if let Some(point) = aligned {
                        let first = word.aligned.map_or(point, |(first, _)| first);
                        word.aligned = Some((first, point));
                    }
                }
                _ => words.push(RawWord {
                    start,
                    end,
                    text: bytes.to_vec(),
                    probabilities: vec![data.p],
                    aligned: aligned.map(|point| (point, point)),
                }),
            }
            is_new_segment = false;
        }

        let probabilities = words[first_word..]
            .iter()
            .flat_map(|word| &word.probabilities);
        let count = probabilities.clone().count().max(1);
        if probabilities.sum::<f32>() / (count as f32) < MIN_CONFIDENCE {
            words.truncate(first_word);
        }
    }
    words.retain(|word| {
        String::from_utf8_lossy(&word.text)
            .chars()
            .any(char::is_alphanumeric)
    });

    let language = language.or_else(|| {
        (!words.is_empty())
            .then(|| whisper_rs::get_lang_str(end_of_text))
            .flatten()
    });
    let quiet = quiet_level(&levels);
    let is_voice = |step: usize| levels.get(step).is_some_and(|level| *level >= quiet);
    let mut previous_end = 0;
    for word in &mut words {
        place(word, previous_end, is_voice);
        previous_end = word.end;
    }

    Ok(RecognisedPiece {
        language: language.map(str::to_owned),
        words,
    })
}

/// Whether the sound is in a near language and the person's own is not far behind it.
fn wins_close_call(
    state: &mut WhisperState,
    piece: &[f32],
    own: &str,
    threads: i32,
) -> Result<bool> {
    let threads = threads as usize;
    state
        .pcm_to_mel(piece, threads)
        .context("cannot prepare the sound")?;
    let (top, probabilities) = state
        .lang_detect(0, threads)
        .context("cannot tell the language")?;
    let is_near = whisper_rs::get_lang_str(top).is_some_and(|top| NEAR_LANGUAGES.contains(&top));
    let probability = |id: i32| probabilities.get(id as usize).copied().unwrap_or_default();
    let own = whisper_rs::get_lang_id(own).map_or(0.0, probability);

    Ok(is_near && own >= probability(top) * OWN_LANGUAGE_SHARE)
}

fn prepare_cache(folder: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(PRIVATE_CACHE_MODE);
    builder.create(folder)?;
    let metadata = fs::symlink_metadata(folder)?;
    ensure!(metadata.is_dir(), "the speech cache is not a directory");
    #[cfg(unix)]
    fs::set_permissions(folder, fs::Permissions::from_mode(PRIVATE_CACHE_MODE))?;
    Ok(())
}

fn micros(sample: usize) -> i64 {
    sample as i64 * 1_000_000 / RATE as i64
}

fn placed_word(word: &RawWord, ticks: impl Fn(usize) -> i64) -> Word {
    Word {
        start: ticks(word.start),
        end: ticks(word.end),
        text: String::from_utf8_lossy(&word.text).trim().to_owned(),
        confidence: word.probabilities.iter().sum::<f32>() / word.probabilities.len() as f32,
    }
}

unsafe extern "C" fn is_cancelled(flag: *mut c_void) -> bool {
    // SAFETY: the pointer is the `AtomicBool` set above.
    unsafe { &*flag.cast::<AtomicBool>() }.load(Ordering::Relaxed)
}

/// The middle of the quietest tenth of a second.
fn quietest(sound: &[f32]) -> usize {
    let width = STEP * 10;
    let (index, _) = sound
        .chunks_exact(width)
        .map(level_db)
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap_or((0, 0.0));

    index * width + width / 2
}

/// Alignment needs to know the model; a file of another name keeps Whisper's rough times.
fn alignment(model: &Path) -> DtwMode<'static> {
    let model_preset = match model.file_name().and_then(|name| name.to_str()) {
        Some("ggml-large-v3-turbo-q5_0.bin") => DtwModelPreset::LargeV3Turbo,
        Some("ggml-small-q5_1.bin") => DtwModelPreset::Small,
        _ => return DtwMode::None,
    };

    DtwMode::ModelPreset { model_preset }
}

/// A word starts where the one before ends, past any quiet, and ends with the voice.
fn place(word: &mut RawWord, previous_end: usize, is_voice: impl Fn(usize) -> bool) {
    if let Some((first, last)) = word.aligned {
        let quiet = (previous_end / STEP..first / STEP)
            .rev()
            .find(|&step| !is_voice(step));
        word.start = quiet.map_or(previous_end, |step| (step + 1) * STEP);
        word.end = last + ALIGNMENT_LAG;
    } else if let Some(voiced) = (word.start / STEP..word.end / STEP).find(|&step| is_voice(step)) {
        word.start = word.start.max(voiced * STEP);
    }

    let steps = word.start / STEP..word.end / STEP;
    if let Some(voiced) = steps.rev().find(|&step| is_voice(step)) {
        word.end = word.end.min((voiced + 1) * STEP);
    }
    word.end = word.end.max(word.start + STEP);
}
