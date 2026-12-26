use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use editor_agent::{ApiError, ApiKey, Catalog, Client, Ledger, Model, Thoroughness, Work};

use crate::settings::settings_folder;

const LEDGER_FILE: &str = "budget.db";
const CATALOG_FILE: &str = "models.json";
const CATALOG_AGE: Duration = Duration::from_secs(24 * 60 * 60);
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
    if let Some(ledger) = LEDGER.get()
        && let Err(error) = ledger.flush()
    {
        tracing::warn!(%error, "cannot write the budget");
    }
}

pub fn saved_catalog() -> Option<Catalog> {
    Catalog::load(&settings_folder()?.join(CATALOG_FILE))
}

pub fn is_fresh(catalog: &Catalog) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    now.saturating_sub(catalog.fetched_at) < CATALOG_AGE.as_secs()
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

/// The saved list while it is fresh or the network is away.
pub fn catalog(client: &Client) -> Option<Catalog> {
    match saved_catalog() {
        Some(saved) if is_fresh(&saved) => Some(saved),
        saved => fetch_catalog(client).ok().or(saved),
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
