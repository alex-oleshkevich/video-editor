use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::ledger::Reservation;
use crate::models::{Model, Usage, Work};

// The longest clip a sound model returns; the API names no length to ask for.
pub const MAX_SOUND_SECONDS: u32 = 360;
// What a voiceover is held at: half the usual pace of speech, and some room for pauses.
const SLOW_CHARS_PER_SECOND: usize = 8;
const SPARE_SECONDS: u32 = 10;
// A guess on the high side: the model list names no price of one picture.
const IMAGE_TOKENS: u64 = 3_000;
// What a step of the agent is held at. Text and JSON take 3 to 4 bytes a token, a frame of 512
// pixels a few hundred tokens, and most answers are a short text or a few tool calls.
const LIKELY_BYTES_PER_TOKEN: u64 = 3;
const LIKELY_IMAGE_TOKENS: u64 = 1_000;
const LIKELY_OUTPUT_TOKENS: u64 = 4_000;

#[derive(Clone, Default)]
pub struct Submission(Arc<AtomicU8>);

#[repr(u8)]
enum SubmissionState {
    Preparing,
    Started,
    Stopped,
    StoppedAfterStart,
}

impl Submission {
    pub fn stop(&self) {
        let _ = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |state| {
                if state == SubmissionState::Preparing as u8 {
                    Some(SubmissionState::Stopped as u8)
                } else if state == SubmissionState::Started as u8 {
                    Some(SubmissionState::StoppedAfterStart as u8)
                } else {
                    None
                }
            });
    }

    pub fn has_started(&self) -> bool {
        let state = self.0.load(Ordering::Relaxed);
        state == SubmissionState::Started as u8 || state == SubmissionState::StoppedAfterStart as u8
    }

    pub fn is_stopped(&self) -> bool {
        let state = self.0.load(Ordering::Relaxed);
        state == SubmissionState::Stopped as u8 || state == SubmissionState::StoppedAfterStart as u8
    }

    pub fn start(&self) -> bool {
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |state| {
                let can_start = state == SubmissionState::Preparing as u8
                    || state == SubmissionState::Started as u8;
                can_start.then_some(SubmissionState::Started as u8)
            })
            .is_ok()
    }
}

/// A request that knows its own price.
pub trait PaidRequest {
    fn work(&self) -> Work;
    /// The most it can use.
    fn usage(&self) -> Usage<'_>;

    /// `None`: no price, so no call.
    fn held_price(&self, model: &Model) -> Option<i64> {
        model.estimate(self.usage())
    }
}

/// A request together with the money held for it, from `Ledger::reserve_for`.
pub struct Reserved<R> {
    pub(crate) reservation: Reservation,
    pub(crate) request: R,
}

impl<R> Checked<R> {
    /// Asked at every attempt to send: a switch can go on between two of them.
    pub fn only_while(mut self, is_allowed: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.0.reservation.is_allowed = Some(Arc::new(is_allowed));
        self
    }
}

impl<R> Reserved<R> {
    /// What the provider takes: a request that Stop reaches, priced from a list of a known date.
    pub fn checked(mut self, submission: Submission, prices_fetched_at: u64) -> Checked<R> {
        self.reservation.submission = Some(submission);
        self.reservation.catalog_fetched_at = Some(prices_fetched_at);
        Checked(self)
    }

    pub fn release(self) {
        self.reservation.release();
    }

    pub fn estimate_micro_dollars(&self) -> i64 {
        self.reservation.estimate_micro_dollars()
    }

    /// Names the call in the ledger.
    pub fn call_id(&self) -> &str {
        self.reservation.call_id()
    }
}

/// A paid request that may go out, from `Reserved::checked`.
pub struct Checked<R>(pub(crate) Reserved<R>);

impl<R> Checked<R> {
    pub fn call_id(&self) -> &str {
        self.0.call_id()
    }
}

#[derive(Clone, Copy)]
pub struct ChatRequest<'a> {
    pub messages: &'a [Value],
    pub tools: &'a [Value],
    pub max_output_tokens: u64,
    /// Video understanding, which the budget reports apart from the chat.
    pub is_watching: bool,
    /// An earlier request of the same agent, to guess the tokens of this one.
    pub counted: Option<&'a Counted>,
}

/// The input tokens the app guessed for a request, and those the provider counted.
pub struct Counted {
    pub(crate) model_id: String,
    pub(crate) guessed_tokens: u64,
    pub(crate) counted_tokens: u64,
}

impl ChatRequest<'_> {
    fn text_bytes_and_images(&self) -> (u64, u64) {
        let mut bytes = 0;
        let mut images = 0;
        for value in self.messages.iter().chain(self.tools) {
            match value["content"].as_array() {
                Some(parts) => {
                    for part in parts {
                        if part["type"] == "image_url" {
                            images += 1;
                        } else {
                            bytes += part.to_string().len() as u64;
                        }
                    }
                }
                None => bytes += value.to_string().len() as u64,
            }
        }

        (bytes, images)
    }

    fn most_input_tokens(&self) -> u64 {
        let (bytes, images) = self.text_bytes_and_images();
        // A token covers at least one byte, so the text cannot cost more than this.
        bytes + images * IMAGE_TOKENS
    }

    pub(crate) fn guessed_input_tokens(&self) -> u64 {
        let (bytes, images) = self.text_bytes_and_images();
        bytes / LIKELY_BYTES_PER_TOKEN + images * LIKELY_IMAGE_TOKENS
    }

    fn likely_input_tokens(&self, model: &Model) -> u64 {
        let guessed = self.guessed_input_tokens();
        let Some(counted) = self
            .counted
            .filter(|counted| counted.model_id == model.model_id)
        else {
            return guessed;
        };

        let scaled = u128::from(guessed) * u128::from(counted.counted_tokens)
            / u128::from(counted.guessed_tokens.max(1));
        // The count comes from the network: a wrong one must not make the hold vanish or explode.
        u64::try_from(scaled)
            .unwrap_or(u64::MAX)
            .clamp(guessed / 2, self.most_input_tokens())
    }
}

#[derive(Clone, Copy)]
pub struct VideoRequest<'a> {
    pub prompt: &'a str,
    /// The length of the result, or of the added part of an extension.
    pub seconds: u32,
    pub resolution: &'a str,
    pub aspect_ratio: Option<&'a str>,
    /// `edit` or `extend`; `None` makes a new video.
    pub task: Option<&'a str>,
    pub first_frame_png: Option<&'a [u8]>,
    pub last_frame_png: Option<&'a [u8]>,
    pub source: Option<SourceVideo<'a>>,
}

/// Only the selected range, never the whole source.
#[derive(Clone, Copy)]
pub struct SourceVideo<'a> {
    pub mp4: &'a [u8],
    pub seconds: u32,
}

#[derive(Clone, Copy)]
pub struct ImageRequest<'a> {
    pub prompt: &'a str,
    pub references_png: &'a [&'a [u8]],
    pub aspect_ratio: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub struct MusicRequest<'a> {
    pub prompt: &'a str,
}

#[derive(Clone, Copy)]
pub struct SoundRequest<'a> {
    pub prompt: &'a str,
    /// The length the request states, if it does.
    pub seconds: Option<u32>,
}

impl SoundRequest<'_> {
    /// A voiceover quotes two or more words to say, at the start or after a colon. A quote in any
    /// other place is mostly a name in the description of a noise.
    pub fn is_voiceover(&self) -> bool {
        let parts: Vec<&str> = self.prompt.split(['"', '“', '”', '„', '«', '»']).collect();

        // Each pair is the text before a quote and the text inside it.
        let (pairs, _) = parts.as_chunks::<2>();

        pairs.iter().enumerate().any(|(index, [before, quoted])| {
            let before = before.trim_end();
            let is_said = before.ends_with(':') || (index == 0 && before.is_empty());
            is_said && quoted.split_whitespace().nth(1).is_some()
        })
    }

    // The model chooses the length: this is a likely most, not a ceiling.
    fn held_seconds(&self) -> u32 {
        if !self.is_voiceover() {
            return MAX_SOUND_SECONDS;
        }

        // All of the prompt is counted, not only the quoted words: a part of the margin.
        let spoken = self.prompt.chars().count().div_ceil(SLOW_CHARS_PER_SECOND);
        let spoken = u32::try_from(spoken).unwrap_or(MAX_SOUND_SECONDS);
        // The agent states the length: it can only raise the hold.
        let stated = self.seconds.unwrap_or(0);
        let stated = stated.saturating_add(stated / 2);

        spoken
            .max(stated)
            .saturating_add(SPARE_SECONDS)
            .min(MAX_SOUND_SECONDS)
    }
}

/// The speech of the person, and nothing else.
#[derive(Clone, Copy)]
pub struct TranscribeRequest {
    /// The most the live session can last: its price is held before it starts.
    pub seconds: u32,
}

impl PaidRequest for ChatRequest<'_> {
    fn work(&self) -> Work {
        if self.is_watching {
            Work::Watch
        } else {
            Work::Chat
        }
    }

    fn usage(&self) -> Usage<'_> {
        Usage::Tokens {
            input: self.most_input_tokens(),
            output: self.max_output_tokens,
        }
    }

    // A step of the agent is held at its likely price without the cache and can cost more: at the
    // ceiling the agent would stop long before the limit.
    fn held_price(&self, model: &Model) -> Option<i64> {
        if self.is_watching {
            return model.estimate(self.usage());
        }

        model.price_of(Usage::Tokens {
            input: self.likely_input_tokens(model),
            output: self.max_output_tokens.min(LIKELY_OUTPUT_TOKENS),
        })
    }
}

impl PaidRequest for VideoRequest<'_> {
    fn work(&self) -> Work {
        match self.source {
            Some(_) => Work::EditVideo,
            None => Work::CreateVideo,
        }
    }

    fn usage(&self) -> Usage<'_> {
        let source_seconds = self.source.as_ref().map_or(0, |source| source.seconds);
        // An edit keeps the length of its source. A source of no length has no price.
        let seconds = match self.task {
            _ if self.source.is_some() && source_seconds == 0 => 0,
            Some("edit") => self.seconds.max(source_seconds),
            _ => self.seconds,
        };
        let frames = [self.first_frame_png, self.last_frame_png];

        Usage::Video {
            seconds,
            resolution: self.resolution,
            input_video_seconds: source_seconds,
            input_images: frames.iter().flatten().count() as u32,
        }
    }
}

impl PaidRequest for ImageRequest<'_> {
    fn work(&self) -> Work {
        Work::Image
    }

    fn usage(&self) -> Usage<'_> {
        Usage::Images {
            inputs: self.references_png.len() as u32,
        }
    }
}

impl PaidRequest for MusicRequest<'_> {
    fn work(&self) -> Work {
        Work::Music
    }

    fn usage(&self) -> Usage<'_> {
        Usage::Song
    }
}

impl PaidRequest for SoundRequest<'_> {
    fn work(&self) -> Work {
        Work::Sound
    }

    fn usage(&self) -> Usage<'_> {
        Usage::Sound {
            seconds: self.held_seconds(),
        }
    }
}

impl PaidRequest for TranscribeRequest {
    fn work(&self) -> Work {
        Work::Transcribe
    }

    fn usage(&self) -> Usage<'_> {
        Usage::Speech {
            seconds: self.seconds,
        }
    }
}
