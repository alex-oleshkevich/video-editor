use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, LOCATION, RETRY_AFTER};
use reqwest::redirect::Policy;
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tracing::{Level, Span, instrument};
use ulid::Ulid;

use crate::Shortfall;
use crate::key::ApiKey;
use crate::ledger::{LedgerError, Reservation, SOUND_POLL, UnfinishedVideo};
use crate::models::{Catalog, micro_dollars};
use crate::requests::{
    ChatRequest, Checked, ImageRequest, MusicRequest, Reserved, SoundRequest, Submission,
    VideoRequest,
};
use crate::tools::base64;

const API_BASE: &str = "https://openrouter.ai/api/v1/";
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const STREAM_TIMEOUT: Duration = Duration::from_secs(600);
// Keep-alive lines reset the idle timeout, so a chat also waits no longer than this for data.
const DATA_TIMEOUT: Duration = Duration::from_secs(180);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);
const MAX_JOB_WAIT: Duration = Duration::from_secs(1800);
const FIRST_POLL_DELAY: Duration = Duration::from_secs(1);
const MAX_POLL_DELAY: Duration = Duration::from_secs(30);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(20);
const MAX_ATTEMPTS: u32 = 3;
// Each wait is twice the one before: together about eight minutes.
const FIRST_PRICE_DELAY: Duration = Duration::from_secs(1);
const PRICE_ATTEMPTS: u32 = 9;
// Other purchases wait for all the questions together, and "Count estimate" for a single one.
const PRICE_DEADLINE: Duration = Duration::from_secs(9 * 60);
const PRICE_QUESTION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: u32 = 3;
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;
const MAX_CHAT_BYTES: usize = 16 * 1024 * 1024;
const MAX_MEDIA_BYTES: usize = 128 * 1024 * 1024;
const MAX_VIDEO_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TOOL_CALLS: usize = 32;
const PICO_PER_TOKEN_IN_A_DOLLAR_PER_MILLION: f64 = 1_000_000.0;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("the model prices expired")]
    PriceExpired,
    #[error("the provider receipt could not be saved")]
    Receipt,
    #[error(transparent)]
    Budget(LedgerError),
    #[error("the person allows no such request now")]
    Barred,
    #[error("the person stopped the request before it was sent")]
    Stopped,
    #[error("OpenRouter refused the key")]
    KeyRefused,
    #[error("there is no money on the OpenRouter key")]
    NoMoney,
    #[error("OpenRouter asks to wait")]
    RateLimit,
    #[error("the model refused the request ({0})")]
    ModelRefused(u16),
    #[error("no provider offers the model under the price limit")]
    NoProvider,
    #[error("the model did not make the video")]
    JobFailed,
    #[error("the network failed")]
    Network,
    #[error("the live session broke off")]
    Disconnected,
    #[error("the key has no access to live speech")]
    NoLiveAccess,
    #[error("the answer broke off before its end")]
    BrokenStream,
    #[error("the answer took too long")]
    Timeout,
    #[error("the answer is larger than the app takes")]
    TooLarge,
    #[error("the address of a file is not a public https address")]
    UnsafeAddress,
    #[error("OpenRouter answered with an error ({0})")]
    Server(u16),
    #[error("OpenRouter answered with something the app cannot read")]
    Unreadable,
    #[error("the file could not be written: {0}")]
    File(#[from] std::io::Error),
}

impl From<reqwest::Error> for ApiError {
    // The text of the library error holds the URL, which can be a signed one.
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network
        }
    }
}

// An error goes to the log with its code, and a provider can put any number there: 0 is any other.
fn http_code(code: u64) -> u16 {
    let code = u16::try_from(code).ok();
    code.filter(|code| (300..600).contains(code)).unwrap_or(0)
}

fn status_error(code: u16, is_key_limit: bool) -> ApiError {
    match code {
        401 => ApiError::KeyRefused,
        402 => ApiError::NoMoney,
        403 if is_key_limit => ApiError::NoMoney,
        429 => ApiError::RateLimit,
        408 => ApiError::Timeout,
        400 | 403 | 404 | 413 | 422 => ApiError::ModelRefused(code),
        _ => ApiError::Server(code),
    }
}

pub(crate) fn block_on<T>(
    future: impl Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

// The calls of an app with another kind of executor run here.
pub(crate) static RUNTIME: LazyLock<std::io::Result<Handle>> = LazyLock::new(|| {
    // Multi-thread, so a ledger step that waits for its file does not stop the other calls.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();
    std::thread::Builder::new()
        .name("paid-calls".to_owned())
        .spawn(move || runtime.block_on(std::future::pending::<()>()))?;

    Ok(handle)
});

struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs `future` for any executor. Dropping the answer stops the work; `None` when it died.
pub fn in_background<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> impl Future<Output = Option<T>> {
    let running = RUNTIME
        .as_ref()
        .ok()
        .map(|handle| AbortOnDrop(handle.spawn(future)));

    async move {
        let mut running = running?;
        (&mut running.0).await.ok()
    }
}

#[derive(Debug)]
pub struct ToolUse {
    pub tool_call_id: String,
    pub name: String,
    /// JSON text, as the model wrote it.
    pub arguments: String,
}

#[derive(Debug)]
pub struct Reply {
    pub text: String,
    pub tool_uses: Vec<ToolUse>,
    /// Sent back unchanged with the results of the tools, or the model loses its train of thought.
    pub reasoning_details: Vec<Value>,
    /// Set when the provider says the answer is not a whole one.
    pub shortfall: Option<Shortfall>,
    /// `None` when the answer named no price; the ledger then keeps the estimate.
    pub cost_micro_dollars: Option<i64>,
    /// Of the request, as the provider counted them.
    pub prompt_tokens: Option<u64>,
}

/// Every connection that carries the key is made with these.
pub(crate) fn http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(IDLE_TIMEOUT)
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        // A proxy from the environment would see the key and skip the address check.
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnly))
}

/// The last checks of a paid request. On an error nothing may be sent, and the money goes back.
/// It waits while a sound is being made or a price is asked for, unless the person stops the call.
pub(crate) async fn before_sending(reservation: &mut Reservation) -> Result<(), ApiError> {
    let is_stopped = |reservation: &Reservation| {
        let submission = reservation.submission.as_ref();
        submission.is_some_and(Submission::is_stopped)
    };
    let checked = loop {
        match reservation.check_before_sending() {
            Err(error) if error.is_price_pending() && !is_stopped(reservation) => {
                sleep(SOUND_POLL).await;
            }
            checked => break checked,
        }
    };
    // After the wait: the prices can expire during it.
    if reservation
        .catalog_fetched_at
        .is_some_and(|date| !Catalog::prices_are_fresh(date))
    {
        return Err(ApiError::PriceExpired);
    }
    let checked = checked.and_then(|()| reservation.prepare_receipt());
    if let Err(error) = checked {
        return Err(match error {
            LedgerError::CostIncreased { .. }
            | LedgerError::OverLimit { .. }
            | LedgerError::NeedsConfirmation { .. } => ApiError::Budget(error),
            error if error.is_price_pending() => ApiError::Stopped,
            _ => ApiError::Receipt,
        });
    }
    if reservation
        .is_allowed
        .as_ref()
        .is_some_and(|is_allowed| !is_allowed())
    {
        return Err(ApiError::Barred);
    }
    if reservation
        .submission
        .as_ref()
        .is_some_and(|submission| !submission.start())
    {
        return Err(ApiError::Stopped);
    }
    Ok(())
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    pub(crate) base: Url,
    pub(crate) key: Option<ApiKey>,
    is_local: bool,
    request_timeout: Duration,
}

impl Client {
    /// Without a key only the public lists work.
    pub fn new(key: Option<ApiKey>) -> Result<Self, ApiError> {
        Self::build(key, API_BASE, false, REQUEST_TIMEOUT)
    }

    /// For tests: a server on this computer, in plain HTTP.
    pub fn with_local_server(
        key: Option<ApiKey>,
        base: &str,
        request_timeout: Duration,
    ) -> Result<Self, ApiError> {
        let host = Url::parse(base)
            .ok()
            .and_then(|url| url.host_str()?.parse().ok());
        if !host.is_some_and(|host: IpAddr| host.is_loopback()) {
            return Err(ApiError::UnsafeAddress);
        }
        Self::build(key, base, true, request_timeout)
    }

    fn build(
        key: Option<ApiKey>,
        base: &str,
        is_local: bool,
        request_timeout: Duration,
    ) -> Result<Self, ApiError> {
        let http = http_builder().build()?;
        let base = Url::parse(base).map_err(|_| ApiError::UnsafeAddress)?;

        Ok(Self {
            http,
            base,
            key,
            is_local,
            request_timeout,
        })
    }

    // The key goes to the API's own origin and nowhere else.
    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        let is_api = url.origin() == self.base.origin();
        let request = self.http.request(method, url);
        match &self.key {
            Some(key) if is_api => request.bearer_auth(key.secret()),
            _ => request,
        }
    }

    fn url(&self, path: &str) -> Result<Url, ApiError> {
        self.base.join(path).map_err(|_| ApiError::UnsafeAddress)
    }

    /// An address that came in an answer.
    fn checked(&self, address: &str) -> Result<Url, ApiError> {
        let url = self
            .base
            .join(address)
            .map_err(|_| ApiError::UnsafeAddress)?;
        if url.origin() == self.base.origin() {
            return Ok(url);
        }

        let host = url.host_str().ok_or(ApiError::UnsafeAddress)?;
        let literal: Option<IpAddr> = host.trim_matches(['[', ']']).parse().ok();
        let is_this_computer = self.is_local && literal.is_some_and(|ip| ip.is_loopback());
        let is_public = url.scheme() == "https" && literal.is_none_or(is_public);
        if is_this_computer || is_public {
            Ok(url)
        } else {
            Err(ApiError::UnsafeAddress)
        }
    }

    /// A GET changes nothing and costs nothing, so it is tried again.
    async fn get(&self, url: Url) -> Result<Response, ApiError> {
        let mut attempt = 1;
        loop {
            let sent = self
                .request(Method::GET, url.clone())
                .timeout(self.request_timeout)
                .send()
                .await;
            let (error, wait) = match sent {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let status = response.status();
                    let wait = retry_after(&response);
                    let (error, ..) = refusal(response).await;
                    if status != StatusCode::TOO_MANY_REQUESTS && !status.is_server_error() {
                        return Err(error);
                    }
                    (error, wait)
                }
                Err(error) => (error.into(), RETRY_DELAY),
            };
            if attempt == MAX_ATTEMPTS {
                return Err(error);
            }
            tracing::debug!(attempt, "read retried");
            sleep(wait).await;
            attempt += 1;
        }
    }

    /// Asks OpenRouter whether the key works. It blocks: call it off the UI thread.
    pub fn check_key(&self) -> Result<(), ApiError> {
        block_on(self.public::<Value>("key"))?;
        Ok(())
    }

    pub(crate) async fn public<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiError> {
        json_body(self.get(self.url(path)?).await?, MAX_JSON_BYTES).await
    }

    /// Sends a paid request once. It goes again only after an answer that surely cost nothing,
    /// and the money is given back only then.
    async fn submit(
        &self,
        path: &str,
        body: &Value,
        deadline: Option<Duration>,
        mut reservation: Reservation,
    ) -> Result<(Response, Reservation), ApiError> {
        let url = match self.url(path) {
            Ok(url) if self.key.is_some() => url,
            url => {
                reservation.release();
                return Err(url.err().unwrap_or(ApiError::KeyRefused));
            }
        };
        let body = body.to_string();
        let mut attempt = 1;
        loop {
            let mut request = self
                .request(Method::POST, url.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone());
            if let Some(deadline) = deadline {
                request = request.timeout(deadline);
            }
            if let Err(error) = before_sending(&mut reservation).await {
                reservation.release();
                return Err(error);
            }
            let sent = request.send().await;
            let (error, is_free, wait) = match sent {
                Ok(response) if response.status().is_success() => {
                    if let Some(id) = generation_header(&response) {
                        let _ = reservation.save_generation(id);
                    }
                    return Ok((response, reservation));
                }
                Ok(response) => {
                    let status = response.status();
                    let wait = retry_after(&response);
                    Span::current().record("http_status", http_code(status.as_u16().into()));
                    // https://openrouter.ai/docs/api_reference/errors-and-debugging
                    let (error, generation_id, is_unrouted) = refusal(response).await;
                    let is_free = is_unrouted
                        || status.as_u16() == 401
                        || (status.as_u16() == 400 && path == "videos")
                        || matches!(error, ApiError::NoMoney);
                    if !is_free && let Some(id) = generation_id.as_deref() {
                        let _ = reservation.save_generation(id);
                        if let Some(cost) = self.generation_cost(Some(id)).await {
                            let _ = reservation.record(cost, None);
                        }
                    }
                    (error, is_free, wait)
                }
                Err(error) => {
                    let is_free = error.is_connect();
                    (error.into(), is_free, RETRY_DELAY)
                }
            };
            let may_retry = is_free && matches!(error, ApiError::RateLimit | ApiError::Network);
            if !may_retry || attempt == MAX_ATTEMPTS {
                if is_free {
                    reservation.release();
                }
                return Err(error);
            }
            tracing::debug!(attempt, "paid call not accepted, sent again");
            sleep(wait).await;
            attempt += 1;
        }
    }

    /// `on_text` gets the reply piece by piece.
    pub async fn chat(
        &self,
        checked: Checked<ChatRequest<'_>>,
        on_text: impl FnMut(&str),
    ) -> Result<Reply, ApiError> {
        // Watching has no one to stop it; a chat answer lasts as long as it sends data.
        let deadline = checked.0.request.is_watching.then_some(STREAM_TIMEOUT);
        let (body, reservation) = Self::chat_body(checked);
        self.chat_paid(body, reservation, deadline, on_text).await
    }

    pub(crate) fn chat_body(checked: Checked<ChatRequest<'_>>) -> (Value, Reservation) {
        let Checked(Reserved {
            reservation,
            request,
        }) = checked;
        let mut body = json!({
            "model": reservation.model(),
            "messages": request.messages,
            "max_tokens": request.max_output_tokens,
            "stream": true,
        });
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools);
        }
        // Claude caches only when asked; the other chat models cache by themselves.
        let model_id = reservation.model().trim_start_matches('~');
        if !request.is_watching && model_id.starts_with("anthropic/") {
            let mark = json!({ "type": "ephemeral" });
            body["cache_control"] = mark.clone();
            // An entry is written only at a mark: this one outlives a turn that changes messages.
            if let Some(system) = body["messages"].get_mut(0)
                && system["role"] == "system"
                && let Some(text) = system["content"].as_str()
            {
                system["content"] =
                    json!([{ "type": "text", "text": text, "cache_control": mark }]);
            }
        }
        // Reasoning tokens count against max_tokens: much of it leaves no answer, still billed.
        let effort = if request.is_watching {
            "minimal"
        } else {
            "low"
        };
        body["reasoning"] = json!({ "effort": effort });
        // OpenRouter routes to any provider, also to one far above the listed price.
        if let Some((input, output)) = reservation.token_prices {
            let per_million = |pico: u64| pico as f64 / PICO_PER_TOKEN_IN_A_DOLLAR_PER_MILLION;
            body["provider"] = json!({
                "max_price": { "prompt": per_million(input), "completion": per_million(output) }
            });
        }
        (body, reservation)
    }

    #[instrument(
        skip_all,
        fields(call_id = reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub(crate) async fn chat_paid(
        &self,
        body: Value,
        reservation: Reservation,
        deadline: Option<Duration>,
        mut on_text: impl FnMut(&str),
    ) -> Result<Reply, ApiError> {
        let started = Instant::now();
        let (response, reservation) = self
            .submit("chat/completions", &body, deadline, reservation)
            .await?;
        let mut reply = Streamed::default();
        read_stream(
            response,
            MAX_CHAT_BYTES,
            &reservation,
            true,
            DATA_TIMEOUT.min(self.request_timeout),
            &mut reply,
            &mut on_text,
        )
        .await?;
        tracing::info!(
            model = body["model"].as_str(),
            finish_reason = reply.finish_reason,
            prompt_tokens = reply.prompt_tokens,
            cached_tokens = reply.cached_tokens,
            completion_tokens = reply.completion_tokens,
            text_bytes = reply.text.len(),
            tool_call_count = reply.tool_uses.len(),
            duration_ms = started.elapsed().as_millis() as u64,
            "chat answered"
        );

        Ok(Reply {
            text: reply.text,
            tool_uses: reply.tool_uses.into_values().filter(is_call).collect(),
            reasoning_details: reply.reasoning_details,
            shortfall: reply.shortfall,
            cost_micro_dollars: reply.cost,
            prompt_tokens: reply
                .prompt_tokens
                .and_then(|tokens| u64::try_from(tokens).ok()),
        })
    }

    /// A song or a fragment of music, saved to `destination`.
    #[instrument(
        skip_all,
        fields(call_id = checked.0.reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn music(
        &self,
        checked: Checked<MusicRequest<'_>>,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let Checked(reserved) = checked;
        let body = json!({
            "model": reserved.reservation.model(),
            "messages": [{ "role": "user", "content": reserved.request.prompt }],
            "modalities": ["text", "audio"],
            "stream": true,
        });
        let (response, reservation) = self
            .submit(
                "chat/completions",
                &body,
                Some(STREAM_TIMEOUT),
                reserved.reservation,
            )
            .await?;
        let mut reply = Streamed::default();
        let stream = read_stream(
            response,
            MAX_MEDIA_BYTES,
            &reservation,
            false,
            STREAM_TIMEOUT,
            &mut reply,
            &mut |_| {},
        )
        .await;
        let complete = stream.is_ok();
        let saved = match stream {
            Ok(()) if reply.audio.is_empty() => Err(ApiError::Unreadable),
            Ok(()) => save(destination, &reply.audio).await,
            Err(error) => Err(error),
        };
        if let Some(cost) = reply.cost.filter(|cost| *cost > 0 || complete) {
            let _ = reservation.settle(cost, None);
        }
        saved
    }

    /// A sound effect as MP3. The answer is the file itself; its price comes from a second read,
    /// which goes on after the answer while OpenRouter does not have it yet.
    #[instrument(
        skip_all,
        fields(call_id = checked.0.reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn sound(
        &self,
        checked: Checked<SoundRequest<'_>>,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let Checked(reserved) = checked;
        let body = json!({
            "model": reserved.reservation.model(),
            "input": reserved.request.prompt,
            "response_format": "mp3",
        });
        let (response, reservation) = self
            .submit(
                "audio/speech",
                &body,
                Some(self.request_timeout),
                reserved.reservation,
            )
            .await?;
        let generation_id = generation_header(&response).map(str::to_owned);
        let saved = match bytes(response, MAX_MEDIA_BYTES).await {
            Ok(audio) => save(destination, &audio).await,
            Err(error) => Err(error),
        };
        match self.generation_cost(generation_id.as_deref()).await {
            Some(cost) => {
                let _ = reservation.settle(cost, None);
            }
            None if generation_id.is_some() => self.ask_price_later(reservation),
            None => {}
        }

        saved
    }

    // Other purchases wait as long as this asks: the API names no longest clip, so nothing proves
    // that speech costs at most its estimate.
    fn ask_price_later(&self, reservation: Reservation) {
        let client = self.clone();
        let ledger = reservation.ledger.clone();
        let call_id = reservation.call_id().to_owned();
        // Taken before the call ends: in between, its price would read as one that nobody asks for.
        let asking = ledger.claim_price(&call_id);
        drop(reservation);
        tokio::spawn(async move {
            let questions = async {
                let mut delay = FIRST_PRICE_DELAY;
                for _ in 0..PRICE_ATTEMPTS {
                    sleep(delay).await;
                    delay *= 2;
                    // It fails while another one asks; the person can also count the estimate.
                    let question = ledger.recover_payment(&client, &call_id);
                    let _ = timeout(PRICE_QUESTION_TIMEOUT, question).await;
                    if matches!(ledger.was_settled(&call_id), Ok(true)) {
                        break;
                    }
                }
            };
            let _ = timeout(PRICE_DEADLINE, questions).await;
            drop(asking);
            ledger.price_asked.notify_one();
        });
    }

    /// A picture, saved to `destination`.
    #[instrument(
        skip_all,
        fields(call_id = checked.0.reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn image(
        &self,
        checked: Checked<ImageRequest<'_>>,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let Checked(reserved) = checked;
        let Reserved {
            reservation,
            request,
        } = reserved;
        let mut body = json!({ "model": reservation.model(), "prompt": request.prompt });
        if !request.references_png.is_empty() {
            let references: Vec<Value> = request
                .references_png
                .iter()
                .map(|png| image_part(png))
                .collect();
            body["input_references"] = json!(references);
        }
        if let Some(aspect_ratio) = request.aspect_ratio {
            body["aspect_ratio"] = json!(aspect_ratio);
        }
        let (response, reservation) = self
            .submit("images", &body, Some(self.request_timeout), reservation)
            .await?;

        let answer: ImageAnswer = json_body(response, MAX_MEDIA_BYTES).await?;
        let picture = answer
            .data
            .first()
            .and_then(|picture| unbase64(picture.b64_json.as_deref()?));
        let saved = match picture {
            Some(picture) => save(destination, &picture).await,
            None => Err(ApiError::Unreadable),
        };
        if let Some(cost) = answer.usage.as_ref().and_then(UsageBlock::cost) {
            let _ = reservation.settle(cost, Some(1));
        }
        saved
    }

    /// Submits the job, waits for it and downloads the file. Dropping the future stops the wait;
    /// the money stays reserved and `resume_video` picks the job up again.
    #[instrument(
        skip_all,
        fields(call_id = checked.0.reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn video(
        &self,
        checked: Checked<VideoRequest<'_>>,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let Checked(reserved) = checked;
        let body = video_body(reserved.reservation.model(), &reserved.request);
        let (response, reservation) = self
            .submit(
                "videos",
                &body,
                Some(self.request_timeout),
                reserved.reservation,
            )
            .await?;
        let job: Job = json_body(response, MAX_JSON_BYTES).await?;
        job.save_generation(&reservation);
        let polling_url = self.polling_url(&job.address().ok_or(ApiError::Unreadable)?)?;
        reservation
            .save_job(Some(polling_url.as_str()))
            .map_err(|_| ApiError::Receipt)?;

        let seconds = i64::from(reserved.request.seconds);
        self.finish_video(reservation, polling_url, Some(seconds), destination)
            .await
    }

    /// For a job that an earlier run of the app left: nothing is submitted or paid again.
    #[instrument(
        skip_all,
        fields(call_id = video.reservation.call_id(), http_status, stream_code),
        level = Level::WARN,
        err(Debug, level = Level::WARN)
    )]
    pub async fn resume_video(
        &self,
        video: UnfinishedVideo,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let polling_url = self.polling_url(&video.job)?;
        self.finish_video(video.reservation, polling_url, None, destination)
            .await
    }

    fn polling_url(&self, address: &str) -> Result<Url, ApiError> {
        let url = self.checked(address)?;
        let jobs = self.url("videos/")?;
        let is_a_job = url
            .path()
            .strip_prefix(jobs.path())
            .is_some_and(|job| !job.is_empty());
        if url.origin() != self.base.origin() || !is_a_job {
            return Err(ApiError::UnsafeAddress);
        }
        Ok(url)
    }

    async fn finish_video(
        &self,
        reservation: Reservation,
        polling_url: Url,
        seconds: Option<i64>,
        destination: &Path,
    ) -> Result<(), ApiError> {
        let started = Instant::now();
        let mut delay = FIRST_POLL_DELAY;
        let job = loop {
            sleep(delay).await;
            delay = (delay * 2).min(MAX_POLL_DELAY);
            let polled: Result<Job, ApiError> = match self.get(polling_url.clone()).await {
                Ok(response) => json_body(response, MAX_JSON_BYTES).await,
                Err(error) => Err(error),
            };
            if let Ok(job) = &polled {
                job.save_generation(&reservation);
            }
            match polled {
                Ok(job) if !matches!(job.status.as_str(), "pending" | "in_progress") => break job,
                // The job runs on whatever happens to the line.
                Ok(_)
                | Err(
                    ApiError::Network
                    | ApiError::Timeout
                    | ApiError::Server(_)
                    | ApiError::RateLimit,
                ) => {}
                // The job is kept: a bad key or a lost route today says nothing about it.
                Err(error) => return Err(error),
            }
            if started.elapsed() > MAX_JOB_WAIT {
                return Err(ApiError::Timeout);
            }
        };

        // A failed job can be billed too.
        let cost = match job.usage.as_ref().and_then(UsageBlock::cost) {
            Some(cost) => Some(cost),
            None => self.generation_cost(job.generation_id.as_deref()).await,
        };
        if let Some(cost) = cost {
            reservation
                .record(cost, seconds)
                .map_err(|_| ApiError::Receipt)?;
        }
        if job.status != "completed" {
            if matches!(job.status.as_str(), "failed" | "cancelled") {
                reservation.save_job(None).map_err(|_| ApiError::Receipt)?;
            }
            return Err(ApiError::JobFailed);
        }
        let address = job.unsigned_urls.unwrap_or_default();
        let address = address.first().ok_or(ApiError::Unreadable)?;

        let mut attempt = 1;
        loop {
            match self.download(address, destination).await {
                Ok(()) => break,
                Err(ApiError::Network | ApiError::Timeout | ApiError::Server(_))
                    if attempt < MAX_ATTEMPTS =>
                {
                    sleep(RETRY_DELAY).await;
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        }
        if cost.is_none() {
            reservation.mark_unconfirmed();
        }

        Ok(())
    }

    pub(crate) async fn generation_cost(&self, generation_id: Option<&str>) -> Option<i64> {
        let mut url = self.url("generation").ok()?;
        url.query_pairs_mut().append_pair("id", generation_id?);
        let answer: Generation = timeout(self.request_timeout, async {
            json_body(self.get(url).await?, MAX_JSON_BYTES).await
        })
        .await
        .ok()?
        .ok()?;
        micro_dollars(&answer.data.total_cost)
    }

    async fn download(&self, address: &str, destination: &Path) -> Result<(), ApiError> {
        let mut url = self.checked(address)?;
        for _ in 0..=MAX_REDIRECTS {
            let response = self
                .request(Method::GET, url.clone())
                .timeout(DOWNLOAD_TIMEOUT)
                .send()
                .await?;
            if response.status().is_redirection() {
                let next = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or(ApiError::Unreadable)?;
                url = self.checked(
                    url.join(next)
                        .map_err(|_| ApiError::UnsafeAddress)?
                        .as_str(),
                )?;
                continue;
            }
            if !response.status().is_success() {
                return Err(refusal(response).await.0);
            }
            return write_stream(response, destination).await;
        }

        Err(ApiError::Network)
    }
}

#[derive(Default)]
struct Streamed {
    text: String,
    tool_uses: BTreeMap<usize, ToolUse>,
    reasoning_details: Vec<Value>,
    audio: Vec<u8>,
    cost: Option<i64>,
    generation_saved: bool,
    shortfall: Option<Shortfall>,
    finish_reason: Option<&'static str>,
    prompt_tokens: Option<i64>,
    cached_tokens: Option<i64>,
    completion_tokens: Option<i64>,
}

pub(crate) fn generation_header(response: &Response) -> Option<&str> {
    response.headers().get("x-generation-id")?.to_str().ok()
}

// An index the model skipped, or a call that never got a name.
fn is_call(tool_use: &ToolUse) -> bool {
    !tool_use.name.is_empty()
}

// The index and the id of a block are optional. Without them a signature ends the block.
fn is_same_thought(last: &Value, piece: &Value) -> bool {
    let is_same = |name: &str| last[name] == piece[name];
    let has_other_id = !last["id"].is_null() && !piece["id"].is_null() && !is_same("id");
    if piece["type"] == "reasoning.encrypted"
        || !is_same("type")
        || !is_same("index")
        || has_other_id
    {
        return false;
    }

    let is_named = !piece["index"].is_null() || (!piece["id"].is_null() && is_same("id"));
    is_named || last["signature"].as_str().is_none_or(str::is_empty)
}

// A stream brings one block of thought in pieces.
fn add_reasoning(details: &mut Vec<Value>, piece: Value) {
    let last = details
        .last_mut()
        .filter(|last| is_same_thought(last, &piece));
    let (Some(Value::Object(last)), Value::Object(fields)) = (last, &piece) else {
        details.push(piece);
        return;
    };
    for (name, value) in fields {
        match (last.get_mut(name), value) {
            (_, Value::Null) => {}
            (Some(Value::String(text)), Value::String(more))
                if matches!(name.as_str(), "text" | "summary") =>
            {
                text.push_str(more);
            }
            _ => {
                last.insert(name.clone(), value.clone());
            }
        }
    }
}

#[derive(Deserialize)]
struct Chunk {
    id: Option<String>,
    #[serde(default)]
    choices: Vec<Choice>,
    usage: Option<UsageBlock>,
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    content: Option<String>,
    refusal: Option<String>,
    tool_calls: Option<Vec<ToolDelta>>,
    reasoning_details: Option<Vec<Value>>,
    audio: Option<AudioDelta>,
}

#[derive(Deserialize)]
struct ToolDelta {
    index: usize,
    id: Option<String>,
    function: Option<FunctionDelta>,
}

#[derive(Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct AudioDelta {
    data: Option<String>,
}

#[derive(Deserialize)]
struct UsageBlock {
    cost: Option<Box<RawValue>>,
    total_tokens: Option<i64>,
    prompt_tokens: Option<i64>,
    prompt_tokens_details: Option<PromptTokens>,
    completion_tokens: Option<i64>,
}

#[derive(Deserialize)]
struct PromptTokens {
    cached_tokens: Option<i64>,
}

impl UsageBlock {
    fn cost(&self) -> Option<i64> {
        micro_dollars(self.cost.as_deref()?)
    }
}

impl Streamed {
    fn take(
        &mut self,
        chunk: Chunk,
        reservation: &Reservation,
        record_cost: bool,
        on_text: &mut impl FnMut(&str),
    ) -> Result<(), ApiError> {
        if !self.generation_saved
            && let Some(id) = chunk.id.as_deref()
        {
            self.generation_saved = reservation.save_generation(id).is_ok();
        }
        // Written at once: whatever happens to the stream later, the price is known.
        if let Some(usage) = chunk.usage {
            self.prompt_tokens = usage.prompt_tokens;
            self.completion_tokens = usage.completion_tokens;
            let details = usage.prompt_tokens_details.as_ref();
            self.cached_tokens = details.and_then(|details| details.cached_tokens);
            if let Some(cost) = usage.cost() {
                self.cost = Some(cost);
                if cost > 0 && record_cost {
                    reservation
                        .record(cost, usage.total_tokens)
                        .map_err(|_| ApiError::Receipt)?;
                }
            }
        }
        if let Some(error) = chunk.error {
            let code = http_code(error.get("code").and_then(Value::as_u64).unwrap_or(0));
            Span::current().record("stream_code", code);
            return Err(status_error(code, false));
        }
        for Choice {
            delta,
            finish_reason,
        } in chunk.choices
        {
            if delta.refusal.is_some_and(|refusal| !refusal.is_empty()) {
                self.shortfall = Some(Shortfall::Refused);
            }
            if let Some(reason) = finish_reason {
                // The name goes to the log, so it is one of ours and not the provider's text.
                let (reason, shortfall) = match reason.as_str() {
                    "stop" => ("stop", None),
                    "tool_calls" => ("tool_calls", None),
                    "length" => ("length", Some(Shortfall::CutOff)),
                    "content_filter" => ("content_filter", Some(Shortfall::Filtered)),
                    "error" => ("error", Some(Shortfall::Failed)),
                    _ => ("other", None),
                };
                self.shortfall = self.shortfall.or(shortfall);
                self.finish_reason = Some(reason);
            }
            if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
                on_text(&text);
                self.text.push_str(&text);
            }
            // Each piece of audio is base64 of its own.
            if let Some(data) = delta.audio.and_then(|audio| audio.data) {
                self.audio
                    .extend(unbase64(&data).ok_or(ApiError::Unreadable)?);
            }
            for piece in delta.reasoning_details.into_iter().flatten() {
                add_reasoning(&mut self.reasoning_details, piece);
            }
            for call in delta.tool_calls.into_iter().flatten() {
                if call.index >= MAX_TOOL_CALLS {
                    return Err(ApiError::TooLarge);
                }
                let tool_use = self.tool_uses.entry(call.index).or_insert_with(|| ToolUse {
                    tool_call_id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
                tool_use.tool_call_id.push_str(&call.id.unwrap_or_default());
                if let Some(function) = call.function {
                    tool_use.name.push_str(&function.name.unwrap_or_default());
                    tool_use
                        .arguments
                        .push_str(&function.arguments.unwrap_or_default());
                }
            }
        }

        Ok(())
    }
}

/// Server-sent events up to `[DONE]`. A stream that ends before it broke off.
async fn read_stream(
    mut response: Response,
    max_bytes: usize,
    reservation: &Reservation,
    record_cost: bool,
    data_timeout: Duration,
    streamed: &mut Streamed,
    on_text: &mut impl FnMut(&str),
) -> Result<(), ApiError> {
    let mut waiting = Vec::new();
    let mut size = 0;
    let mut heard = Instant::now();
    while let Some(piece) = timeout_at(heard + data_timeout, response.chunk())
        .await
        .map_err(|_| ApiError::Timeout)?
        .map_err(broken_stream)?
    {
        size += piece.len();
        if size > max_bytes {
            return Err(ApiError::TooLarge);
        }
        // Only the new piece can end a line.
        let mut searched = waiting.len();
        waiting.extend_from_slice(&piece);
        while let Some(end) = waiting[searched..].iter().position(|&byte| byte == b'\n') {
            let line: Vec<u8> = waiting.drain(..=searched + end).collect();
            searched = 0;
            // Other lines are comments that keep the connection open.
            let Some(data) = line.trim_ascii().strip_prefix(b"data:") else {
                continue;
            };
            let data = data.trim_ascii();
            if data == b"[DONE]" {
                if streamed.cost == Some(0) && record_cost {
                    reservation.record(0, None).map_err(|_| ApiError::Receipt)?;
                }
                return Ok(());
            }
            let chunk = serde_json::from_slice(data).map_err(|_| ApiError::Unreadable)?;
            streamed.take(chunk, reservation, record_cost, on_text)?;
            heard = Instant::now();
        }
    }

    Err(ApiError::BrokenStream)
}

fn broken_stream(error: reqwest::Error) -> ApiError {
    match ApiError::from(error) {
        ApiError::Network => ApiError::BrokenStream,
        other => other,
    }
}

#[derive(Deserialize)]
struct Job {
    #[serde(default)]
    status: String,
    id: Option<String>,
    polling_url: Option<String>,
    generation_id: Option<String>,
    unsigned_urls: Option<Vec<String>>,
    usage: Option<UsageBlock>,
}

impl Job {
    fn save_generation(&self, reservation: &Reservation) {
        if let Some(id) = self.generation_id.as_deref() {
            let _ = reservation.save_generation(id);
        }
    }

    /// Where the job is asked about. An id goes into a path only as a plain word.
    fn address(&self) -> Option<String> {
        let is_word = |id: &&String| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        };
        self.polling_url
            .clone()
            .filter(|address| !address.is_empty())
            .or_else(|| {
                self.id
                    .as_ref()
                    .filter(is_word)
                    .map(|id| format!("videos/{id}"))
            })
    }
}

#[derive(Deserialize)]
struct Generation {
    data: GenerationData,
}

#[derive(Deserialize)]
struct GenerationData {
    total_cost: Box<RawValue>,
}

#[derive(Deserialize)]
struct ImageAnswer {
    #[serde(default)]
    data: Vec<Picture>,
    usage: Option<UsageBlock>,
}

#[derive(Deserialize)]
struct Picture {
    b64_json: Option<String>,
}

pub(crate) fn image_part(png: &[u8]) -> Value {
    let url = format!("data:image/png;base64,{}", base64(png));
    json!({ "type": "image_url", "image_url": { "url": url } })
}

fn video_body(model: &str, request: &VideoRequest) -> Value {
    let mut body = json!({
        "model": model,
        "prompt": request.prompt,
        "duration": request.seconds,
        "resolution": request.resolution,
    });
    let texts = [
        ("aspect_ratio", request.aspect_ratio),
        ("task", request.task),
    ];
    for (name, text) in texts {
        if let Some(text) = text {
            body[name] = json!(text);
        }
    }
    let frames: Vec<Value> = [
        ("first_frame", request.first_frame_png),
        ("last_frame", request.last_frame_png),
    ]
    .into_iter()
    .filter_map(|(frame_type, png)| {
        let mut part = image_part(png?);
        part["frame_type"] = json!(frame_type);
        Some(part)
    })
    .collect();
    if !frames.is_empty() {
        body["frame_images"] = json!(frames);
    }
    if let Some(source) = &request.source {
        let url = format!("data:video/mp4;base64,{}", base64(source.mp4));
        body["input_references"] = json!([{ "type": "video_url", "video_url": { "url": url } }]);
    }

    body
}

fn retry_after(response: &Response) -> Duration {
    response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .map_or(RETRY_DELAY, Duration::from_secs)
        .min(MAX_RETRY_DELAY)
}

pub(crate) async fn refusal(response: Response) -> (ApiError, Option<String>, bool) {
    let code = http_code(response.status().as_u16().into());
    let generation_id = generation_header(&response).map(str::to_owned);
    let body = bytes(response, MAX_ERROR_BYTES).await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let is_key_limit = body["error"]["metadata"]["limit_source"] == "openrouter_key_limit";
    let generation_id = generation_id.or_else(|| {
        body["request_id"]
            .as_str()
            .filter(|id| id.starts_with("gen-"))
            .map(str::to_owned)
    });
    // No provider under max_price: nothing ran, although the reply names a generation.
    let is_unrouted =
        code == 404 && body["error"]["metadata"]["failed_routing_step"] == "Filter by Max Price";
    let error = if is_unrouted {
        ApiError::NoProvider
    } else {
        status_error(code, is_key_limit)
    };
    (error, generation_id, is_unrouted)
}

async fn bytes(mut response: Response, max_bytes: usize) -> Result<Vec<u8>, ApiError> {
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await? {
        if body.len() + piece.len() > max_bytes {
            return Err(ApiError::TooLarge);
        }
        body.extend_from_slice(&piece);
    }
    Ok(body)
}

async fn json_body<T: DeserializeOwned>(
    response: Response,
    max_bytes: usize,
) -> Result<T, ApiError> {
    serde_json::from_slice(&bytes(response, max_bytes).await?).map_err(|_| ApiError::Unreadable)
}

/// The temporary file of a result. Removed unless it got its final name.
struct Part(PathBuf);

impl Part {
    // A name of its own: two writers of one destination cannot spoil each other's file.
    fn of(destination: &Path) -> Self {
        let mut name = destination.as_os_str().to_owned();
        name.push(format!(".{}.part", Ulid::generate()));
        Self(name.into())
    }

    // `create_new` never writes through a link that a foreign folder holds.
    async fn create(&self) -> std::io::Result<tokio::fs::File> {
        tokio::fs::File::create_new(&self.0).await
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn save(destination: &Path, content: &[u8]) -> Result<(), ApiError> {
    let part = Part::of(destination);
    let mut file = part.create().await?;
    file.write_all(content).await?;
    file.sync_all().await?;
    tokio::fs::rename(&part.0, destination).await?;
    Ok(())
}

async fn write_stream(mut response: Response, destination: &Path) -> Result<(), ApiError> {
    let part = Part::of(destination);
    let mut file = part.create().await?;
    let length = response.content_length();
    let mut size = 0;
    while let Some(piece) = response.chunk().await? {
        size += piece.len() as u64;
        if size > MAX_VIDEO_BYTES {
            return Err(ApiError::TooLarge);
        }
        file.write_all(&piece).await?;
    }
    if length.is_some_and(|length| length != size) {
        return Err(ApiError::Network);
    }
    file.sync_all().await?;
    tokio::fs::rename(&part.0, destination).await?;
    Ok(())
}

fn unbase64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for symbol in text.trim_end_matches('=').bytes() {
        let value = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a' + 26,
            b'0'..=b'9' => symbol - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(bytes)
}

// Checked when the name is resolved, so a name cannot change its address after a check.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|address| is_public(address.ip()))
                .collect();
            if found.is_empty() {
                return Err("no public address".into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

fn is_public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => match address.to_ipv4_mapped() {
            Some(mapped) => is_public_v4(mapped),
            None => is_public_v6(address),
        },
    }
}

fn is_public_v4(address: Ipv4Addr) -> bool {
    let [first, second, third, _] = address.octets();
    let is_special = address.is_private()
        || address.is_loopback()
        || address.is_link_local()
        || address.is_multicast()
        || address.is_documentation()
        || first == 0
        || first >= 240
        // Carrier NAT, protocol assignments and benchmarks.
        || (first == 100 && (64..128).contains(&second))
        || (first == 192 && second == 0 && third == 0)
        || (first == 198 && (18..20).contains(&second));
    !is_special
}

// Global unicast only, without 6to4 and Teredo, which carry an IPv4 address inside.
fn is_public_v6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    (first & 0xe000) == 0x2000 && first != 0x2002 && !(first == 0x2001 && second == 0)
}
