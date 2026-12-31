use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::ledger::Reservation;
use crate::models::{Usage, Work};

// The longest clip a sound model returns; the API names no length to ask for.
const MAX_SOUND_SECONDS: u32 = 360;
// The frames are at most 512 pixels on the long side or 384 high. Claude, Gemini and GPT count less
// for one, except gpt-4o-mini.
const IMAGE_TOKENS: u64 = 3_000;
// What a provider writes around the messages: its own instructions for the use of tools.
const WRAPPER_TOKENS: u64 = 1_000;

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
    fn usage(&self) -> Usage<'_>;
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

pub struct ChatRequest<'a> {
    pub messages: &'a [Value],
    pub tools: &'a [Value],
    pub max_output_tokens: u64,
    /// Video understanding, which the budget reports apart from the chat.
    pub is_watching: bool,
    /// An earlier request with the same tools to the same model.
    pub counted: Option<&'a Counted>,
}

/// A request that was answered, and the tokens the provider counted for it and its answer.
pub struct Counted {
    pub(crate) model_id: String,
    pub(crate) messages: Vec<Value>,
    pub(crate) tokens: u64,
}

impl Counted {
    /// Each counted message stands for one message at most, in the same order.
    fn uncounted<'a>(&self, messages: &'a [Value]) -> Vec<&'a Value> {
        let mut counted = self.messages.as_slice();
        let is_new = |message: &&Value| match counted.iter().position(|old| old == *message) {
            Some(place) => {
                counted = &counted[place + 1..];
                false
            }
            None => true,
        };

        messages.iter().filter(is_new).collect()
    }
}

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
pub struct SourceVideo<'a> {
    pub mp4: &'a [u8],
    pub seconds: u32,
}

pub struct ImageRequest<'a> {
    pub prompt: &'a str,
    pub references_png: &'a [&'a [u8]],
    pub aspect_ratio: Option<&'a str>,
}

pub struct MusicRequest<'a> {
    pub prompt: &'a str,
}

pub struct SoundRequest<'a> {
    pub prompt: &'a str,
}

/// The speech of the person, and nothing else.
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
            input: self.input_tokens(),
            output: self.max_output_tokens,
        }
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
            seconds: MAX_SOUND_SECONDS,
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

impl ChatRequest<'_> {
    /// The most the provider can count for the request.
    fn input_tokens(&self) -> u64 {
        let (counted, rest) = match self.counted {
            Some(counted) => (counted.tokens, counted.uncounted(self.messages)),
            None => (0, self.messages.iter().chain(self.tools).collect()),
        };

        counted + WRAPPER_TOKENS + rest.into_iter().map(most_tokens).sum::<u64>()
    }
}

fn most_tokens(message: &Value) -> u64 {
    let Some(parts) = message["content"].as_array() else {
        return most_text_tokens(&message.to_string());
    };

    parts
        .iter()
        .map(|part| {
            if part["type"] == "image_url" {
                IMAGE_TOKENS
            } else {
                most_text_tokens(&part.to_string())
            }
        })
        .sum()
}

// A token covers at least one byte of what the model reads. That can be longer than the text here:
// a provider may write a character as `\u0416`, or as the plain letters it stands for.
fn most_text_tokens(text: &str) -> u64 {
    text.chars()
        .map(|character| match character {
            '\0'..='\x7f' => 1,
            '\u{f77}'..='\u{f79}' | '\u{2000}'..='\u{2bff}' => 12,
            '\u{3200}'..='\u{33ff}' => 18,
            '\u{fdf2}'..='\u{fdfc}' => 33,
            _ => 6 * character.len_utf16() as u64,
        })
        .sum()
}
