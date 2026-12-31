use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::ledger::Reservation;
use crate::models::{Usage, Work};

// The longest clip a sound model returns; the API names no length to ask for.
const MAX_SOUND_SECONDS: u32 = 360;
// A guess on the high side: the model list names no price of one picture.
const IMAGE_TOKENS: u64 = 3_000;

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

#[derive(Clone, Copy)]
pub struct ChatRequest<'a> {
    pub messages: &'a [Value],
    pub tools: &'a [Value],
    pub max_output_tokens: u64,
    /// Video understanding, which the budget reports apart from the chat.
    pub is_watching: bool,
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
            input: input_tokens(self.messages, self.tools),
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

fn input_tokens(messages: &[Value], tools: &[Value]) -> u64 {
    let mut bytes = 0;
    let mut images = 0;
    for value in messages.iter().chain(tools) {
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

    // A token covers at least one byte, so the text cannot cost more than this.
    bytes + images * IMAGE_TOKENS
}
