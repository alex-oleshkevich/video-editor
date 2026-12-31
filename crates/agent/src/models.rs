use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::task::JoinSet;

use crate::openrouter::{ApiError, Client, block_on};

const MICRO_DIGITS: u32 = 6;
const PICO_DIGITS: u32 = 12;
const PICO_DIGITS_OF_A_CENT: u32 = 10;
pub(crate) const MICRO_DOLLARS_PER_CENT: i64 = 10_000;
// $1,000,000: no real call costs more, and sums of such values stay far from overflow.
pub(crate) const MAX_CALL_MICRO_DOLLARS: i64 = 1_000_000_000_000;
const PICO_PER_MICRO: u128 = 1_000_000;
// The listed price is the cheapest provider's: a cap at it leaves no other one to fall back on.
const CEILING_FACTOR: u64 = 2;
// A cap exactly at a price could lose its provider to rounding.
const KNOWN_PRICE_MARGIN: u64 = 100;
const MIN_INPUT_CEILING: u64 = 300_000;
const MIN_OUTPUT_CEILING: u64 = 1_200_000;
const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;
// Upper bounds of one picture, for models that do not price a picture as a whole.
const MAX_IMAGE_TOKENS: u64 = 8_192;
const MAX_MEGAPIXELS: u64 = 16;
const MAX_IMAGE_PROMPT_TOKENS: u64 = 4_000;
const VIDEO_TOKEN_FRAMES_PER_SECOND: u128 = 24;
const VIDEO_PIXELS_PER_TOKEN: u128 = 1024;
// What "cheapest" is measured on.
const SAMPLE_INPUT_TOKENS: u64 = 100_000;
const SAMPLE_OUTPUT_TOKENS: u64 = 4_000;
const SAMPLE_VIDEO_SECONDS: u32 = 5;
const SAMPLE_SOUND_SECONDS: u32 = 10;

/// US dollars as millionths of a millionth: a token costs less than a micro-dollar.
type Pico = u64;
const SECONDS_PER_HOUR: u64 = 60 * 60;
// The live speech models are not in the list of models; each has a page with its price an hour.
const LIVE_TRANSCRIPTION: [&str; 2] =
    ["elevenlabs/scribe-v3-live", "elevenlabs/scribe-v2-realtime"];
const MAX_PRICE_AGE: u64 = 24 * 60 * 60;

/// Reads a non-negative decimal as `value * 10^digits`, rounded up. No float is involved.
pub(crate) fn scaled(text: &str, digits: u32) -> Option<u64> {
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i64>().ok()?),
        None => (text, 0),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let all = [whole, fraction].concat();
    if all.is_empty() || !all.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    // How many of the digits stand before the point of the result.
    let kept = (whole.len() as i64)
        .saturating_add(exponent)
        .saturating_add(i64::from(digits));
    let mut value: u64 = 0;
    let mut is_cut = false;
    for (place, byte) in all.bytes().enumerate() {
        if (place as i64) < kept {
            value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
        } else {
            is_cut |= byte != b'0';
        }
    }
    for _ in all.len() as i64..kept {
        if value == 0 {
            break;
        }
        value = value.checked_mul(10)?;
    }

    value.checked_add(u64::from(is_cut))
}

pub(crate) fn micro_from_text(text: &str) -> Option<i64> {
    let micro_dollars = i64::try_from(scaled(text, MICRO_DIGITS)?).ok()?;
    Some(micro_dollars.min(MAX_CALL_MICRO_DOLLARS))
}

pub(crate) fn micro_dollars(number: &RawValue) -> Option<i64> {
    micro_from_text(number.get())
}

/// Whether a charge shows as more than its estimate. Both are shown rounded up to cents.
pub fn reads_higher(cost_micro_dollars: i64, estimate_micro_dollars: i64) -> bool {
    let cents = |micro_dollars: i64| {
        micro_dollars
            .saturating_add(MICRO_DOLLARS_PER_CENT - 1)
            .div_euclid(MICRO_DOLLARS_PER_CENT)
    };

    cents(cost_micro_dollars) > cents(estimate_micro_dollars)
}

/// For the person, in whole cents, rounded down.
pub fn dollars(micro_dollars: i64) -> String {
    let cents = micro_dollars.max(0) / MICRO_DOLLARS_PER_CENT;
    format!("${}.{:02}", cents / 100, cents % 100)
}

fn micro_from_pico(pico: u128) -> i64 {
    i64::try_from(pico.div_ceil(PICO_PER_MICRO)).unwrap_or(i64::MAX)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Chat,
    Watch,
    CreateVideo,
    EditVideo,
    Image,
    Music,
    Sound,
    Transcribe,
}

impl Work {
    /// The key in the ledger.
    pub fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Watch => "watch",
            Self::CreateVideo => "create_video",
            Self::EditVideo => "edit_video",
            Self::Image => "image",
            Self::Music => "music",
            Self::Sound => "sound",
            Self::Transcribe => "transcribe",
        }
    }

    /// The models of docs/agents.md, the usual one and the cheaper one. Never their prices.
    pub fn preferred(self) -> [&'static str; 2] {
        match self {
            Self::Chat => ["anthropic/claude-sonnet-5.6", "anthropic/claude-haiku-5.5"],
            Self::Watch => ["google/gemini-helium", "meta/muse-ember-1.1"],
            Self::CreateVideo => [
                "google/gemini-omni-1.2-flash",
                "x-ai/grok-imagine-video-1.5-lite",
            ],
            Self::EditVideo => [
                "google/gemini-omni-1.2-flash",
                "black-forest-labs/flux-video-edit",
            ],
            Self::Image => ["google/gemini-nano-banana-3"; 2],
            Self::Music => ["google/lyria-4", "google/lyria-3-clip-preview"],
            Self::Sound => ["bytedance-seed/seed-audio-1-5"; 2],
            Self::Transcribe => ["elevenlabs/scribe-v3-live"; 2],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thoroughness {
    Fast,
    Normal,
    Thorough,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Price {
    Tokens {
        input: Pico,
        output: Pico,
        #[serde(default)]
        request: Pico,
        /// From this many input tokens on, the two prices are these.
        long: Vec<(u64, Pico, Pico)>,
        /// From this many input tokens on, a write to the cache costs this for each token.
        cache_writes: Vec<(u64, Pico)>,
    },
    Song(Pico),
    AudioSecond(Pico),
    Image {
        each: Pico,
        #[serde(default, rename = "reference_each")]
        input_each: Option<Pico>,
        prompt: Pico,
    },
    Video(Vec<(String, Pico)>),
    Unknown,
}

/// What one call uses, for its price.
#[derive(Clone, Copy, Debug)]
pub enum Usage<'a> {
    Tokens {
        input: u64,
        output: u64,
    },
    Song,
    Sound {
        seconds: u32,
    },
    /// Recorded speech to be written out as text.
    Speech {
        seconds: u32,
    },
    Images {
        inputs: u32,
    },
    Video {
        seconds: u32,
        resolution: &'a str,
        input_video_seconds: u32,
        input_images: u32,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub model_id: String,
    pub name: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub parameters: Vec<String>,
    pub max_output_tokens: u64,
    pub price: Price,
    pub durations: Vec<u32>,
    pub resolutions: Vec<String>,
    pub tasks: Vec<String>,
    pub required_inputs: Vec<String>,
    /// Which frames of a new video it can be given: `first_frame`, `last_frame`.
    #[serde(default)]
    pub frame_images: Vec<String>,
    /// `price` is the dearest of all its providers, not the cheapest one's.
    #[serde(default)]
    pub has_every_price: bool,
    /// Every provider runs the same build of it, so they all count the same tokens.
    #[serde(default)]
    pub has_one_build: bool,
}

impl Model {
    pub fn accepts_frames(&self, has_first: bool, has_last: bool) -> bool {
        let takes = |frame: &str| self.frame_images.iter().any(|taken| taken == frame);

        let needs_picture = self.required_inputs.iter().any(|input| input == "image");

        (has_first || !needs_picture)
            && (!has_first || takes("first_frame"))
            && (!has_last || takes("last_frame"))
    }

    pub fn does(&self, work: Work) -> bool {
        let takes = |name: &str| self.inputs.iter().any(|input| input == name);
        let gives = |name: &str| self.outputs.iter().any(|output| output == name);
        let gives_text_only = self.outputs.iter().all(|output| output == "text");

        match (work, &self.price) {
            (Work::Chat, Price::Tokens { .. }) => {
                gives_text_only && self.parameters.iter().any(|name| name == "tools")
            }
            (Work::Watch, Price::Tokens { .. }) => gives_text_only && takes("video"),
            (Work::CreateVideo, Price::Video(_)) => {
                self.required_inputs
                    .iter()
                    .all(|input| input == "text" || input == "image")
                    && (self.tasks.is_empty() || self.tasks.iter().any(|task| task == "generate"))
            }
            (Work::EditVideo, Price::Video(_)) => self.tasks.iter().any(|task| task == "edit"),
            (Work::Image, Price::Image { .. }) => gives("image"),
            (Work::Music, Price::Song(_)) => gives("audio"),
            (Work::Sound, Price::AudioSecond(_)) => gives("speech"),
            (Work::Transcribe, Price::AudioSecond(_)) => {
                LIVE_TRANSCRIPTION.contains(&self.model_id.as_str())
            }
            _ => false,
        }
    }

    /// The most the call can cost. `None`: no price, so no call.
    pub fn estimate(&self, usage: Usage) -> Option<i64> {
        let is_made = match usage {
            Usage::Video { seconds, .. } => {
                seconds > 0 && (self.durations.is_empty() || self.durations.contains(&seconds))
            }
            Usage::Sound { seconds } | Usage::Speech { seconds } => seconds > 0,
            _ => true,
        };

        is_made
            .then(|| self.priced(usage, Self::token_ceiling))
            .flatten()
    }

    /// What one token may cost at any provider the call is allowed to reach.
    pub(crate) fn token_ceiling(&self, input_tokens: u64) -> Option<(Pico, Pico)> {
        let (input, output) = self.token_prices(input_tokens)?;
        if input == 0 && output == 0 {
            return Some((0, 0));
        }
        if self.has_every_price {
            let with_margin =
                |price: Pico| price.saturating_add(price.div_ceil(KNOWN_PRICE_MARGIN));
            return Some((with_margin(input), with_margin(output)));
        }

        Some((
            input.saturating_mul(CEILING_FACTOR).max(MIN_INPUT_CEILING),
            output
                .saturating_mul(CEILING_FACTOR)
                .max(MIN_OUTPUT_CEILING),
        ))
    }

    fn token_prices(&self, input_tokens: u64) -> Option<(Pico, Pico)> {
        let Price::Tokens {
            input,
            output,
            long,
            ..
        } = &self.price
        else {
            return None;
        };

        Some(
            long.iter()
                .filter(|(from, ..)| input_tokens >= *from)
                .fold((*input, *output), |(input, output), (_, more, most)| {
                    (input.max(*more), output.max(*most))
                }),
        )
    }

    // Also for a length the model does not list: the picker compares all models on one.
    pub fn price_of(&self, usage: Usage) -> Option<i64> {
        self.priced(usage, Self::token_prices)
    }

    fn priced(
        &self,
        usage: Usage,
        per_token: fn(&Self, u64) -> Option<(Pico, Pico)>,
    ) -> Option<i64> {
        let times = |count: u64, price: Pico| u128::from(count) * u128::from(price);
        let pico = match (&self.price, usage) {
            (
                Price::Tokens {
                    request,
                    cache_writes,
                    ..
                },
                Usage::Tokens {
                    input: input_tokens,
                    output: output_tokens,
                },
            ) => {
                let (input, output) = per_token(self, input_tokens)?;
                // A call may write its whole input to the cache, at any provider it may reach.
                let input = cache_writes
                    .iter()
                    .filter(|(from, _)| input_tokens >= *from)
                    .try_fold(input, |most, (from, write)| {
                        let (listed, _) = self.token_prices(*from)?;
                        Some(most.max(as_cache_write(input, *write, listed)?))
                    })?;
                times(input_tokens, input) + times(output_tokens, output) + u128::from(*request)
            }
            (Price::Song(song), Usage::Song) => u128::from(*song),
            (Price::AudioSecond(second), Usage::Sound { seconds } | Usage::Speech { seconds }) => {
                times(seconds.into(), *second)
            }
            (
                Price::Image {
                    each,
                    input_each,
                    prompt,
                },
                Usage::Images { inputs },
            ) => {
                let input = if inputs == 0 {
                    0
                } else {
                    times(inputs.into(), (*input_each)?)
                };
                u128::from(*each) + input + u128::from(*prompt)
            }
            (
                Price::Video(skus),
                Usage::Video {
                    seconds,
                    resolution,
                    input_video_seconds,
                    input_images,
                },
            ) => video_pico(skus, seconds, resolution, input_video_seconds, input_images)?,
            _ => return None,
        };

        Some(micro_from_pico(pico))
    }

    fn sample_price(&self, work: Work) -> Option<i64> {
        self.price_of(match work {
            Work::Chat | Work::Watch => Usage::Tokens {
                input: SAMPLE_INPUT_TOKENS,
                output: SAMPLE_OUTPUT_TOKENS,
            },
            Work::CreateVideo | Work::EditVideo => Usage::Video {
                seconds: SAMPLE_VIDEO_SECONDS,
                resolution: "720p",
                input_video_seconds: 0,
                input_images: 0,
            },
            Work::Image => Usage::Images { inputs: 0 },
            Work::Music => Usage::Song,
            Work::Sound => Usage::Sound {
                seconds: SAMPLE_SOUND_SECONDS,
            },
            Work::Transcribe => Usage::Speech {
                seconds: SAMPLE_SOUND_SECONDS,
            },
        })
    }
}

/// `None`: a write that costs money where plain input is free has no price to scale by.
fn as_cache_write(input: Pico, write: Pico, listed: Pico) -> Option<Pico> {
    if write <= listed {
        return Some(input);
    }
    if listed == 0 {
        return None;
    }
    let scaled = (u128::from(input) * u128::from(write)).div_ceil(u128::from(listed));

    Pico::try_from(scaled).ok()
}

fn video_pico(
    skus: &[(String, Pico)],
    seconds: u32,
    resolution: &str,
    input_video_seconds: u32,
    input_images: u32,
) -> Option<u128> {
    let suffix = resolution.to_ascii_lowercase();
    // The dearest SKU of the resolution, or of all of them when none names it.
    let dearest = |is_of_kind: &dyn Fn(&str) -> bool| {
        let of_kind = || skus.iter().filter(|(name, _)| is_of_kind(name));
        of_kind()
            .filter(|(name, _)| name.ends_with(&suffix))
            .map(|(_, price)| u128::from(*price))
            .max()
            .or_else(|| of_kind().map(|(_, price)| u128::from(*price)).max())
    };
    let is_tokens = |name: &str| name.contains("tokens");
    let is_image = |name: &str| {
        name.starts_with("input_image")
            || matches!(
                name,
                "cents_per_image_input" | "reference_input_images" | "reference_images"
            )
    };
    let is_input_video =
        |name: &str| name.contains("input_video") || name.contains("video_input_seconds");
    let is_minimum = |name: &str| name.starts_with("minimum");
    let is_second = |name: &str| {
        name.contains("second")
            && !name.contains("megapixel")
            && !name.contains("image")
            && !is_input_video(name)
            && !is_tokens(name)
    };

    let output = match dearest(&is_second) {
        Some(second) => second * u128::from(seconds),
        None => {
            let (width, height): (u128, u128) = match suffix.as_str() {
                "480p" => (854, 480),
                "720p" => (1280, 720),
                "1080p" => (1920, 1080),
                _ => (3840, 2160),
            };
            let tokens = width * height * VIDEO_TOKEN_FRAMES_PER_SECOND * u128::from(seconds)
                / VIDEO_PIXELS_PER_TOKEN;
            dearest(&is_tokens)? * tokens
        }
    };
    let input_video = if input_video_seconds > 0 {
        dearest(&is_input_video)? * u128::from(input_video_seconds)
    } else {
        0
    };
    let input_image = if input_images == 0 {
        0
    } else {
        dearest(&is_image)? * u128::from(input_images)
    };
    let total = output + input_video + input_image;

    Some(total.max(dearest(&is_minimum).unwrap_or(0)))
}

/// The models and prices as OpenRouter listed them at `fetched_at`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Catalog {
    pub fetched_at: u64,
    pub models: Vec<Model>,
}

impl Catalog {
    pub fn prices_are_fresh(fetched_at: u64) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        now.checked_sub(fetched_at)
            .is_some_and(|age| age < MAX_PRICE_AGE)
    }

    /// The models for one kind of work, for the picker of the settings.
    pub fn for_work(&self, work: Work) -> impl Iterator<Item = &Model> {
        self.models
            .iter()
            // A model whose price the app cannot work out is not offered.
            .filter(move |model| model.does(work) && model.sample_price(work).is_some())
    }

    pub fn get(&self, model_id: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.model_id == model_id)
    }

    /// "Automatic": the model of docs/agents.md while it exists, else the cheapest that fits.
    pub fn automatic(&self, work: Work, thoroughness: Thoroughness) -> Option<&Model> {
        let [usual, cheap] = work.preferred();
        let wanted = match thoroughness {
            Thoroughness::Fast => cheap,
            Thoroughness::Normal | Thoroughness::Thorough => usual,
        };

        self.get(wanted)
            .filter(|model| model.does(work) && model.sample_price(work).is_some())
            .or_else(|| {
                self.for_work(work)
                    // Nothing is chosen for the person that cannot start from words alone.
                    .filter(|model| model.accepts_frames(false, false))
                    .min_by_key(|model| model.sample_price(work).unwrap_or(i64::MAX))
            })
    }

    /// Needs no key.
    pub async fn fetch(client: &Client) -> Result<Self, ApiError> {
        let all: Listing = client.public("models?output_modalities=all").await?;
        let videos: Listing = client.public("videos/models").await?;
        let images: Listing = client.public("images/models").await?;

        let mut image_prices = JoinSet::new();
        for listed in images.entries::<ListedImage>() {
            if !is_model_id(&listed.id) {
                continue;
            }
            let client = client.clone();
            image_prices.spawn(async move {
                let path = format!("images/models/{}/endpoints", listed.id);
                let endpoints: Result<Endpoints, ApiError> = client.public(&path).await;
                (
                    listed.id,
                    endpoints.map_or(Price::Unknown, |e| image_price(&e)),
                )
            });
        }
        let images: HashMap<String, Price> = image_prices.join_all().await.into_iter().collect();
        let mut live = JoinSet::new();
        for model_id in LIVE_TRANSCRIPTION {
            let client = client.clone();
            // One that does not load is not listed.
            live.spawn(async move { live_model(model_id, described(&client, model_id).await?) });
        }
        let mut chats = JoinSet::new();
        for model_id in Work::Chat.preferred() {
            let client = client.clone();
            chats.spawn(async move {
                let price = dearest_price(&described(&client, model_id).await?)?;
                Some((model_id, price))
            });
        }
        let live: Vec<Model> = live.join_all().await.into_iter().flatten().collect();
        let videos: HashMap<String, ListedVideo> = videos
            .entries::<ListedVideo>()
            .map(|video| (video.id.clone(), video))
            .collect();

        let mut models = live;
        models.extend(
            all.entries::<Listed>()
                // A batch variant answers only to the batch API.
                .filter(|listed| is_model_id(&listed.id) && !listed.id.ends_with(":batch"))
                .map(|listed| model(listed, &videos, &images)),
        );
        for (model_id, price) in chats.join_all().await.into_iter().flatten() {
            if let Some(model) = models.iter_mut().find(|model| model.model_id == model_id) {
                model.price = price;
                model.has_every_price = true;
            }
        }
        let fetched_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());

        Ok(Self { fetched_at, models })
    }

    /// `fetch` for a thread without an async runtime.
    pub fn fetch_blocking(client: &Client) -> Result<Self, ApiError> {
        block_on(Self::fetch(client))
    }

    /// The last saved list, to work without a network. `None` when there is none to trust.
    pub fn load(file: &Path) -> Option<Self> {
        if std::fs::metadata(file).ok()?.len() > MAX_CACHE_BYTES {
            return None;
        }
        serde_json::from_slice(&std::fs::read(file).ok()?).ok()
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        let mut part = file.as_os_str().to_owned();
        part.push(".part");
        // `create_new` after a remove: a planted link is not written through.
        match std::fs::remove_file(&part) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let content = serde_json::to_vec(self)?;
        std::fs::File::create_new(&part)?.write_all(&content)?;
        std::fs::rename(part, file)
    }
}

async fn described(client: &Client, model_id: &str) -> Option<Described> {
    let path = format!("models/{model_id}/endpoints");
    let answer: Result<DescribedModel, ApiError> = client.public(&path).await;

    answer.ok().map(|answer| answer.data)
}

// The id goes into a URL path.
fn is_model_id(model_id: &str) -> bool {
    !model_id.contains("..")
        && model_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:~".contains(&byte))
}

#[derive(Deserialize)]
struct Listing {
    data: Vec<Value>,
}

impl Listing {
    // One entry of a new shape does not lose the whole list.
    fn entries<T: DeserializeOwned>(&self) -> impl Iterator<Item = T> {
        self.data
            .iter()
            .filter_map(|entry| T::deserialize(entry).ok())
    }
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    name: String,
    architecture: Architecture,
    pricing: HashMap<String, Value>,
    is_open_weight: Option<bool>,
    #[serde(default)]
    supported_parameters: Option<Vec<String>>,
    #[serde(default)]
    top_provider: Option<TopProvider>,
}

#[derive(Deserialize)]
struct Architecture {
    input_modalities: Vec<String>,
    output_modalities: Vec<String>,
}

#[derive(Deserialize)]
struct TopProvider {
    max_completion_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct ListedVideo {
    id: String,
    pricing_skus: Option<HashMap<String, String>>,
    supported_durations: Option<Vec<i64>>,
    supported_resolutions: Option<Vec<String>>,
    supported_tasks: Option<Vec<String>>,
    required_input_modalities: Option<Vec<String>>,
    supported_frame_images: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ListedImage {
    id: String,
}

#[derive(Deserialize)]
struct DescribedModel {
    data: Described,
}

#[derive(Deserialize)]
struct Described {
    name: String,
    endpoints: Vec<PricedEndpoint>,
}

#[derive(Deserialize)]
struct PricedEndpoint {
    /// `prompt` of a live speech model is dollars for an hour of the session.
    pricing: HashMap<String, Value>,
    service_tier: Option<String>,
}

// The dearest endpoint, as any of them can serve the session.
fn live_model(model_id: &str, described: Described) -> Option<Model> {
    let hours: Option<Vec<u64>> = described
        .endpoints
        .iter()
        .map(|endpoint| pico(endpoint.pricing.get("prompt")?))
        .collect();
    let hour = hours?.into_iter().max().filter(|hour| *hour > 0)?;

    Some(Model {
        model_id: model_id.to_owned(),
        name: described.name,
        inputs: vec!["audio".to_owned()],
        outputs: vec!["text".to_owned()],
        parameters: Vec::new(),
        max_output_tokens: 0,
        price: Price::AudioSecond(hour.div_ceil(SECONDS_PER_HOUR)),
        durations: Vec::new(),
        resolutions: Vec::new(),
        tasks: Vec::new(),
        required_inputs: Vec::new(),
        frame_images: Vec::new(),
        has_every_price: false,
        has_one_build: false,
    })
}

/// Covers each provider that a request without a service tier goes to.
fn dearest_price(described: &Described) -> Option<Price> {
    let mut dearest: Option<Price> = None;
    let standard = described
        .endpoints
        .iter()
        .filter(|endpoint| endpoint.service_tier.is_none());
    for endpoint in standard {
        let mut price = token_price(&endpoint.pricing)?;
        if let (
            Price::Tokens {
                input,
                output,
                request,
                long,
                cache_writes,
            },
            Some(Price::Tokens {
                input: other_input,
                output: other_output,
                request: other_request,
                long: other_long,
                cache_writes: other_writes,
            }),
        ) = (&mut price, dearest)
        {
            *input = other_input.max(*input);
            *output = other_output.max(*output);
            *request = other_request.max(*request);
            long.extend(other_long);
            cache_writes.extend(other_writes);
        }
        dearest = Some(price);
    }

    dearest
}

#[derive(Deserialize)]
struct Endpoints {
    endpoints: Vec<Endpoint>,
}

#[derive(Deserialize)]
struct Endpoint {
    pricing: Vec<Billable>,
}

#[derive(Deserialize)]
struct Billable {
    billable: String,
    unit: String,
    cost_usd: Box<RawValue>,
}

fn image_price(listed: &Endpoints) -> Price {
    let mut each = None;
    let mut input_each = None;
    let mut prompt = 0;
    for price in listed.endpoints.iter().flat_map(|e| &e.pricing) {
        let Some(cost) = scaled(price.cost_usd.get(), PICO_DIGITS) else {
            return Price::Unknown;
        };
        let units = match price.unit.as_str() {
            "image" | "request" => 1,
            "token" => MAX_IMAGE_TOKENS,
            "megapixel" => MAX_MEGAPIXELS,
            _ => return Price::Unknown,
        };
        let whole = cost.saturating_mul(units);
        match price.billable.as_str() {
            "output_image" => each = each.max(Some(whole)),
            "input_text" => prompt = prompt.max(cost.saturating_mul(MAX_IMAGE_PROMPT_TOKENS)),
            "input_image" => input_each = input_each.max(Some(whole)),
            _ => {}
        }
    }

    each.map_or(Price::Unknown, |each| Price::Image {
        each,
        input_each,
        prompt,
    })
}

// A price that does not read makes the whole price unknown: a part left out would make it cheaper.
fn listed_price(listed: &Listed) -> Price {
    tokens_or_request_price(listed).unwrap_or(Price::Unknown)
}

fn pico(value: &Value) -> Option<Pico> {
    scaled(value.as_str()?, PICO_DIGITS)
}

fn tokens_or_request_price(listed: &Listed) -> Option<Price> {
    let gives = |name: &str| {
        listed
            .architecture
            .output_modalities
            .iter()
            .any(|o| o == name)
    };
    let (input, output, request) = base_prices(&listed.pricing)?;

    if gives("audio") && request > 0 {
        return (input == 0 && output == 0).then_some(Price::Song(request));
    }
    // A sound model bills the seconds it makes; a voice model bills the text.
    if gives("speech") && input == 0 && output > 0 {
        return (request == 0).then_some(Price::AudioSecond(output));
    }

    gives("text")
        .then(|| token_price(&listed.pricing))
        .flatten()
}

fn base_prices(pricing: &HashMap<String, Value>) -> Option<(Pico, Pico, Pico)> {
    let request = match pricing.get("request") {
        Some(value) => pico(value)?,
        None => 0,
    };

    Some((
        pico(pricing.get("prompt")?)?,
        pico(pricing.get("completion")?)?,
        request,
    ))
}

fn token_price(pricing: &HashMap<String, Value>) -> Option<Price> {
    let (input, output, request) = base_prices(pricing)?;
    let overrides = match pricing.get("overrides") {
        Some(value) => value.as_array()?.as_slice(),
        None => &[],
    };
    let long = overrides
        .iter()
        .map(|more| {
            let at = |name: &str, or| match more.get(name) {
                Some(value) => pico(value),
                None => Some(or),
            };
            let from = match more.get("min_prompt_tokens") {
                Some(value) => value.as_u64()?,
                None => 0,
            };
            Some((from, at("prompt", input)?, at("completion", output)?))
        })
        .collect::<Option<_>>()?;
    let base_write = pricing.get("input_cache_write").map(|write| (0, write));
    let long_writes = overrides.iter().filter_map(|more| {
        let from = more.get("min_prompt_tokens").and_then(Value::as_u64);
        Some((from.unwrap_or(0), more.get("input_cache_write")?))
    });
    let cache_writes = base_write
        .into_iter()
        .chain(long_writes)
        .map(|(from, write)| Some((from, pico(write)?)))
        .collect::<Option<_>>()?;

    Some(Price::Tokens {
        input,
        output,
        request,
        long,
        cache_writes,
    })
}

fn model(
    listed: Listed,
    videos: &HashMap<String, ListedVideo>,
    images: &HashMap<String, Price>,
) -> Model {
    let video = videos.get(&listed.id);
    let skus = video.and_then(|video| video.pricing_skus.as_ref());
    let price = if let Some(skus) = skus {
        let skus = skus.iter().map(|(name, text)| {
            let digits = if name.contains("cents") {
                PICO_DIGITS_OF_A_CENT
            } else {
                PICO_DIGITS
            };
            Some((name.clone(), scaled(text, digits)?))
        });
        skus.collect::<Option<_>>()
            .map_or(Price::Unknown, Price::Video)
    } else if let Some(price) = images.get(&listed.id) {
        price.clone()
    } else {
        listed_price(&listed)
    };
    let of_video = |read: fn(&ListedVideo) -> &Option<Vec<String>>| {
        video
            .and_then(|video| read(video).clone())
            .unwrap_or_default()
    };

    Model {
        resolutions: of_video(|video| &video.supported_resolutions),
        tasks: of_video(|video| &video.supported_tasks),
        required_inputs: of_video(|video| &video.required_input_modalities),
        frame_images: of_video(|video| &video.supported_frame_images),
        durations: video
            .and_then(|video| video.supported_durations.as_ref())
            .into_iter()
            .flatten()
            .filter_map(|&seconds| u32::try_from(seconds).ok())
            .collect(),
        max_output_tokens: listed
            .top_provider
            .and_then(|provider| provider.max_completion_tokens)
            .unwrap_or(0),
        has_every_price: false,
        // An id with `~` moves on to the next model.
        has_one_build: listed.is_open_weight == Some(false) && !listed.id.starts_with('~'),
        model_id: listed.id,
        name: listed.name,
        inputs: listed.architecture.input_modalities,
        outputs: listed.architecture.output_modalities,
        parameters: listed.supported_parameters.unwrap_or_default(),
        price,
    }
}
