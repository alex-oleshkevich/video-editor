use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use editor_agent::{ApiError, ApiKey, Catalog, Client, Ledger, Model, Thoroughness, Work};

use crate::language::tr;
use crate::settings::settings_folder;

const LEDGER_FILE: &str = "budget.db";
const CATALOG_FILE: &str = "models.json";
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Grows when the person saves or removes the key, so a running agent is started again.
pub static KEY_CHANGES: AtomicU64 = AtomicU64::new(0);

pub fn key_changed() {
    KEY_CHANGES.fetch_add(1, Ordering::Relaxed);
}

/// A debug build can talk to a fake server on this computer; no other host is ever accepted.
pub fn client(key: Option<ApiKey>) -> Result<Client, ApiError> {
    match std::env::var_os("VIDEO_EDITOR_OPENROUTER") {
        None => Client::new(key),
        Some(base) if cfg!(debug_assertions) => {
            let base = base.to_str().ok_or(ApiError::UnsafeAddress)?;
            Client::with_local_server(key, base, LOCAL_TIMEOUT)
        }
        Some(_) => Err(ApiError::UnsafeAddress),
    }
}

// One for the app, so the flush at quit writes all that a busy file held back.
static LEDGER: OnceLock<Ledger> = OnceLock::new();
static FETCHING: Mutex<()> = Mutex::new(());

/// It reads the disk: call it off the UI thread.
pub fn ledger() -> Result<Ledger> {
    if let Some(ledger) = LEDGER.get() {
        return Ok(ledger.clone());
    }
    let folder = settings_folder().context("no folder for the budget")?;
    std::fs::create_dir_all(&folder)?;
    let ledger = Ledger::open(&folder.join(LEDGER_FILE))?;

    Ok(LEDGER.get_or_init(|| ledger).clone())
}

pub fn flush_ledger() {
    if let Some(ledger) = LEDGER.get() {
        ledger.settle_open_dictation();
        if let Err(error) = ledger.flush() {
            tracing::warn!(%error, "cannot write the budget");
        }
    }
}

pub fn saved_catalog() -> Option<Catalog> {
    Catalog::load(&settings_folder()?.join(CATALOG_FILE))
}

fn is_fresh(catalog: &Catalog) -> bool {
    Catalog::prices_are_fresh(catalog.fetched_at)
}

pub enum ModelList {
    Loading,
    Fresh(Arc<Catalog>),
    /// The saved copy, because OpenRouter does not answer.
    Saved(Arc<Catalog>),
    Failed,
}

/// What to show after the saved list: that one while it is fresh, else a new one. It blocks on
/// the network: call it off the UI thread.
pub fn refreshed_list(saved: Option<Arc<Catalog>>) -> ModelList {
    if let Some(saved) = saved.as_ref().filter(|saved| is_fresh(saved)) {
        return ModelList::Fresh(saved.clone());
    }
    // One fetch at a time: who waited here finds what the first one saved.
    let _fetching = FETCHING.lock().unwrap_or_else(PoisonError::into_inner);
    let saved = saved_catalog().map(Arc::new).or(saved);
    if let Some(saved) = saved.as_ref().filter(|saved| is_fresh(saved)) {
        return ModelList::Fresh(saved.clone());
    }
    match (
        client(None).and_then(|client| fetch_catalog(&client)),
        saved,
    ) {
        (Ok(catalog), _) => ModelList::Fresh(Arc::new(catalog)),
        (Err(_), Some(saved)) => ModelList::Saved(saved),
        (Err(_), None) => ModelList::Failed,
    }
}

pub fn no_list_text() -> &'static str {
    tr(
        "No connection, so there is no list of models yet. Check the network and try again",
        "Нет связи, поэтому списка моделей пока нет. Проверьте сеть и повторите",
    )
}

/// It blocks on the network: call it off the UI thread.
pub fn fetch_catalog(client: &Client) -> Result<Catalog, ApiError> {
    let catalog = Catalog::fetch_blocking(client)?;
    if let Some(folder) = settings_folder() {
        let saved = std::fs::create_dir_all(&folder)
            .and_then(|()| catalog.save(&folder.join(CATALOG_FILE)));
        if let Err(error) = saved {
            tracing::warn!(%error, "cannot save the model list");
        }
    }

    Ok(catalog)
}

/// A price used for a purchase must come from a fresh list.
pub fn catalog(client: &Client) -> Option<Catalog> {
    match saved_catalog() {
        Some(saved) if is_fresh(&saved) => Some(saved),
        _ => fetch_catalog(client).ok(),
    }
}

/// The model the person chose for this work while it is listed, else the automatic one.
pub fn model_for<'a>(
    catalog: &'a Catalog,
    chosen: &BTreeMap<String, String>,
    work: Work,
    thoroughness: Thoroughness,
) -> Option<&'a Model> {
    chosen
        .get(work.name())
        .and_then(|model_id| catalog.for_work(work).find(|m| &m.model_id == model_id))
        .or_else(|| catalog.automatic(work, thoroughness))
}
