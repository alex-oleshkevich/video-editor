//! The requests that wait on a price card, kept so a restart does not lose their text. A card
//! restored from here buys nothing until the person presses its price.

use std::io::Read as _;
use std::path::PathBuf;

use editor_agent::Thoroughness;
use editor_core::MessageId;
use gpui::{AppContext as _, Context};
use serde::{Deserialize, Serialize};

use super::{AskedBy, Job, Jobs, Kind, Order, Quote, State, write_private};
use crate::settings::settings_folder;

const WAITING: &str = "waiting.json";
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 32;
const MAX_TEXT_CHARS: usize = 4_000;
const MAX_ID_CHARS: usize = 64;
const MAX_SECONDS: u32 = 600;
const MAX_VARIANTS: u32 = 3;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Waiting {
    folder: PathBuf,
    project_id: String,
    task_id: String,
    /// Set for what an agent ordered, so "advice only" still knows it.
    asked_by: Option<MessageId>,
    kind: Kind,
    prompt: String,
    seconds: u32,
    aspect_ratio: String,
    is_cheaper: bool,
    variants: u32,
    /// Frames or a clip went with the request; they are not kept.
    needs_files: bool,
}

impl Waiting {
    fn of(job: &Job) -> Option<Self> {
        let needs_files = match job.state {
            State::Restored { needs_files } => needs_files,
            State::Ask { .. } | State::OverLimit { .. } | State::CostIncreased { .. } => {
                let order = &job.order;
                order.first_frame.is_some() || order.last_frame.is_some() || order.change.is_some()
            }
            State::Running | State::Failed { .. } | State::Done { .. } => return None,
        };

        Some(Self {
            folder: job.folder.clone(),
            project_id: job.project_id.clone(),
            task_id: job.task_id.clone(),
            asked_by: job.asked_by.map(|asked| asked.message_id),
            kind: job.order.kind,
            prompt: job.order.prompt.clone(),
            seconds: job.order.seconds,
            aspect_ratio: job.order.aspect_ratio.clone(),
            is_cheaper: job.thoroughness == Thoroughness::Fast,
            variants: job.variants,
            needs_files,
        })
    }

    fn is_valid(&self) -> bool {
        self.folder.is_absolute()
            && self.prompt.chars().count() <= MAX_TEXT_CHARS
            && [&self.project_id, &self.task_id, &self.aspect_ratio]
                .iter()
                .all(|id| id.len() <= MAX_ID_CHARS)
            && self.seconds <= MAX_SECONDS
            && (1..=MAX_VARIANTS).contains(&self.variants)
    }
}

// The file holds prompts: nothing of its content goes to the log.
fn read() -> Vec<Waiting> {
    let Some(folder) = settings_folder() else {
        return Vec::new();
    };
    let mut content = Vec::new();
    let read = std::fs::File::open(folder.join(WAITING))
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut content));
    if let Err(error) = read {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, "cannot read the waiting requests");
        }
        return Vec::new();
    }

    let entries = serde_json::from_slice::<Vec<Waiting>>(&content)
        .ok()
        .filter(|entries| {
            content.len() as u64 <= MAX_FILE_BYTES
                && entries.len() <= MAX_ENTRIES
                && entries.iter().all(Waiting::is_valid)
        });
    if entries.is_none() {
        tracing::warn!(bytes = content.len(), "the waiting requests are not valid");
    }

    entries.unwrap_or_default()
}

fn write(entries: &[Waiting]) -> std::io::Result<()> {
    let folder = settings_folder().ok_or_else(|| std::io::Error::other("no settings folder"))?;
    std::fs::create_dir_all(&folder)?;

    write_private(&folder.join(WAITING), &serde_json::to_vec(entries)?)
}

impl Jobs {
    pub(super) fn restore_waiting(&mut self, cx: &mut Context<Self>) {
        cx.observe_self(Self::save_waiting).detach();
        cx.spawn(async move |jobs, cx| {
            let entries = cx.background_spawn(async { read() }).await;
            let _ = jobs.update(cx, |jobs, cx| {
                for entry in &entries {
                    jobs.add_waiting(entry.clone());
                }
                jobs.saved_waiting = Some(entries);
                cx.notify();
            });
        })
        .detach();
    }

    fn add_waiting(&mut self, entry: Waiting) {
        let order = Order {
            seconds: entry.seconds,
            ..Order::new(entry.kind, entry.prompt, &entry.aspect_ratio)
        };
        let job_id = self.add(order, entry.folder, entry.project_id, entry.task_id);
        if let Some(job) = self.job_mut(job_id) {
            job.state = State::Restored {
                needs_files: entry.needs_files,
            };
            job.variants = entry.variants;
            if entry.is_cheaper {
                job.thoroughness = Thoroughness::Fast;
            }
            // A yes of the last run does not outlive it.
            job.asked_by = entry.asked_by.map(|message_id| AskedBy {
                message_id,
                yes: None,
                skips_questions: None,
            });
        }
    }

    fn save_waiting(&mut self, cx: &mut Context<Self>) {
        // Until the file is read, writing would lose what it holds.
        let Some(saved) = &self.saved_waiting else {
            return;
        };
        let mut entries: Vec<Waiting> = self
            .list
            .iter()
            .rev()
            .filter_map(Waiting::of)
            .filter(Waiting::is_valid)
            .take(MAX_ENTRIES)
            .collect();
        entries.reverse();
        if *saved == entries {
            return;
        }
        self.saved_waiting = Some(entries.clone());

        // One write after another, so an older list never lands last.
        let previous = self.waiting_write.take();
        self.waiting_write = Some(cx.background_spawn(async move {
            if let Some(previous) = previous {
                previous.await;
            }
            if let Err(error) = write(&entries) {
                tracing::warn!(%error, "cannot keep the waiting requests");
            }
        }));
    }

    /// The person's press on the price of a restored card.
    pub fn buy_restored(&mut self, job_id: u64, quote: Quote, cx: &mut Context<Self>) {
        let Some(job) = self.job_mut(job_id) else {
            return;
        };
        if !matches!(job.state, State::Restored { needs_files: false }) {
            return;
        }
        job.quote = Some(quote);
        let yes = job.agree_to(job.agreed_price());
        self.run(job_id, yes, cx);
    }
}
