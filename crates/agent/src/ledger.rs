use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params, params_from_iter,
};
use ulid::Ulid;

use crate::models::{MAX_CALL_MICRO_DOLLARS, Model, Work};
use crate::requests::{PaidRequest, Reserved};

const SCHEMA_VERSION: i64 = 2;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
// Together a little over a minute.
const WRITE_ATTEMPTS: u32 = 20;
const FIRST_WRITE_DELAY: Duration = Duration::from_millis(50);
const MAX_WRITE_DELAY: Duration = Duration::from_secs(5);
const OPEN_ATTEMPTS: u32 = 100;
const OPEN_DELAY: Duration = Duration::from_millis(50);
const SETTLE: &str = "UPDATE calls SET cost = ?2, units = COALESCE(?3, units) WHERE call_id = ?1";
const SET_JOB: &str = "UPDATE calls SET job = ?2 WHERE call_id = ?1";
const UNCONFIRMED: &str = "UPDATE calls SET is_unconfirmed = 1 WHERE call_id = ?1";
const AGENT_COST: &str = "
INSERT INTO calls (call_id, task_id, project_id, work, model, at, estimate, cost)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
ON CONFLICT (call_id) DO UPDATE SET cost = excluded.cost";

// The first values of the settings screen: $2 a task, $5 a project, $30 a month, ask over $0.50.
const SCHEMA: &str = "
CREATE TABLE calls (
    call_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    work TEXT NOT NULL,
    model TEXT NOT NULL,
    at INTEGER NOT NULL,
    estimate INTEGER NOT NULL,
    cost INTEGER,
    units INTEGER,
    job TEXT,
    is_unconfirmed INTEGER
);
CREATE INDEX calls_task ON calls (task_id);
CREATE INDEX calls_project ON calls (project_id);
CREATE TABLE limits (task INTEGER, project INTEGER, month INTEGER, confirm_above INTEGER);
INSERT INTO limits VALUES (2000000, 5000000, 30000000, 500000);
";

// What the person added to one task, project or month. The limits of the settings stay.
const ALLOWANCES: &str =
    "CREATE TABLE allowances (scope TEXT NOT NULL, key TEXT NOT NULL, amount INTEGER NOT NULL)";

// A call that never got a price counts at its estimate.
const SPENT: &str = "COALESCE(SUM(COALESCE(cost, estimate)), 0)";
const MONTH: &str = "strftime('%Y-%m', at, 'unixepoch', 'localtime')";
const THIS_MONTH: &str = "strftime('%Y-%m', 'now', 'localtime')";

#[derive(Debug, thiserror::Error)]
pub enum LedgerError {
    #[error("the budget file was made by a newer version of the app")]
    Newer,
    #[error("the {scope:?} limit leaves {left_micro_dollars} micro-dollars")]
    OverLimit {
        scope: Scope,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
    },
    #[error("the model has no price for this request")]
    NoPrice,
    #[error("the person must confirm {estimate_micro_dollars} micro-dollars")]
    NeedsConfirmation {
        task_id: String,
        estimate_micro_dollars: i64,
        threshold_micro_dollars: i64,
    },
    #[error("the budget database failed: {0}")]
    Database(#[from] rusqlite::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Task,
    Project,
    Month,
}

impl Scope {
    fn name(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Project => "project",
            Self::Month => "month",
        }
    }
}

/// Micro-dollars. `None` is no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub task: Option<i64>,
    pub project: Option<i64>,
    pub month: Option<i64>,
    pub confirm_above: Option<i64>,
}

/// The person's yes to a price in one task. Only the app makes one: it is never read from a
/// tool or a model. Chat calls share the amount; any other call uses it up.
#[derive(Debug)]
pub struct Confirmation {
    task_id: String,
    left_micro_dollars: i64,
}

impl Confirmation {
    pub fn given_by_the_person(task_id: &str, up_to_micro_dollars: i64) -> Self {
        Self {
            task_id: task_id.to_owned(),
            left_micro_dollars: up_to_micro_dollars,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Charge {
    pub task_id: String,
    pub project_id: String,
    pub work: Work,
    pub model: String,
    pub estimate_micro_dollars: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    Task,
    Project,
    Model,
    Work,
    Month,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Total {
    pub key: String,
    pub micro_dollars: i64,
    pub calls: i64,
    /// Some of the sum is what was held, not a price that OpenRouter confirmed.
    pub is_estimate: bool,
    /// The last call, as `DD.MM HH:MM` of this computer.
    pub last_at: String,
}

/// Money held for one paid call. Dropped without a price, it stays counted at its estimate.
#[must_use]
pub struct Reservation {
    ledger: Ledger,
    call_id: String,
    model: String,
    estimate_micro_dollars: i64,
    /// The lock of a running video job. The system ends it when the process dies.
    claim: Option<File>,
}

impl Reservation {
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn estimate_micro_dollars(&self) -> i64 {
        self.estimate_micro_dollars
    }

    /// Writes the price as soon as it is known. `units` are tokens, seconds or items.
    pub(crate) fn record(&self, cost_micro_dollars: i64, units: Option<i64>) {
        let cost = cost_micro_dollars.clamp(0, MAX_CALL_MICRO_DOLLARS);
        if cost > self.estimate_micro_dollars {
            tracing::warn!(call_id = %self.call_id, "the price is above what was held");
        }
        let values = vec![
            Value::from(self.call_id.clone()),
            Value::from(cost),
            units.map_or(Value::Null, Value::from),
        ];
        self.ledger.write(SETTLE, values);
        tracing::info!(call_id = %self.call_id, cost_micro_dollars = cost, "paid call settled");
    }

    pub fn settle(self, cost_micro_dollars: i64, units: Option<i64>) {
        self.record(cost_micro_dollars, units);
    }

    /// Only for a call that surely was not charged.
    pub fn release(self) {
        self.settle(0, None);
    }

    /// Where a running video job is asked about; `None` when there is nothing left to fetch.
    pub(crate) fn save_job(&self, job: Option<&str>) {
        let value = job.map_or(Value::Null, |job| Value::from(job.to_owned()));
        let values = vec![Value::from(self.call_id.clone()), value];
        self.ledger.write(SET_JOB, values);
        if job.is_none() {
            let _ = std::fs::remove_file(self.ledger.lock_file(&self.call_id));
        }
    }

    /// Keeps other runs of the app and other calls away from the job of this reservation.
    pub(crate) fn claim(&mut self) {
        self.claim = self.ledger.claim(&self.call_id);
    }

    /// The video is there, but its price never came: the estimate stays counted.
    pub(crate) fn mark_unconfirmed(&self) {
        let values = vec![Value::from(self.call_id.clone())];
        self.ledger.write(UNCONFIRMED, values);
        tracing::warn!(call_id = %self.call_id, "price not confirmed");
    }
}

/// A paid video whose file is not on the disk yet. `Client::resume_video` fetches it. While
/// the value lives, nobody else gets the same job.
pub struct UnfinishedVideo {
    pub task_id: String,
    pub project_id: String,
    pub model: String,
    pub(crate) job: String,
    pub(crate) reservation: Reservation,
}

impl UnfinishedVideo {
    pub fn call_id(&self) -> &str {
        self.reservation.call_id()
    }

    /// Gives the video up, when the person says so. Its money stays counted.
    pub fn discard(self) {
        self.reservation.save_job(None);
    }
}

struct Store {
    connection: Connection,
    /// Writes that found the file busy, the newest one of each kind for each call.
    pending: BTreeMap<(String, &'static str), Vec<Value>>,
    is_retrying: bool,
}

impl Store {
    fn flush(&mut self, wait: Duration) -> rusqlite::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }

        self.connection.busy_timeout(wait)?;
        let mut written = Ok(());
        while let Some(entry) = self.pending.first_entry() {
            let (_, sql) = entry.key();
            if let Err(error) = self.connection.execute(sql, params_from_iter(entry.get())) {
                written = Err(error);
                break;
            }
            entry.remove();
        }
        self.connection.busy_timeout(BUSY_TIMEOUT)?;

        written
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Err(error) = self.flush(BUSY_TIMEOUT) {
            tracing::error!(%error, "budget write lost, the estimate stays counted");
        }
    }
}

fn locked(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    // A panic elsewhere cannot leave a half transaction: SQLite rolls it back.
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

// Sleeps without the lock, so nobody waits for a busy file but this thread.
fn retry_writes(store: Weak<Mutex<Store>>) {
    let mut delay = FIRST_WRITE_DELAY;
    for _ in 0..WRITE_ATTEMPTS {
        thread::sleep(delay);
        delay = (delay * 2).min(MAX_WRITE_DELAY);
        let Some(store) = store.upgrade() else { return };
        let mut store = locked(&store);
        if store.flush(Duration::ZERO).is_ok() {
            store.is_retrying = false;
            return;
        }
    }
    if let Some(store) = store.upgrade() {
        locked(&store).is_retrying = false;
    }
}

#[derive(Clone)]
pub struct Ledger {
    store: Arc<Mutex<Store>>,
    file: Arc<Path>,
}

impl Ledger {
    pub fn open(file: &Path) -> Result<Self, LedgerError> {
        let mut connection = Connection::open(file)?;
        connection.busy_timeout(BUSY_TIMEOUT)?;
        let version = schema_version(&connection)?;
        if version > SCHEMA_VERSION {
            return Err(LedgerError::Newer);
        }
        // A current file is not locked for writing, so a busy one still opens.
        if version < SCHEMA_VERSION {
            set_wal(&connection)?;
            let migration = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let version = schema_version(&migration)?;
            if version < 1 {
                migration.execute_batch(SCHEMA)?;
            }
            if version < 2 {
                migration.execute_batch(ALLOWANCES)?;
            }
            migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            migration.commit()?;
        }

        Ok(Self {
            store: Arc::new(Mutex::new(Store {
                connection,
                pending: BTreeMap::new(),
                is_retrying: false,
            })),
            file: file.into(),
        })
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        locked(&self.store)
    }

    // One try here, without waiting; a busy file is left to a thread of its own.
    fn write(&self, sql: &'static str, values: Vec<Value>) {
        let Some(Value::Text(call_id)) = values.first() else {
            return;
        };
        let mut store = self.store();
        store.pending.insert((call_id.clone(), sql), values);
        let Err(error) = store.flush(Duration::ZERO) else {
            return;
        };

        tracing::warn!(%error, "budget write kept for later");
        if !store.is_retrying {
            let weak = Arc::downgrade(&self.store);
            store.is_retrying = thread::Builder::new()
                .name("budget".to_owned())
                .spawn(move || retry_writes(weak))
                .is_ok();
        }
    }

    /// Writes what a busy file held back. It blocks; the app calls it when it quits.
    pub fn flush(&self) -> Result<(), LedgerError> {
        Ok(self.store().flush(BUSY_TIMEOUT)?)
    }

    /// What an outside agent says one task cost so far. Each call replaces the last one. No
    /// limit stops it, because the app cannot, but it counts towards all of them.
    pub fn record_agent_cost(
        &self,
        task_id: &str,
        project_id: &str,
        agent: &str,
        task_micro_dollars: i64,
    ) {
        let cost = task_micro_dollars.clamp(0, MAX_CALL_MICRO_DOLLARS);
        let values = vec![
            Value::from(format!("agent-{task_id}")),
            Value::from(task_id.to_owned()),
            Value::from(project_id.to_owned()),
            Value::from(Work::Chat.name().to_owned()),
            Value::from(agent.to_owned()),
            Value::from(now()),
            Value::from(cost),
        ];
        self.write(AGENT_COST, values);
    }

    fn lock_file(&self, call_id: &str) -> PathBuf {
        let mut name = self.file.as_os_str().to_owned();
        name.push(format!(".{call_id}.lock"));
        name.into()
    }

    // `None` when another one holds the job.
    fn claim(&self, call_id: &str) -> Option<File> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.lock_file(call_id))
            .ok()?;
        file.try_lock().ok()?;
        Some(file)
    }

    /// Estimates the price from the request itself and holds it, so the two cannot differ.
    pub fn reserve_for<R: PaidRequest>(
        &self,
        task_id: &str,
        project_id: &str,
        model: &Model,
        request: R,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Reserved<R>, LedgerError> {
        let estimate = model
            .estimate(request.usage())
            .ok_or(LedgerError::NoPrice)?;
        let charge = Charge {
            task_id: task_id.to_owned(),
            project_id: project_id.to_owned(),
            work: request.work(),
            model: model.model_id.clone(),
            estimate_micro_dollars: estimate,
        };
        let reservation = self.reserve(charge, confirmation)?;

        Ok(Reserved {
            reservation,
            request,
        })
    }

    /// The jobs that nobody is running now.
    pub fn unfinished_videos(&self) -> Result<Vec<UnfinishedVideo>, LedgerError> {
        let call_ids: Vec<String> = {
            let store = self.store();
            let mut statement = store
                .connection
                .prepare("SELECT call_id FROM calls WHERE job IS NOT NULL ORDER BY at")?;
            statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<_, _>>()?
        };

        let mut videos = Vec::new();
        for call_id in call_ids {
            // The id goes into the name of the lock file.
            if Ulid::from_string(&call_id).is_err() {
                continue;
            }
            let Some(claim) = self.claim(&call_id) else {
                continue;
            };
            // Read again under the claim: the one who held it may have finished the job.
            let video = self
                .store()
                .connection
                .query_row(
                    "SELECT task_id, project_id, model, estimate, job FROM calls \
                     WHERE call_id = ?1 AND job IS NOT NULL",
                    [&call_id],
                    |row| {
                        let model: String = row.get(2)?;
                        Ok(UnfinishedVideo {
                            task_id: row.get(0)?,
                            project_id: row.get(1)?,
                            model: model.clone(),
                            job: row.get(4)?,
                            reservation: Reservation {
                                ledger: self.clone(),
                                call_id: call_id.clone(),
                                model,
                                estimate_micro_dollars: row.get(3)?,
                                claim: Some(claim),
                            },
                        })
                    },
                )
                .optional()?;
            videos.extend(video);
        }

        Ok(videos)
    }

    pub fn reserve(
        &self,
        charge: Charge,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Reservation, LedgerError> {
        let estimate = charge
            .estimate_micro_dollars
            .clamp(0, MAX_CALL_MICRO_DOLLARS);
        let call_id = Ulid::generate().to_string();
        let at = now();

        let mut store = self.store();
        // Sums are right when the kept writes are in; a busy file leaves the estimates.
        let _ = store.flush(Duration::ZERO);
        // Immediate: no other writer, also of another process, between the sum and the insert.
        let change = store
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let limits = read_limits(&change)?;
        if let Some((scope, left)) = strictest(&change, limits, &charge)?
            && estimate > left
        {
            return Err(LedgerError::OverLimit {
                scope,
                left_micro_dollars: left.max(0),
                estimate_micro_dollars: estimate,
            });
        }
        let mut used = None;
        if let Some(threshold) = limits.confirm_above
            && estimate > threshold
        {
            let covering = confirmation
                .filter(|yes| yes.task_id == charge.task_id && estimate <= yes.left_micro_dollars);
            let Some(yes) = covering else {
                return Err(LedgerError::NeedsConfirmation {
                    task_id: charge.task_id,
                    estimate_micro_dollars: estimate,
                    threshold_micro_dollars: threshold,
                });
            };
            used = Some(yes);
        }
        change.execute(
            "INSERT INTO calls VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, NULL, NULL)",
            params![
                call_id,
                charge.task_id,
                charge.project_id,
                charge.work.name(),
                charge.model,
                at,
                estimate,
            ],
        )?;
        change.commit()?;
        drop(store);
        if let Some(yes) = used {
            yes.left_micro_dollars = match charge.work {
                Work::Chat => yes.left_micro_dollars - estimate,
                _ => 0,
            };
        }

        Ok(Reservation {
            ledger: self.clone(),
            call_id,
            model: charge.model,
            estimate_micro_dollars: estimate,
            claim: None,
        })
    }

    pub fn limits(&self) -> Result<Limits, LedgerError> {
        Ok(read_limits(&self.store().connection)?)
    }

    /// For the settings screen only: no tool and no model reaches this.
    pub fn set_limits_chosen_by_the_person(&self, limits: Limits) -> Result<(), LedgerError> {
        self.store().connection.execute(
            "UPDATE limits SET task = ?1, project = ?2, month = ?3, confirm_above = ?4",
            params![
                limits.task,
                limits.project,
                limits.month,
                limits.confirm_above
            ],
        )?;
        Ok(())
    }

    /// For the button on a stopped request only: no tool and no model reaches this. It adds to
    /// the one task, project or month, and the limit of the settings stays.
    pub fn add_allowance_chosen_by_the_person(
        &self,
        scope: Scope,
        task_id: &str,
        project_id: &str,
        micro_dollars: i64,
    ) -> Result<(), LedgerError> {
        let key = match scope {
            Scope::Task => Some(task_id),
            Scope::Project => Some(project_id),
            Scope::Month => None,
        };
        self.store().connection.execute(
            &format!("INSERT INTO allowances VALUES (?1, COALESCE(?2, {THIS_MONTH}), ?3)"),
            params![scope.name(), key, micro_dollars],
        )?;
        Ok(())
    }

    /// The limit of one task with what the person added to it. `None` is no limit.
    pub fn task_limit(&self, task_id: &str) -> Result<Option<i64>, LedgerError> {
        let store = self.store();
        let limit = read_limits(&store.connection)?.task;
        let more = allowance(&store.connection, Scope::Task, task_id)?;

        Ok(limit.map(|limit| limit.saturating_add(more)))
    }

    /// What the strictest limit still allows. `None` when there is no limit.
    pub fn left(
        &self,
        task_id: &str,
        project_id: &str,
    ) -> Result<Option<(Scope, i64)>, LedgerError> {
        let store = self.store();
        let limits = read_limits(&store.connection)?;
        let charge = Charge {
            task_id: task_id.to_owned(),
            project_id: project_id.to_owned(),
            work: Work::Chat,
            model: String::new(),
            estimate_micro_dollars: 0,
        };
        let left = strictest(&store.connection, limits, &charge)?;

        Ok(left.map(|(scope, left)| (scope, left.max(0))))
    }

    /// What one call counts for: its cost, or the estimate while no price came.
    pub fn cost_of(&self, call_id: &str) -> Result<i64, LedgerError> {
        let cost = self.store().connection.query_row(
            "SELECT COALESCE(cost, estimate) FROM calls WHERE call_id = ?1",
            [call_id],
            |row| row.get(0),
        )?;
        Ok(cost)
    }

    pub fn spent_on_task(&self, task_id: &str) -> Result<i64, LedgerError> {
        Ok(self.store().connection.query_row(
            &format!("SELECT {SPENT} FROM calls WHERE task_id = ?1"),
            [task_id],
            |row| row.get(0),
        )?)
    }

    /// `YYYY-MM` of this computer, as `totals` takes it.
    pub fn current_month(&self) -> Result<String, LedgerError> {
        Ok(self
            .store()
            .connection
            .query_row(&format!("SELECT {THIS_MONTH}"), [], |row| row.get(0))?)
    }

    pub fn spent_this_month(&self) -> Result<i64, LedgerError> {
        Ok(self.store().connection.query_row(
            &format!("SELECT {SPENT} FROM calls WHERE {MONTH} = {THIS_MONTH}"),
            [],
            |row| row.get(0),
        )?)
    }

    /// The most expensive first. `month` is `YYYY-MM`; `None` is all time.
    pub fn totals(
        &self,
        grouping: Grouping,
        month: Option<&str>,
    ) -> Result<Vec<Total>, LedgerError> {
        let column = match grouping {
            Grouping::Task => "task_id",
            Grouping::Project => "project_id",
            Grouping::Model => "model",
            Grouping::Work => "work",
            Grouping::Month => MONTH,
        };
        let store = self.store();
        let mut statement = store.connection.prepare(&format!(
            "SELECT {column}, {SPENT}, COUNT(*), \
             MAX(cost IS NULL OR COALESCE(is_unconfirmed, 0)), \
             strftime('%d.%m %H:%M', MAX(at), 'unixepoch', 'localtime') FROM calls \
             WHERE ?1 IS NULL OR {MONTH} = ?1 GROUP BY 1 ORDER BY 2 DESC, MAX(at) DESC"
        ))?;
        let totals = statement
            .query_map([month], |row| {
                Ok(Total {
                    key: row.get(0)?,
                    micro_dollars: row.get(1)?,
                    calls: row.get(2)?,
                    is_estimate: row.get(3)?,
                    last_at: row.get(4)?,
                })
            })?
            .collect::<Result<_, _>>()?;

        Ok(totals)
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

// Two processes that make the file at once: SQLite refuses the second one without waiting.
fn set_wal(connection: &Connection) -> rusqlite::Result<()> {
    let mut attempt = 1;
    loop {
        match connection.pragma_update(None, "journal_mode", "WAL") {
            Err(error)
                if attempt < OPEN_ATTEMPTS
                    && error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) =>
            {
                thread::sleep(OPEN_DELAY);
                attempt += 1;
            }
            done => return done,
        }
    }
}

fn schema_version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn read_limits(connection: &Connection) -> rusqlite::Result<Limits> {
    let read = |row: &Row| {
        Ok(Limits {
            task: row.get(0)?,
            project: row.get(1)?,
            month: row.get(2)?,
            confirm_above: row.get(3)?,
        })
    };
    let limits = connection
        .query_row("SELECT * FROM limits", [], read)
        .optional()?;

    // A missing row is a damaged file: allow nothing.
    Ok(limits.unwrap_or(Limits {
        task: Some(0),
        project: Some(0),
        month: Some(0),
        confirm_above: Some(0),
    }))
}

// `key` is not read for a month: it is always this one.
fn allowance(connection: &Connection, scope: Scope, key: &str) -> rusqlite::Result<i64> {
    let key = (scope != Scope::Month).then_some(key);
    connection.query_row(
        &format!(
            "SELECT COALESCE(SUM(amount), 0) FROM allowances \
             WHERE scope = ?1 AND key = COALESCE(?2, {THIS_MONTH})"
        ),
        params![scope.name(), key],
        |row| row.get(0),
    )
}

fn strictest(
    connection: &Connection,
    limits: Limits,
    charge: &Charge,
) -> rusqlite::Result<Option<(Scope, i64)>> {
    let scopes = [
        (Scope::Task, limits.task, "task_id = ?1", &*charge.task_id),
        (
            Scope::Project,
            limits.project,
            "project_id = ?1",
            &*charge.project_id,
        ),
        (Scope::Month, limits.month, "?1 = ''", ""),
    ];

    let mut strictest: Option<(Scope, i64)> = None;
    for (scope, limit, matching, key) in scopes {
        let Some(limit) = limit else { continue };
        let month = match scope {
            Scope::Month => format!("AND {MONTH} = {THIS_MONTH}"),
            _ => String::new(),
        };
        let spent: i64 = connection.query_row(
            &format!("SELECT {SPENT} FROM calls WHERE {matching} {month}"),
            [key],
            |row| row.get(0),
        )?;
        let more = allowance(connection, scope, key)?;
        let left = limit.saturating_add(more).saturating_sub(spent);
        if strictest.is_none_or(|(_, least)| left < least) {
            strictest = Some((scope, left));
        }
    }

    Ok(strictest)
}
