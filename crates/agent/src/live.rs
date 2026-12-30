use std::collections::BTreeMap;
use std::sync::{MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reqwest::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::{Response, StatusCode, Upgraded};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot::{self, error::TryRecvError};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};
use tracing::{Level, Span, instrument};

use crate::ledger::{Ledger, Reservation};
use crate::openrouter::{
    ApiError, CONNECT_TIMEOUT, Client, before_sending, generation_header, http_builder, refusal,
};
use crate::requests::{Checked, Reserved, TranscribeRequest};
use crate::tools::base64;

const REALTIME_PATH: &str = "/api/alpha/realtime";
const SPEECH_RATE: u32 = 16_000;
/// A commit needs a chunk to ride on: 100 ms of silence.
const LAST_CHUNK_BYTES: usize = 3_200;
const SEND_WAIT: Duration = Duration::from_secs(10);
const FINAL_WAIT: Duration = Duration::from_secs(3);
/// After committed words: the server can still be writing out a later segment.
const QUIET_WAIT: Duration = Duration::from_secs(1);
const CLOSE_WAIT: Duration = Duration::from_millis(500);
/// The session ends this long before the held seconds are over.
const DEADLINE_MARGIN: Duration = Duration::from_secs(1);
const MAX_FRAME_BYTES: usize = 256 * 1024;
const MAX_TRANSCRIPT_CHARS: usize = 20_000;

/// The words of a live session so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dictated {
    /// Final words.
    pub committed: String,
    /// The words after them, which the next version replaces.
    pub partial: String,
}

/// The pieces of sound of `Client::dictate`: PCM16 mono at 16 kHz.
pub type AudioReceiver = UnboundedReceiver<Vec<u8>>;

pub fn audio_channel() -> (UnboundedSender<Vec<u8>>, AudioReceiver) {
    unbounded_channel()
}

/// Dropped, the sender cancels the session of `Client::dictate`.
pub type CancelSender = oneshot::Sender<()>;
pub type CancelReceiver = oneshot::Receiver<()>;

pub fn cancel_channel() -> (CancelSender, CancelReceiver) {
    oneshot::channel()
}

type Socket = WebSocketStream<Upgraded>;

/// A session that was asked for and is not paid yet.
pub(crate) struct OpenSession {
    reservation: Reservation,
    opened: Instant,
    held_seconds: u32,
}

impl OpenSession {
    fn settle(self) {
        let held_seconds = u128::from(self.held_seconds.max(1));
        let seconds = self.opened.elapsed().as_micros().div_ceil(1_000_000).max(1);
        let held = u128::try_from(self.reservation.estimate_micro_dollars()).unwrap_or(0);
        let cost = (held * seconds).div_ceil(held_seconds);
        let _ = self.reservation.settle(
            i64::try_from(cost).unwrap_or(i64::MAX),
            i64::try_from(seconds).ok(),
        );
    }
}

impl Ledger {
    fn dictations(&self) -> MutexGuard<'_, BTreeMap<String, OpenSession>> {
        self.dictations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// For the quit: a session left open would be a payment without an answer, which stops all
    /// paid calls. One that is still connecting pays for the seconds since it was asked for.
    pub fn settle_open_dictation(&self) {
        // Locked to the end: a settlement under way elsewhere is written before the quit.
        let mut open = self.dictations();
        while let Some((_, session)) = open.pop_first() {
            session.settle();
        }
    }
}

/// An open session costs money by the second. Dropped, however it ended, it is settled.
struct Meter {
    ledger: Ledger,
    call_id: String,
    opened: Instant,
}

impl Meter {
    fn start(reservation: Reservation, held_seconds: u32) -> Self {
        let meter = Self {
            ledger: reservation.ledger.clone(),
            call_id: reservation.call_id().to_owned(),
            opened: Instant::now(),
        };
        let session = OpenSession {
            reservation,
            opened: meter.opened,
            held_seconds,
        };
        meter
            .ledger
            .dictations()
            .insert(meter.call_id.clone(), session);

        meter
    }

    /// The seconds are paid from here, not from the request.
    fn session_began(&mut self, generation_id: Option<&str>) {
        self.opened = Instant::now();
        if let Some(session) = self.ledger.dictations().get_mut(&self.call_id) {
            session.opened = self.opened;
            if let Some(generation_id) = generation_id {
                let _ = session.reservation.save_generation(generation_id);
            }
        }
    }

    fn take(&self) -> Option<OpenSession> {
        self.ledger.dictations().remove(&self.call_id)
    }

    /// No session began.
    fn release(self) {
        if let Some(session) = self.take() {
            session.reservation.release();
        }
    }

    /// Nobody knows if a session began: the money stays held.
    fn leave_unanswered(self) {
        drop(self.take());
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        let mut open = self.ledger.dictations();
        if let Some(session) = open.remove(&self.call_id) {
            session.settle();
        }
    }
}

#[derive(Deserialize)]
struct Event {
    message_type: String,
    #[serde(default)]
    text: String,
    error: Option<Value>,
}

enum Received {
    Partial,
    Committed,
    EmptyCommit,
    Closed,
    Other,
}

impl Client {
    /// Writes out speech while it is heard, until `audio` ends. What `on_heard` was told stays
    /// true also when this fails. It ends by itself before the seconds that were paid for.
    #[instrument(
        skip_all,
        fields(call_id = checked.0.reservation.call_id(), http_status),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn dictate(
        &self,
        checked: Checked<TranscribeRequest>,
        mut audio: AudioReceiver,
        mut cancel: CancelReceiver,
        on_heard: impl FnMut(&Dictated),
    ) -> Result<(), ApiError> {
        let Checked(Reserved {
            reservation,
            request,
        }) = checked;
        // No sound, no session: a microphone that did not open costs nothing.
        let Some(first) = audio.recv().await else {
            reservation.release();
            return Ok(());
        };
        let (response, meter) = self
            .open_session(reservation, request.seconds, &mut cancel)
            .await?;

        let held = Duration::from_secs(request.seconds.into());
        let deadline = meter.opened + held.saturating_sub(DEADLINE_MARGIN);
        let mut is_audio_over = false;
        let session = transcribe(response, first, audio, on_heard, &mut is_audio_over);
        let ended = tokio::select! {
            biased;
            _ = cancel => return Ok(()),
            ended = timeout_at(deadline, session) => ended,
        };

        match ended {
            Ok(result) => result,
            Err(_) if is_audio_over => Ok(()),
            Err(_) => Err(ApiError::Disconnected),
        }
    }

    /// Money is given back for every answer that is not the upgrade: no session began.
    async fn open_session(
        &self,
        mut reservation: Reservation,
        held_seconds: u32,
        cancel: &mut CancelReceiver,
    ) -> Result<(Response, Meter), ApiError> {
        let prepared = self
            .upgrade_request(reservation.model())
            .and_then(|request| {
                before_sending(&mut reservation)?;
                match cancel.try_recv() {
                    Err(TryRecvError::Empty) => Ok(request),
                    _ => Err(ApiError::Stopped),
                }
            });
        let (request, key) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                reservation.release();
                return Err(error);
            }
        };
        let mut meter = Meter::start(reservation, held_seconds);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                if error.is_connect() {
                    meter.release();
                } else {
                    meter.leave_unanswered();
                }
                return Err(error.into());
            }
        };
        let status = response.status();
        Span::current().record("http_status", status.as_u16());
        if status != StatusCode::SWITCHING_PROTOCOLS {
            meter.release();
            let (error, ..) = refusal(response).await;
            // A key that reached its limit answers 403 too, and reads as no money.
            return Err(match error {
                ApiError::ModelRefused(403) => ApiError::NoLiveAccess,
                error => error,
            });
        }

        meter.session_began(generation_header(&response));
        let accept = response.headers().get(SEC_WEBSOCKET_ACCEPT);
        if accept
            .is_none_or(|accept| accept.as_bytes() != derive_accept_key(key.as_bytes()).as_bytes())
        {
            return Err(ApiError::Unreadable);
        }

        Ok((response, meter))
    }

    /// The request that asks for a WebSocket, and its `Sec-WebSocket-Key`.
    fn upgrade_request(&self, model: &str) -> Result<(reqwest::RequestBuilder, String), ApiError> {
        let api_key = self.key.as_ref().ok_or(ApiError::KeyRefused)?;
        // Joined to the base, so the key goes to the API's own origin.
        let mut url = self
            .base
            .join(REALTIME_PATH)
            .map_err(|_| ApiError::UnsafeAddress)?;
        url.query_pairs_mut()
            .append_pair("model", model)
            .append_pair("audio_format", "pcm_16000")
            .append_pair("commit_strategy", "vad");
        // A WebSocket is an upgrade of HTTP/1.1.
        let http = http_builder().http1_only().build()?;
        let key = generate_key();
        let request = http
            .get(url)
            .bearer_auth(api_key.secret())
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, &key)
            .timeout(CONNECT_TIMEOUT);

        Ok((request, key))
    }
}

/// All that happens on the socket. `is_audio_over` is set once only the last words are awaited.
async fn transcribe(
    response: Response,
    first: Vec<u8>,
    mut audio: AudioReceiver,
    mut on_heard: impl FnMut(&Dictated),
    is_audio_over: &mut bool,
) -> Result<(), ApiError> {
    let upgraded = response
        .upgrade()
        .await
        .map_err(|_| ApiError::Disconnected)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME_BYTES))
        .max_frame_size(Some(MAX_FRAME_BYTES));
    let mut socket = WebSocketStream::from_raw_socket(upgraded, Role::Client, Some(config)).await;

    let mut heard = Dictated::default();
    let mut piece = Some(first);
    loop {
        if let Some(piece) = piece.take() {
            send_audio(&mut socket, &piece, false).await?;
        }
        tokio::select! {
            next = audio.recv() => match next {
                Some(next) => piece = Some(next),
                None => break,
            },
            message = socket.next() => {
                if let Received::Closed = receive(message, &mut heard, &mut on_heard)? {
                    return Err(ApiError::Disconnected);
                }
            }
        }
    }
    *is_audio_over = true;

    send_audio(&mut socket, &[0; LAST_CHUNK_BYTES], true).await?;
    let latest = Instant::now() + FINAL_WAIT;
    let mut until = latest;
    let mut is_committed = false;
    let mut has_committed_words = false;
    while let Ok(message) = timeout_at(until, socket.next()).await {
        match receive(message, &mut heard, &mut on_heard) {
            Ok(Received::Committed) => {
                is_committed = true;
                has_committed_words = true;
                until = latest.min(Instant::now() + QUIET_WAIT);
            }
            Ok(Received::Partial) if has_committed_words => {
                until = latest.min(Instant::now() + QUIET_WAIT);
            }
            Ok(Received::EmptyCommit) => is_committed = true,
            Ok(Received::Closed) => break,
            Ok(Received::Partial | Received::Other) => {}
            Err(_) if is_committed => break,
            Err(error) => return Err(error),
        }
    }
    let _ = timeout(CLOSE_WAIT, socket.close(None)).await;

    Ok(())
}

async fn send_audio(socket: &mut Socket, audio: &[u8], is_last: bool) -> Result<(), ApiError> {
    let chunk = json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": base64(audio),
        "commit": is_last,
        "sample_rate": SPEECH_RATE,
    });

    timeout(SEND_WAIT, socket.send(Message::text(chunk.to_string())))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(ApiError::Disconnected)
}

fn receive(
    message: Option<Result<Message, SocketError>>,
    heard: &mut Dictated,
    on_heard: &mut impl FnMut(&Dictated),
) -> Result<Received, ApiError> {
    let frame = match message {
        Some(Ok(Message::Text(frame))) => frame,
        Some(Ok(Message::Close(_))) | None => return Ok(Received::Closed),
        Some(Ok(_)) => return Ok(Received::Other),
        Some(Err(_)) => return Err(ApiError::Disconnected),
    };
    let event: Event = serde_json::from_str(frame.as_str()).map_err(|_| ApiError::Unreadable)?;
    // The text is from the server: no control characters, and no more than a person can say.
    let room = MAX_TRANSCRIPT_CHARS.saturating_sub(heard.committed.chars().count());
    let text: String = event
        .text
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(room)
        .collect();

    match event.message_type.as_str() {
        "partial_transcript" => {
            let is_empty = text.is_empty();
            heard.partial = text;
            on_heard(heard);
            if !is_empty {
                return Ok(Received::Partial);
            }
        }
        "committed_transcript" => {
            // An empty one says nothing about the words still on the way.
            if text.is_empty() {
                return Ok(Received::EmptyCommit);
            }
            if !heard.committed.is_empty() {
                heard.committed.push(' ');
            }
            heard.committed.push_str(&text);
            heard.partial.clear();
            on_heard(heard);
            return Ok(Received::Committed);
        }
        // A short commit can be answered so; the session goes on.
        "commit_throttled" | "insufficient_audio_activity" => {}
        "auth_error" => return Err(ApiError::KeyRefused),
        "quota_exceeded" => return Err(ApiError::NoMoney),
        "rate_limited" => return Err(ApiError::RateLimit),
        _ if event.error.is_some() => return Err(ApiError::Disconnected),
        _ => {}
    }

    Ok(Received::Other)
}
