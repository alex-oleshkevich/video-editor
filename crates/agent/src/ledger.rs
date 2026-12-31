use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::types::Value;
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Row, Transaction, TransactionBehavior, params,
    params_from_iter,
};
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::sync::Notify;
use tokio::task::block_in_place;
use tokio::time::sleep;
use ulid::Ulid;

use crate::live::OpenSession;
use crate::models::{MAX_CALL_MICRO_DOLLARS, MICRO_DOLLARS_PER_CENT, Model, Usage, Work};
use crate::requests::{PaidRequest, Reserved, Submission};

const SCHEMA_VERSION: i64 = 4;
// What the overruns of one task may add up to while the person is not asked.
const UNASKED_OVERRUN_STOP: i64 = 100_000;
// `accepted_cost` of such a call: its overrun counts towards the sum and stops nothing alone.
const UNASKED_COST: i64 = -1;
#[cfg(unix)]
const OWNER_ONLY: u32 = 0o600;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
// A writer holds the file until its commit is on the disk, which takes 14 s on a loaded one.
// Refusing a paid call then would be refusing it while there is money.
const WRITE_WAIT: Duration = Duration::from_secs(60);
const PAYMENT_LOOKUP_LOCK: &str = "payment-lookup";
// Held only while the provider is asked: other calls wait for a scan and not for this.
const LOOKUP_UNDER_WAY_LOCK: &str = "payment-lookup-under-way";
// A scan takes milliseconds; this is for a loaded machine.
const SCAN_WAIT: Duration = Duration::from_secs(5);
const SCAN_RETRY: Duration = Duration::from_millis(5);
// Together a little over a minute.
const WRITE_ATTEMPTS: u32 = 20;
const FIRST_WRITE_DELAY: Duration = Duration::from_millis(50);
const MAX_WRITE_DELAY: Duration = Duration::from_secs(5);
pub(crate) const PRICE_POLL: Duration = Duration::from_millis(200);
// A request ends long before: by its last token, or when it brings no data.
const STEP_WAIT: Duration = Duration::from_secs(10 * 60);
// Far above the time one call takes. Older rows can come from before calls were marked as sent.
const UNPRICED_CALL_SECONDS: i64 = 24 * 60 * 60;
const OPEN_ATTEMPTS: u32 = 100;
const OPEN_DELAY: Duration = Duration::from_millis(50);
const SETTLE: &str = "UPDATE calls SET cost = ?2, units = COALESCE(?3, units) WHERE call_id = ?1";
const RELEASE: &str = "UPDATE calls SET cost = 0, refused = 1 WHERE call_id = ?1";
const SET_JOB: &str = "UPDATE calls SET job = ?2 WHERE call_id = ?1";
// A row with a price was not left unsent, whatever its mark says.
const RELEASE_UNSENT: &str =
    "UPDATE calls SET cost = 0, refused = 1 WHERE call_id = ?1 AND cost IS NULL";
const UNCONFIRMED: &str = "UPDATE calls SET is_unconfirmed = 1 WHERE call_id = ?1";
const CLEAR_PENDING: &str = "DELETE FROM submitted WHERE call_id = ?1";
const CLEAR_UNSENT: &str = "DELETE FROM unsent WHERE call_id = ?1";
const AGENT_COST: &str = "
INSERT INTO calls (call_id, task_id, project_id, work, model, at, estimate, cost)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
ON CONFLICT (call_id) DO UPDATE SET cost = MAX(COALESCE(cost, 0), excluded.cost),
estimate = MAX(estimate, excluded.estimate)";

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
    #[error("the budget database could not be opened")]
    Open,
    #[error("the budget file was made by a newer version of the app")]
    Newer,
    #[error("the {scope:?} limit leaves {left_micro_dollars} micro-dollars")]
    OverLimit {
        scope: Scope,
        left_micro_dollars: i64,
        estimate_micro_dollars: i64,
        offer: Box<AllowanceOffer>,
    },
    #[error("the provider charged more than the estimate")]
    CostIncreased {
        call_id: String,
        cost: i64,
        estimate: i64,
        /// `cost` and `estimate` add up several requests of one task.
        is_sum: bool,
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
    #[error("the provider receipt could not be saved")]
    Receipt,
    #[error("a previous payment is unconfirmed")]
    UnconfirmedPayment,
    #[error("a sound that is being made has no price yet")]
    UnpricedSound,
    #[error("another step of an agent has no price yet")]
    UnsettledStep,
    #[error("the provider is being asked for the cost")]
    PaymentLookup,
    #[error("the budget limit changed in another window")]
    LimitsChanged,
}

impl LedgerError {
    /// The price of an earlier call can still come: worth a wait.
    pub(crate) fn is_price_pending(&self) -> bool {
        matches!(self, Self::UnpricedSound | Self::PaymentLookup)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Task,
    Project,
    Month,
}

#[derive(Clone, Debug)]
pub struct AllowanceOffer {
    allowance_id: String,
    scope: Scope,
    pub task_id: String,
    project_id: String,
    month: String,
    estimate: i64,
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

/// What lets a call of one task pass the price threshold: the person's yes to a price, or their
/// switch that turns questions off. Only the app makes one: it is never read from a tool or a
/// model. Chat calls share the amount of a yes; any other call uses it up.
pub struct Confirmation {
    task_id: String,
    allows: Allows,
}

enum Allows {
    UpTo(i64),
    /// Asked when the money is held: the switch can go on while the budget file is busy.
    WhileOff(IsStillOff),
}

type IsStillOff = Arc<dyn Fn() -> bool + Send + Sync>;

impl Confirmation {
    pub fn given_by_the_person(task_id: &str, up_to_micro_dollars: i64) -> Self {
        Self {
            task_id: task_id.to_owned(),
            allows: Allows::UpTo(up_to_micro_dollars),
        }
    }

    /// Nobody clicked: the person turned "Ask for permission" off. The limits still hold.
    pub fn questions_turned_off(
        task_id: &str,
        is_still_off: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            task_id: task_id.to_owned(),
            allows: Allows::WhileOff(Arc::new(is_still_off)),
        }
    }
}

impl fmt::Debug for Confirmation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let task_id = &self.task_id;
        formatter
            .debug_struct("Confirmation")
            .field("task_id", task_id)
            .finish_non_exhaustive()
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

// Around every step that can wait for a locked file: the runtime's other tasks move to another thread.
pub fn off_runtime<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current().map(|runtime| runtime.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => block_in_place(work),
        _ => work(),
    }
}

/// Money held for one paid call. Sent and dropped without a price, it stays counted at its
/// estimate; dropped before it is sent, the next budget check gives it back.
#[must_use]
pub struct Reservation {
    pub(crate) ledger: Ledger,
    call_id: String,
    model: String,
    estimate_micro_dollars: i64,
    /// Held with questions off: it asks if the switch is on before it is sent.
    spared: Option<IsStillOff>,
    /// Pico-dollars per input and output token that the estimate used.
    pub(crate) token_prices: Option<(u64, u64)>,
    pub(crate) submission: Option<Submission>,
    pub(crate) is_allowed: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    pub(crate) catalog_fetched_at: Option<u64>,
    /// Held as long as the call lives, and ended by the system when the process dies: an unsent
    /// mark with a free lock was surely never sent.
    _claim: File,
}

impl Reservation {
    /// What `reserve` refuses can have come true since the money was held.
    pub(crate) fn check_before_sending(&self) -> Result<(), LedgerError> {
        let mut store = self.ledger.store();
        if !store.pending_receipts.is_empty() {
            return Err(LedgerError::Receipt);
        }
        store.replay(Duration::ZERO)?;
        self.ledger.check_unanswered(&store)?;
        check_sounds(&store.connection, Some(&self.call_id))?;
        let (task_id, project_id, month): (String, String, String) = store.connection.query_row(
            &format!("SELECT task_id, project_id, {THIS_MONTH} FROM calls WHERE call_id = ?1"),
            [&self.call_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        check_cost_hold(&store.connection, &task_id)?;
        let limits = read_limits(&store.connection)?;
        let offer = AllowanceOffer {
            allowance_id: self.call_id.clone(),
            scope: Scope::Task,
            task_id: task_id.clone(),
            project_id,
            month,
            estimate: self.estimate_micro_dollars,
        };
        // Its own hold is in the sums already.
        check_limits(
            &store.connection,
            limits,
            offer,
            self.estimate_micro_dollars,
        )?;
        match &self.spared {
            Some(is_still_off) if !is_still_off() => {
                Err(limits.question(task_id, self.estimate_micro_dollars))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn prepare_receipt(&mut self) -> Result<(), LedgerError> {
        let store = self.ledger.store();
        off_runtime(|| {
            store.receipts.execute(
                "INSERT OR IGNORE INTO submitted (call_id) VALUES (?1)",
                [&self.call_id],
            )
        })?;
        off_runtime(|| store.receipts.execute(CLEAR_UNSENT, [&self.call_id]))?;
        Ok(())
    }

    pub(crate) fn save_generation(&self, generation_id: &str) -> Result<(), LedgerError> {
        let store = self.ledger.store();
        off_runtime(|| {
            store.receipts.execute(
                "INSERT OR REPLACE INTO generations VALUES (?1, ?2)",
                params![self.call_id, generation_id],
            )
        })?;
        Ok(())
    }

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
    pub(crate) fn record(
        &self,
        cost_micro_dollars: i64,
        units: Option<i64>,
    ) -> Result<(), LedgerError> {
        let cost = cost_micro_dollars.clamp(0, MAX_CALL_MICRO_DOLLARS);
        if cost > self.estimate_micro_dollars {
            tracing::warn!(call_id = %self.call_id, "the price is above what was held");
        }
        self.ledger
            .receipt(&self.call_id, "cost", None, Some(cost), units)?;
        tracing::info!(call_id = %self.call_id, cost_micro_dollars = cost, "paid call settled");
        Ok(())
    }

    pub fn settle(self, cost_micro_dollars: i64, units: Option<i64>) -> Result<(), LedgerError> {
        self.record(cost_micro_dollars, units)
    }

    /// Only for a call that surely was not charged.
    pub fn release(self) {
        self.ledger
            .write(RELEASE, vec![Value::from(self.call_id.clone())]);
        if matches!(self.ledger.was_free(&self.call_id), Ok(true)) {
            let store = self.ledger.store();
            let _ = off_runtime(|| store.receipts.execute(CLEAR_PENDING, [&self.call_id]));
        }
    }

    /// Where a running video job is asked about; `None` when there is nothing left to fetch.
    pub(crate) fn save_job(&self, job: Option<&str>) -> Result<(), LedgerError> {
        self.ledger.receipt(&self.call_id, "job", job, None, None)
    }

    /// The video is there, but its price never came: the estimate stays counted.
    pub(crate) fn mark_unconfirmed(&self) {
        let values = vec![Value::from(self.call_id.clone())];
        self.ledger.write(UNCONFIRMED, values);
        tracing::warn!(call_id = %self.call_id, "price not confirmed");
    }
}

/// Money for one of several like calls, held before any of them is sent. Dropped, it is given
/// back; after a quit the next budget check gives it back.
pub struct Hold(Option<Reservation>);

impl Hold {
    /// The request must be one that the held price covers.
    pub fn take<R: PaidRequest>(
        mut self,
        model: &Model,
        request: R,
    ) -> Result<Reserved<R>, LedgerError> {
        let estimate = model.estimate(request.usage());
        let reservation = self.0.take().ok_or(LedgerError::NoPrice)?;
        if reservation.model != model.model_id
            || estimate.is_none_or(|estimate| estimate > reservation.estimate_micro_dollars)
        {
            reservation.release();
            return Err(LedgerError::NoPrice);
        }

        Ok(Reserved {
            reservation,
            request,
        })
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        // Writing can wait for a locked file, and this can run on the screen's thread.
        if let Some(reservation) = self.0.take() {
            thread::spawn(move || reservation.release());
        }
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
        if self.reservation.save_job(None).is_err() {
            tracing::warn!("cannot discard the video job");
        }
    }
}

type Receipt = (Option<String>, Option<i64>, Option<i64>);

struct Store {
    connection: Connection,
    receipts: Connection,
    spending: Connection,
    pending_receipts: BTreeMap<(String, &'static str), Receipt>,
    /// Writes that found the file busy, the newest one of each kind for each call.
    pending: BTreeMap<(String, &'static str), Vec<Value>>,
    is_retrying: bool,
    /// Told of every write of what is spent or allowed.
    changed: Arc<Notify>,
}

impl Store {
    fn save_receipt(
        &self,
        call_id: &str,
        kind: &str,
        job: Option<&str>,
        cost: Option<i64>,
        units: Option<i64>,
    ) -> rusqlite::Result<()> {
        off_runtime(|| {
            self.receipts.execute(
                "INSERT INTO receipts VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(call_id, kind) DO UPDATE SET
                   job = excluded.job, cost = excluded.cost,
                   units = COALESCE(excluded.units, receipts.units)",
                params![call_id, kind, job, cost, units],
            )
        })?;
        self.changed.notify_waiters();
        Ok(())
    }

    fn flush_receipts(&mut self) -> rusqlite::Result<()> {
        while let Some(((call_id, kind), (job, cost, units))) = self.pending_receipts.iter().next()
        {
            self.save_receipt(call_id, kind, job.as_deref(), *cost, *units)?;
            self.pending_receipts.pop_first();
        }
        self.replay(Duration::ZERO)
    }

    fn replay(&mut self, wait: Duration) -> rusqlite::Result<()> {
        off_runtime(|| self.write_receipts(wait))
    }

    fn write_receipts(&mut self, wait: Duration) -> rusqlite::Result<()> {
        let receipts = self
            .receipts
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let entries = {
            let mut query =
                receipts.prepare("SELECT call_id, kind, job, cost, units FROM receipts")?;
            query
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, Option<i64>>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if !entries.is_empty() {
            self.connection.busy_timeout(wait)?;
            let written = (|| {
                let change = self
                    .connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                for (call_id, kind, job, cost, units) in entries {
                    if kind == "job" {
                        change.execute(SET_JOB, params![call_id, job])?;
                    } else {
                        change.execute(SETTLE, params![call_id, cost, units])?;
                        receipts.execute(CLEAR_PENDING, [&call_id])?;
                        receipts.execute(CLEAR_UNSENT, [&call_id])?;
                        receipts
                            .execute("DELETE FROM generations WHERE call_id = ?1", [&call_id])?;
                    }
                }
                change.commit()
            })();
            self.connection.busy_timeout(BUSY_TIMEOUT)?;
            written?;
            receipts.execute("DELETE FROM receipts", [])?;
        }
        receipts.commit()
    }

    fn flush(&mut self, wait: Duration) -> rusqlite::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }

        self.connection.busy_timeout(wait)?;
        let mut written = Ok(());
        while let Some(entry) = self.pending.first_entry() {
            let (_, sql) = entry.key();
            let values = params_from_iter(entry.get());
            if let Err(error) = off_runtime(|| self.connection.execute(sql, values)) {
                written = Err(error);
                break;
            }
            entry.remove();
            self.changed.notify_waiters();
        }
        self.connection.busy_timeout(BUSY_TIMEOUT)?;

        written
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.replay(BUSY_TIMEOUT);
        if let Err(error) = self.flush(BUSY_TIMEOUT) {
            tracing::error!(%error, "budget write lost, the estimate stays counted");
        }
    }
}

fn is_busy(error: &LedgerError) -> bool {
    matches!(error, LedgerError::Database(error)
        if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy))
}

fn locked(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    // A panic elsewhere cannot leave a half transaction: SQLite rolls it back.
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

// Sleeps without the lock, so nobody waits for a busy file but this thread.
fn retry_writes(store: Weak<Mutex<Store>>) {
    let mut delay = FIRST_WRITE_DELAY;
    let mut attempts = 0;
    loop {
        thread::sleep(delay);
        delay = (delay * 2).min(MAX_WRITE_DELAY);
        let Some(store) = store.upgrade() else { return };
        let mut store = locked(&store);
        let writes = store.flush(Duration::ZERO);
        let receipts = store.flush_receipts();
        attempts += 1;
        if (writes.is_ok() && receipts.is_ok())
            || (attempts >= WRITE_ATTEMPTS && store.pending_receipts.is_empty() && receipts.is_ok())
        {
            store.is_retrying = false;
            return;
        }
    }
}

#[derive(Clone)]
pub struct Ledger {
    store: Arc<Mutex<Store>>,
    file: Arc<Path>,
    wait: Duration,
    /// The live speech sessions that are not paid yet, by call id.
    pub(crate) dictations: Arc<Mutex<BTreeMap<String, OpenSession>>>,
    pub(crate) price_asked: Arc<Notify>,
    changed: Arc<Notify>,
}

impl Ledger {
    pub fn open(file: &Path) -> Result<Self, LedgerError> {
        let mut connection = Connection::open(file).map_err(|_| LedgerError::Open)?;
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
            if version < 3 {
                migration.execute_batch(
                    "ALTER TABLE calls ADD COLUMN refused INTEGER NOT NULL DEFAULT 0",
                )?;
            }
            if version < 4 {
                migration.execute_batch(
                    "CREATE TABLE used_allowances (allowance_id TEXT PRIMARY KEY);
                    ALTER TABLE calls ADD COLUMN accepted_cost INTEGER",
                )?;
            }
            migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            migration.commit()?;
        }

        let receipt_file = file.with_extension("receipts.db");
        #[cfg(unix)]
        {
            File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(OWNER_ONLY)
                .open(&receipt_file)
                .map_err(|_| LedgerError::Receipt)?;
        }
        let receipts = Connection::open(&receipt_file).map_err(|_| LedgerError::Open)?;
        receipts.busy_timeout(BUSY_TIMEOUT)?;
        receipts.execute_batch(
            "PRAGMA synchronous = FULL;
            CREATE TABLE IF NOT EXISTS receipts (
                call_id TEXT NOT NULL, kind TEXT NOT NULL, job TEXT, cost INTEGER,
                units INTEGER, PRIMARY KEY (call_id, kind)
            );
            CREATE TABLE IF NOT EXISTS submitted (call_id TEXT PRIMARY KEY NOT NULL);
            CREATE TABLE IF NOT EXISTS unsent (call_id TEXT PRIMARY KEY NOT NULL);
            CREATE TABLE IF NOT EXISTS generations (
                call_id TEXT PRIMARY KEY NOT NULL, generation_id TEXT NOT NULL
            )",
        )?;
        let spending =
            Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| LedgerError::Open)?;
        spending.busy_timeout(BUSY_TIMEOUT)?;
        spending
            .execute(
                "ATTACH DATABASE ?1 AS settlement",
                [receipt_file.to_str().ok_or(LedgerError::Open)?],
            )
            .map_err(|_| LedgerError::Open)?;
        spending.execute_batch(
            "CREATE TEMP VIEW spending AS
             SELECT c.call_id, c.task_id, c.project_id, c.model, c.work, c.at, c.estimate,
                    COALESCE(r.cost, c.cost) AS cost, c.is_unconfirmed
             FROM main.calls c LEFT JOIN settlement.receipts r
              ON c.call_id = r.call_id AND r.kind = 'cost';",
        )?;
        let changed = Arc::new(Notify::new());
        Ok(Self {
            store: Arc::new(Mutex::new(Store {
                connection,
                receipts,
                spending,
                pending_receipts: BTreeMap::new(),
                pending: BTreeMap::new(),
                is_retrying: false,
                changed: changed.clone(),
            })),
            file: file.into(),
            wait: WRITE_WAIT,
            dictations: Arc::default(),
            price_asked: Arc::default(),
            changed,
        })
    }

    /// How long a paid call waits for a busy budget before it is refused. The app keeps the
    /// default; tests take a short one.
    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        off_runtime(|| locked(&self.store))
    }

    // Waits for the limits file without holding the store, so receipts of other calls go on.
    fn store_to_write(&self, since: Instant) -> Result<MutexGuard<'_, Store>, LedgerError> {
        loop {
            let store = self.store();
            store.connection.busy_timeout(Duration::ZERO)?;
            let free = off_runtime(|| store.connection.execute_batch("BEGIN IMMEDIATE; ROLLBACK"));
            store.connection.busy_timeout(BUSY_TIMEOUT)?;
            match free {
                Ok(()) => return Ok(store),
                Err(error)
                    if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                        && since.elapsed() < self.wait =>
                {
                    drop(store);
                    off_runtime(|| thread::sleep(OPEN_DELAY));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Runs `ready`, then `write` in one transaction of the limits file. When the file is busy
    /// the store is let go before the next try, so that receipts of other calls go on.
    fn write_limits<T>(
        &self,
        mut ready: impl FnMut(&mut Store) -> Result<(), LedgerError>,
        write: impl FnOnce(Transaction<'_>) -> Result<T, LedgerError>,
    ) -> Result<T, LedgerError> {
        let started = Instant::now();
        loop {
            let mut store = self.store_to_write(started)?;
            let failed = match ready(&mut store) {
                Ok(()) => {
                    store.connection.busy_timeout(Duration::ZERO)?;
                    // Immediate: no other writer, also of another process, until the commit.
                    let begun = Transaction::new_unchecked(
                        &store.connection,
                        TransactionBehavior::Immediate,
                    );
                    store.connection.busy_timeout(BUSY_TIMEOUT)?;
                    match begun {
                        Ok(change) => {
                            let written = write(change);
                            store.changed.notify_waiters();
                            return written;
                        }
                        Err(error) => error.into(),
                    }
                }
                Err(error) => error,
            };
            if !is_busy(&failed) || started.elapsed() >= self.wait {
                return Err(failed);
            }
            drop(store);
            off_runtime(|| thread::sleep(OPEN_DELAY));
        }
    }

    fn read_spending<T>(
        &self,
        read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
    ) -> Result<T, LedgerError> {
        let store = self.store();
        off_runtime(|| {
            let snapshot = store.spending.unchecked_transaction()?;
            // Pin receipts first so a replay cannot hide both the receipt and its applied cost.
            snapshot.query_row(
                "SELECT EXISTS(SELECT 1 FROM settlement.receipts)",
                [],
                |_| Ok(()),
            )?;
            let value = read(&snapshot)?;
            snapshot.commit()?;
            Ok(value)
        })
    }

    // One try here, without waiting; a busy file is left to a thread of its own.
    fn write(&self, sql: &'static str, values: Vec<Value>) {
        let Some(Value::Text(call_id)) = values.first() else {
            return;
        };
        let mut store = self.store();
        let key = (call_id.clone(), sql);
        // A late report of an outside agent must not replace a larger one that still waits.
        let is_older = sql == AGENT_COST
            && matches!(
                (store.pending.get(&key).and_then(|held| held.last()), values.last()),
                (Some(Value::Integer(held)), Some(Value::Integer(cost))) if held > cost
            );
        if !is_older {
            store.pending.insert(key, values);
        }
        let Err(error) = store.flush(Duration::ZERO) else {
            return;
        };

        tracing::warn!(%error, "budget write kept for later");
        self.retry(&mut store);
    }

    fn retry(&self, store: &mut Store) {
        if !store.is_retrying {
            let weak = Arc::downgrade(&self.store);
            store.is_retrying = thread::Builder::new()
                .name("budget".to_owned())
                .spawn(move || retry_writes(weak))
                .is_ok();
        }
    }

    fn receipt(
        &self,
        call_id: &str,
        kind: &'static str,
        job: Option<&str>,
        cost: Option<i64>,
        units: Option<i64>,
    ) -> Result<(), LedgerError> {
        let mut store = self.store();
        store.pending_receipts.insert(
            (call_id.to_owned(), kind),
            (job.map(str::to_owned), cost, units),
        );
        if store.flush_receipts().is_err() {
            self.retry(&mut store);
        }
        if store
            .pending_receipts
            .contains_key(&(call_id.to_owned(), kind))
        {
            return Err(LedgerError::Receipt);
        }
        Ok(())
    }

    /// Writes what a busy file held back. It blocks; the app calls it when it quits.
    pub fn flush(&self) -> Result<(), LedgerError> {
        // Costs reach the disk first, whether or not the limits file is free.
        let _ = self.store().flush_receipts();
        let mut store = self.store_to_write(Instant::now())?;
        store.flush_receipts()?;
        store.replay(BUSY_TIMEOUT)?;
        Ok(store.flush(BUSY_TIMEOUT)?)
    }

    /// What an outside agent says one task cost so far. The largest report counts, as reports can
    /// land out of order. No limit stops it, because the app cannot, but it counts towards all of
    /// them.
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

    /// Reserves once no sound is being made and no price is being asked for, and a step of an agent
    /// once no other one is out. Dropping the future stops the wait, and a price that does not come
    /// ends it with `UnconfirmedPayment`.
    pub async fn after_sounds<T>(
        &self,
        mut reserve: impl FnMut() -> Result<T, LedgerError>,
    ) -> Result<T, LedgerError> {
        let started = Instant::now();
        loop {
            match reserve() {
                Err(LedgerError::UnsettledStep) => self.step_settled(started).await?,
                Err(error) if error.is_price_pending() => self.sounds_priced().await,
                reserved => return reserved,
            }
        }
    }

    /// Returns also when a sound will get no price: the next reservation then says so.
    pub(crate) async fn sounds_priced(&self) {
        while matches!(self.check_payments(), Err(error) if error.is_price_pending()) {
            sleep(PRICE_POLL).await;
        }
    }

    /// Waits for the price of the step that is out, also of one the person stopped.
    pub(crate) async fn step_settled(&self, since: Instant) -> Result<(), LedgerError> {
        while matches!(self.check_step_payment(), Err(LedgerError::UnsettledStep)) {
            if since.elapsed() >= STEP_WAIT {
                return Err(LedgerError::UnsettledStep);
            }
            sleep(PRICE_POLL).await;
        }
        Ok(())
    }

    fn check_step_payment(&self) -> Result<(), LedgerError> {
        let mut store = self.store();
        store.replay(Duration::ZERO)?;
        self.check_unanswered(&store)?;
        check_steps(&store.connection)
    }

    fn check_payments(&self) -> Result<(), LedgerError> {
        let mut store = self.store();
        store.replay(Duration::ZERO)?;
        self.check_unanswered(&store)?;
        check_sounds(&store.connection, None)
    }

    fn check_unanswered(&self, store: &Store) -> Result<(), LedgerError> {
        off_runtime(|| self.scan_unanswered(store))
    }

    fn scan_unanswered(&self, store: &Store) -> Result<(), LedgerError> {
        let _scan = self.scan_lock(LedgerError::UnconfirmedPayment)?;
        self.release_unsent(store)?;
        let mut query = store.receipts.prepare("SELECT call_id FROM submitted")?;
        for call_id in query.query_map([], |row| row.get::<_, String>(0))? {
            let call_id = call_id?;
            if let Some(_claim) = self.try_claim(&call_id).map_err(|_| LedgerError::Receipt)? {
                let unanswered = store
                    .connection
                    .query_row(
                        "SELECT cost IS NULL FROM calls WHERE call_id = ?1",
                        [&call_id],
                        |row| row.get::<_, bool>(0),
                    )
                    .optional()?;
                if unanswered != Some(false) {
                    let asker = self.claim_price(&call_id);
                    return Err(match asker.map_err(|_| LedgerError::Receipt)? {
                        Some(_) => LedgerError::UnconfirmedPayment,
                        None => LedgerError::PaymentLookup,
                    });
                }
                store.receipts.execute(CLEAR_PENDING, [&call_id])?;
            }
        }
        Ok(())
    }

    // A held call whose lock is free was dropped before its request left: nothing was charged.
    fn release_unsent(&self, store: &Store) -> Result<(), LedgerError> {
        let mut query = store.receipts.prepare("SELECT call_id FROM unsent")?;
        for call_id in query.query_map([], |row| row.get::<_, String>(0))? {
            let call_id = call_id?;
            if let Some(_claim) = self.try_claim(&call_id).map_err(|_| LedgerError::Receipt)? {
                store.connection.execute(RELEASE_UNSENT, [&call_id])?;
                store.receipts.execute(CLEAR_PENDING, [&call_id])?;
                store.receipts.execute(CLEAR_UNSENT, [&call_id])?;
            }
        }
        Ok(())
    }

    pub fn unanswered_payment(&self) -> Result<Option<(String, i64)>, LedgerError> {
        let mut store = self.store();
        store.flush_receipts()?;
        off_runtime(|| {
            let _scan = self.scan_lock(LedgerError::PaymentLookup)?;
            self.release_unsent(&store)?;
            let mut query = store.receipts.prepare("SELECT call_id FROM submitted")?;
            for call_id in query.query_map([], |row| row.get::<_, String>(0))? {
                let call_id = call_id?;
                if let Some(_claim) = self.try_claim(&call_id).map_err(|_| LedgerError::Receipt)?
                    && let Some(estimate) = Self::unanswered_estimate(&store, &call_id)?
                {
                    return Ok(Some((call_id, estimate)));
                }
            }
            Ok(None)
        })
    }

    fn unanswered_estimate(store: &Store, call_id: &str) -> Result<Option<i64>, LedgerError> {
        Ok(store
            .connection
            .query_row(
                "SELECT estimate FROM calls WHERE call_id = ?1 AND cost IS NULL AND job IS NULL",
                [call_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub async fn recover_payment(
        &self,
        client: &crate::openrouter::Client,
        call_id: &str,
    ) -> Result<(), LedgerError> {
        // Before the locks: a busy file must not hold back other purchases.
        self.flush()?;
        // The extra claim distinguishes a payment lookup from an active request.
        let _lookup = off_runtime(|| self.lookup_locks())?;
        let _claim = self.payment_claim(call_id)?;
        if Self::unanswered_estimate(&self.store(), call_id)?.is_none() {
            return Ok(());
        }
        let generation_id: Option<String> = {
            let store = self.store();
            off_runtime(|| {
                store.receipts.query_row(
                    "SELECT generation_id FROM generations WHERE call_id = ?1",
                    [call_id],
                    |row| row.get(0),
                )
            })
            .optional()?
        };
        if let Some(cost) = client.generation_cost(generation_id.as_deref()).await {
            self.receipt(
                call_id,
                "cost",
                None,
                Some(cost.clamp(0, MAX_CALL_MICRO_DOLLARS)),
                None,
            )?;
        }
        Ok(())
    }

    /// Waits until a price that was asked for after its call has come, or was given up.
    pub async fn price_asked(&self) {
        self.price_asked.notified().await;
    }

    pub fn count_unanswered_at_estimate(&self, call_id: &str) -> Result<(), LedgerError> {
        // Before the locks: a busy file must not hold back other purchases.
        self.flush()?;
        let scan = off_runtime(|| self.scan_lock(LedgerError::PaymentLookup))?;
        let claim = self.payment_claim(call_id)?;
        let estimate = Self::unanswered_estimate(&self.store(), call_id)?;
        if let Some(estimate) = estimate {
            // On disk before the cost, or not at all: the receipt has a file of its own, which
            // takes it while this one is busy, and the estimate would then read as a price.
            let store = self.store_to_write(Instant::now())?;
            off_runtime(|| store.connection.execute(UNCONFIRMED, [call_id]))?;
            drop(store);
            self.receipt(call_id, "cost", None, Some(estimate), None)?;
        }
        drop((scan, claim));
        self.flush()
    }

    fn payment_claim(&self, call_id: &str) -> Result<File, LedgerError> {
        self.try_claim(call_id)
            .map_err(|_| LedgerError::Receipt)?
            .ok_or(LedgerError::PaymentLookup)
    }

    fn lookup_locks(&self) -> Result<(File, File), LedgerError> {
        let scan = self.scan_lock(LedgerError::PaymentLookup)?;
        let under_way = self
            .open_claim(LOOKUP_UNDER_WAY_LOCK)
            .and_then(|file| file.lock().map(|()| file))
            .map_err(|_| LedgerError::Receipt)?;

        Ok((scan, under_way))
    }

    // Held by whoever tries the call locks, so a held call lock then means an active purchase.
    // Another scan ends soon and is waited for, and `stuck` is the error when it does not; a lookup
    // waits for the provider and is not waited for here.
    fn scan_lock(&self, stuck: LedgerError) -> Result<File, LedgerError> {
        let started = Instant::now();
        loop {
            match self.try_claim(PAYMENT_LOOKUP_LOCK) {
                Ok(Some(lock)) => return Ok(lock),
                Ok(None) => {}
                Err(_) => return Err(LedgerError::Receipt),
            }
            let under_way = self
                .open_claim(LOOKUP_UNDER_WAY_LOCK)
                .map_err(|_| LedgerError::Receipt)?;
            let is_looked_up = matches!(
                under_way.try_lock_shared(),
                Err(std::fs::TryLockError::WouldBlock)
            );
            if is_looked_up {
                return Err(LedgerError::PaymentLookup);
            }
            if started.elapsed() >= SCAN_WAIT.min(self.wait) {
                return Err(stuck);
            }
            drop(under_way);
            thread::sleep(SCAN_RETRY);
        }
    }

    /// Held by whoever asks for a late price, also between two questions. `None`: it is held.
    pub(crate) fn claim_price(&self, call_id: &str) -> std::io::Result<Option<File>> {
        self.try_claim(&format!("{call_id}.price"))
    }

    // `None` when another one holds the job.
    fn claim(&self, call_id: &str) -> Option<File> {
        self.try_claim(call_id).ok().flatten()
    }

    fn open_claim(&self, call_id: &str) -> std::io::Result<File> {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.lock_file(call_id))
    }

    fn try_claim(&self, call_id: &str) -> std::io::Result<Option<File>> {
        let file = self.open_claim(call_id)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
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
        let usage = request.usage();
        let estimate = request.held_price(model).ok_or(LedgerError::NoPrice)?;
        // The question is about the listed price, also where the limits and the hold take a ceiling.
        let asked = model
            .price_of(usage)
            .ok_or(LedgerError::NoPrice)?
            .min(estimate);
        let token_prices = match usage {
            Usage::Tokens { input, .. } => model.token_ceiling(input),
            _ => None,
        };
        let charge = Charge {
            task_id: task_id.to_owned(),
            project_id: project_id.to_owned(),
            work: request.work(),
            model: model.model_id.clone(),
            estimate_micro_dollars: estimate,
        };
        let mut reservation = self.reserve_asking(charge, asked, confirmation)?;
        reservation.token_prices = token_prices;

        Ok(Reserved {
            reservation,
            request,
        })
    }

    /// The jobs that nobody is running now.
    pub fn has_video_job(&self, call_id: &str) -> Result<bool, LedgerError> {
        let mut store = self.store();
        store.replay(Duration::ZERO)?;
        Ok(store.connection.query_row(
            "SELECT job IS NOT NULL FROM calls WHERE call_id = ?1",
            [call_id],
            |row| row.get(0),
        )?)
    }

    /// The job of one call, claimed; `None` when there is none, or somebody else holds it.
    pub fn unfinished_video(&self, call_id: &str) -> Result<Option<UnfinishedVideo>, LedgerError> {
        // The id goes into the name of the lock file.
        if Ulid::from_string(call_id).is_err() {
            return Ok(None);
        }
        self.store().replay(Duration::ZERO)?;
        let claim = self.claim(call_id).or_else(|| {
            // A payment scan holds a call lock for a moment: ask again once no scan runs.
            let _scan = off_runtime(|| self.scan_lock(LedgerError::PaymentLookup));
            self.claim(call_id)
        });
        let Some(claim) = claim else {
            return Ok(None);
        };
        // Read again under the claim: the one who held it may have finished the job.
        Ok(self
            .store()
            .connection
            .query_row(
                "SELECT task_id, project_id, model, estimate, job FROM calls \
                     WHERE call_id = ?1 AND job IS NOT NULL",
                [call_id],
                |row| {
                    let model: String = row.get(2)?;
                    Ok(UnfinishedVideo {
                        task_id: row.get(0)?,
                        project_id: row.get(1)?,
                        model: model.clone(),
                        job: row.get(4)?,
                        reservation: Reservation {
                            ledger: self.clone(),
                            call_id: call_id.to_owned(),
                            model,
                            estimate_micro_dollars: row.get(3)?,
                            spared: None,
                            token_prices: None,
                            submission: None,
                            is_allowed: None,
                            catalog_fetched_at: None,
                            _claim: claim,
                        },
                    })
                },
            )
            .optional()?)
    }

    pub fn complete_video(&self, call_id: &str) -> Result<(), LedgerError> {
        self.receipt(call_id, "job", None, None, None)
    }

    /// Holds the price of `count` like calls at once: all of them or none. The limits and the
    /// confirmation threshold are checked against their sum.
    pub fn hold<R: PaidRequest>(
        &self,
        task_id: &str,
        project_id: &str,
        model: &Model,
        request: &R,
        count: u32,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Vec<Hold>, LedgerError> {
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
        let reservations = self.reserve_calls(charge, count, estimate, confirmation)?;

        Ok(reservations
            .into_iter()
            .map(|reservation| Hold(Some(reservation)))
            .collect())
    }

    pub fn reserve(
        &self,
        charge: Charge,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Reservation, LedgerError> {
        let asked = charge.estimate_micro_dollars;
        self.reserve_asking(charge, asked, confirmation)
    }

    fn reserve_asking(
        &self,
        charge: Charge,
        asked: i64,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Reservation, LedgerError> {
        let mut reservations = self.reserve_calls(charge, 1, asked, confirmation)?;

        reservations.pop().ok_or(LedgerError::NoPrice)
    }

    fn reserve_calls(
        &self,
        charge: Charge,
        count: u32,
        asked_each: i64,
        confirmation: Option<&mut Confirmation>,
    ) -> Result<Vec<Reservation>, LedgerError> {
        let each = charge
            .estimate_micro_dollars
            .clamp(0, MAX_CALL_MICRO_DOLLARS);
        let total = each.saturating_mul(i64::from(count));
        let asked = asked_each
            .clamp(0, MAX_CALL_MICRO_DOLLARS)
            .saturating_mul(i64::from(count));
        let call_ids: Vec<String> = (0..count).map(|_| Ulid::generate().to_string()).collect();
        let first = call_ids.first().ok_or(LedgerError::NoPrice)?;
        // Locked and marked before the money is held, so a quit in between leaves nothing held.
        let claims = call_ids
            .iter()
            .map(|call_id| self.claim(call_id).ok_or(LedgerError::Receipt))
            .collect::<Result<Vec<_>, _>>()?;
        let (used, spared) = self.write_limits(
            |store| {
                if !store.pending_receipts.is_empty() {
                    return Err(LedgerError::Receipt);
                }
                store.replay(Duration::ZERO)?;
                self.check_unanswered(store)?;
                let _ = store.flush(Duration::ZERO);
                for call_id in &call_ids {
                    let mark = "INSERT OR IGNORE INTO unsent (call_id) VALUES (?1)";
                    off_runtime(|| store.receipts.execute(mark, [call_id]))?;
                }
                Ok(())
            },
            |change| {
                check_sounds(&change, None)?;
                if charge.work == Work::Chat {
                    check_steps(&change)?;
                }
                check_cost_hold(&change, &charge.task_id)?;
                let (at, month): (i64, String) = change.query_row(
                    &format!("SELECT unixepoch('now'), {THIS_MONTH}"),
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                let limits = read_limits(&change)?;
                let is_unasked = confirmation.as_ref().is_some_and(|yes| {
                    yes.task_id == charge.task_id
                        && matches!(&yes.allows, Allows::WhileOff(is_still_off) if is_still_off())
                });
                let accepted_cost = is_unasked.then_some(UNASKED_COST);
                let offer = AllowanceOffer {
                    allowance_id: first.clone(),
                    scope: Scope::Task,
                    task_id: charge.task_id.clone(),
                    project_id: charge.project_id.clone(),
                    month,
                    estimate: total,
                };
                check_limits(&change, limits, offer, 0)?;
                let spared =
                    confirmation
                        .as_ref()
                        .filter(|_| is_unasked)
                        .and_then(|yes| match &yes.allows {
                            Allows::WhileOff(is_still_off) => Some(is_still_off.clone()),
                            Allows::UpTo(_) => None,
                        });
                // Made with questions off and no longer so: it asks, whatever the price.
                let is_withdrawn = !is_unasked
                    && confirmation.as_ref().is_some_and(|yes| {
                        yes.task_id == charge.task_id && matches!(yes.allows, Allows::WhileOff(_))
                    });
                let mut used = None;
                let is_dear = limits
                    .confirm_above
                    .is_some_and(|threshold| asked > threshold);
                if is_withdrawn || is_dear {
                    let covering = confirmation.filter(|yes| {
                        yes.task_id == charge.task_id
                            && match yes.allows {
                                Allows::UpTo(left) => total <= left,
                                Allows::WhileOff(_) => is_unasked,
                            }
                    });
                    let Some(yes) = covering else {
                        return Err(limits.question(charge.task_id, total));
                    };
                    used = Some(yes);
                }
                for call_id in &call_ids {
                    change.execute(
                        "INSERT INTO calls (call_id, task_id, project_id, work, model, at, estimate,
                         accepted_cost)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            call_id,
                            charge.task_id,
                            charge.project_id,
                            charge.work.name(),
                            charge.model,
                            at,
                            each,
                            accepted_cost,
                        ],
                    )?;
                }
                change.commit()?;
                Ok((used, spared))
            },
        )?;
        if let Some(Allows::UpTo(left)) = used.map(|yes| &mut yes.allows) {
            *left = match charge.work {
                Work::Chat => *left - total,
                _ => 0,
            };
        }

        Ok(call_ids
            .iter()
            .zip(claims)
            .map(|(call_id, claim)| Reservation {
                ledger: self.clone(),
                call_id: call_id.clone(),
                model: charge.model.clone(),
                estimate_micro_dollars: each,
                spared: spared.clone(),
                token_prices: None,
                submission: None,
                is_allowed: None,
                catalog_fetched_at: None,
                _claim: claim,
            })
            .collect())
    }

    pub fn limits(&self) -> Result<Limits, LedgerError> {
        Ok(read_limits(&self.store().connection)?)
    }

    /// For the settings screen only: no tool and no model reaches this. Another copy of the app
    /// may have written since the screen read `before`, so only the edited fields are written,
    /// and only over the value the person saw.
    pub fn edit_limits_chosen_by_the_person(
        &self,
        before: Limits,
        after: Limits,
    ) -> Result<(), LedgerError> {
        self.write_limits(
            |_| Ok(()),
            |change| {
                let current = read_limits(&change)?;
                let edit = |current, before, after| {
                    if before == after {
                        Ok(current)
                    } else if before == current {
                        Ok(after)
                    } else {
                        Err(LedgerError::LimitsChanged)
                    }
                };
                change.execute(
                    "UPDATE limits SET task = ?1, project = ?2, month = ?3, confirm_above = ?4",
                    params![
                        edit(current.task, before.task, after.task)?,
                        edit(current.project, before.project, after.project)?,
                        edit(current.month, before.month, after.month)?,
                        edit(
                            current.confirm_above,
                            before.confirm_above,
                            after.confirm_above
                        )?,
                    ],
                )?;
                Ok(change.commit()?)
            },
        )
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
        self.changed.notify_waiters();
        Ok(())
    }

    pub fn accept_allowance_chosen_by_the_person(
        &self,
        offer: &AllowanceOffer,
        more: i64,
    ) -> Result<(), LedgerError> {
        self.write_limits(
            |store| Ok(store.replay(Duration::ZERO)?),
            |change| {
                let limits = read_limits(&change)?;
                let checked = Limits {
                    task: (offer.scope == Scope::Task)
                        .then_some(limits.task)
                        .flatten(),
                    project: (offer.scope == Scope::Project)
                        .then_some(limits.project)
                        .flatten(),
                    month: (offer.scope == Scope::Month)
                        .then_some(limits.month)
                        .flatten(),
                    confirm_above: None,
                };
                let added = change.execute(
                    "INSERT OR IGNORE INTO used_allowances VALUES (?1)",
                    [&offer.allowance_id],
                )?;
                if added != 0
                    && strictest(
                        &change,
                        "calls",
                        checked,
                        &offer.task_id,
                        &offer.project_id,
                        &offer.month,
                    )?
                    .is_some_and(|(_, left)| left < offer.estimate)
                {
                    let key = match offer.scope {
                        Scope::Task => &offer.task_id,
                        Scope::Project => &offer.project_id,
                        Scope::Month => &offer.month,
                    };
                    change.execute(
                        "INSERT INTO allowances VALUES (?1, ?2, ?3)",
                        params![offer.scope.name(), key, more],
                    )?;
                }
                change.commit()?;
                Ok(())
            },
        )
    }

    pub fn accept_cost_chosen_by_the_person(
        &self,
        call_id: &str,
        cost: i64,
    ) -> Result<(), LedgerError> {
        let store = self.store_to_write(Instant::now())?;
        // A sum of small overruns stopped the task: one yes takes all of them, and only while
        // they add up to what the person saw.
        store.connection.execute(
            "UPDATE calls SET accepted_cost = cost
            WHERE accepted_cost = ?3 AND cost > estimate
            AND task_id = (SELECT task_id FROM calls WHERE call_id = ?1 AND accepted_cost = ?3)
            AND ?2 = (SELECT SUM(cost) FROM calls WHERE accepted_cost = ?3 AND cost > estimate
                AND task_id = (SELECT task_id FROM calls WHERE call_id = ?1))",
            params![call_id, cost, UNASKED_COST],
        )?;
        store.connection.execute(
            "UPDATE calls SET accepted_cost = ?2
            WHERE call_id = ?1 AND cost = ?2 AND accepted_cost IS NOT ?3",
            params![call_id, cost, UNASKED_COST],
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

    /// Resolves after the next write of what is spent or allowed. Take it before a read, so that
    /// a write made during the read is not missed.
    pub fn next_change(&self) -> impl Future<Output = ()> + '_ {
        self.changed.notified()
    }

    /// What the project has spent, and its limit with what the person added to it.
    pub fn project_spending(&self, project_id: &str) -> Result<(i64, Option<i64>), LedgerError> {
        let spent = self.read_spending(|spending| {
            spending.query_row(
                &format!("SELECT {SPENT} FROM spending WHERE project_id = ?1"),
                [project_id],
                |row| row.get(0),
            )
        })?;
        let store = self.store();
        let limit = read_limits(&store.connection)?.project;
        let more = allowance(&store.connection, Scope::Project, project_id)?;

        Ok((spent, limit.map(|limit| limit.saturating_add(more))))
    }

    /// What the strictest limit still allows. `None` when there is no limit.
    pub fn left(
        &self,
        task_id: &str,
        project_id: &str,
    ) -> Result<Option<(Scope, i64)>, LedgerError> {
        self.read_spending(|spending| {
            let limits = read_limits(spending)?;
            let month: String =
                spending.query_row(&format!("SELECT {THIS_MONTH}"), [], |row| row.get(0))?;
            let left = strictest(spending, "spending", limits, task_id, project_id, &month)?;
            Ok(left.map(|(scope, left)| (scope, left.max(0))))
        })
    }

    /// What one call counts for: its cost, or the estimate while no price came.
    pub fn cost_of(&self, call_id: &str) -> Result<i64, LedgerError> {
        self.read_spending(|spending| {
            spending.query_row(
                "SELECT COALESCE(cost, estimate) FROM spending WHERE call_id = ?1",
                [call_id],
                |row| row.get(0),
            )
        })
    }

    /// The price that OpenRouter gave; `None` while only an estimate is known.
    pub fn confirmed_cost_of(&self, call_id: &str) -> Result<Option<i64>, LedgerError> {
        self.read_spending(|spending| {
            spending
                .query_row(
                    "SELECT cost FROM spending
                 WHERE call_id = ?1 AND COALESCE(is_unconfirmed, 0) = 0",
                    [call_id],
                    |row| row.get(0),
                )
                .optional()
                .map(Option::flatten)
        })
    }

    pub fn estimate_of(&self, call_id: &str) -> Result<i64, LedgerError> {
        Ok(self.store().connection.query_row(
            "SELECT estimate FROM calls WHERE call_id = ?1",
            [call_id],
            |row| row.get(0),
        )?)
    }

    pub fn was_free(&self, call_id: &str) -> Result<bool, LedgerError> {
        Ok(self.store().connection.query_row(
            "SELECT refused FROM calls WHERE call_id = ?1",
            [call_id],
            |row| row.get(0),
        )?)
    }

    pub fn was_settled(&self, call_id: &str) -> Result<bool, LedgerError> {
        Ok(self.store().connection.query_row(
            "SELECT cost IS NOT NULL FROM calls WHERE call_id = ?1",
            [call_id],
            |row| row.get(0),
        )?)
    }

    pub fn spent_on_task(&self, task_id: &str) -> Result<i64, LedgerError> {
        self.read_spending(|spending| {
            spending.query_row(
                &format!("SELECT {SPENT} FROM spending WHERE task_id = ?1"),
                [task_id],
                |row| row.get(0),
            )
        })
    }

    /// `YYYY-MM` of this computer, as `totals` takes it.
    pub fn current_month(&self) -> Result<String, LedgerError> {
        Ok(self
            .store()
            .connection
            .query_row(&format!("SELECT {THIS_MONTH}"), [], |row| row.get(0))?)
    }

    pub fn spent_this_month(&self) -> Result<i64, LedgerError> {
        self.read_spending(|spending| {
            spending.query_row(
                &format!("SELECT {SPENT} FROM spending WHERE {MONTH} = {THIS_MONTH}"),
                [],
                |row| row.get(0),
            )
        })
    }

    /// The most expensive first. `month` is `YYYY-MM`; `None` is all time.
    pub fn totals(
        &self,
        grouping: Grouping,
        month: Option<&str>,
    ) -> Result<Vec<Total>, LedgerError> {
        self.read_spending(|spending| totals_of(spending, grouping, month))
    }

    pub fn budget_snapshot(
        &self,
        grouping: Grouping,
    ) -> Result<(Limits, String, Vec<Total>), LedgerError> {
        self.read_spending(|spending| {
            let limits = read_limits(spending)?;
            let month: String =
                spending.query_row(&format!("SELECT {THIS_MONTH}"), [], |row| row.get(0))?;
            let rows = totals_of(spending, grouping, Some(&month))?;
            Ok((limits, month, rows))
        })
    }
}

fn totals_of(
    spending: &Connection,
    grouping: Grouping,
    month: Option<&str>,
) -> rusqlite::Result<Vec<Total>> {
    let column = match grouping {
        Grouping::Task => "task_id",
        Grouping::Project => "project_id",
        Grouping::Model => "model",
        Grouping::Work => "work",
        Grouping::Month => MONTH,
    };
    let mut statement = spending.prepare(&format!(
        "SELECT {column}, {SPENT}, COUNT(*), \
             MAX(cost IS NULL OR COALESCE(is_unconfirmed, 0)), \
             strftime('%d.%m %H:%M', MAX(at), 'unixepoch', 'localtime') FROM spending \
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

fn allowance(connection: &Connection, scope: Scope, key: &str) -> rusqlite::Result<i64> {
    connection.query_row(
        "SELECT COALESCE(SUM(amount), 0) FROM allowances WHERE scope = ?1 AND key = ?2",
        params![scope.name(), key],
        |row| row.get(0),
    )
}

// The API names no longest clip, so the hold of a sound does not cap its price: nothing else is
// bought beside it. `sending` is the call that asks, when its own money is held already.
fn check_sounds(connection: &Connection, sending: Option<&str>) -> Result<(), LedgerError> {
    if has_unpriced(connection, Work::Sound, sending)? {
        return Err(LedgerError::UnpricedSound);
    }
    Ok(())
}

// A step can cost more than its hold: one at a time, for all projects, as they share the month.
fn check_steps(connection: &Connection) -> Result<(), LedgerError> {
    if has_unpriced(connection, Work::Chat, None)? {
        return Err(LedgerError::UnsettledStep);
    }
    Ok(())
}

fn has_unpriced(
    connection: &Connection,
    work: Work,
    except: Option<&str>,
) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM calls WHERE work = ?1 AND cost IS NULL
            AND call_id IS NOT ?2 AND at > unixepoch('now') - ?3)",
        params![work.name(), except, UNPRICED_CALL_SECONDS],
        |row| row.get(0),
    )
}

// One overrun of a call the person was asked about stops all paid calls. Those of calls made with
// questions off stop only their own task, once they add up.
fn check_cost_hold(connection: &Connection, task_id: &str) -> Result<(), LedgerError> {
    let read = |row: &Row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?));
    let increased = connection
        .query_row(
            "SELECT call_id, cost, estimate, 0 FROM calls
            WHERE (cost + ?1 - 1) / ?1 > (estimate + ?1 - 1) / ?1
            AND cost > COALESCE(accepted_cost, 0) AND accepted_cost IS NOT ?2
            ORDER BY at, call_id LIMIT 1",
            // Both are shown rounded up to cents: equal there, there is nothing to ask.
            [MICRO_DOLLARS_PER_CENT, UNASKED_COST],
            read,
        )
        .optional()?;
    let added_up = || {
        connection
            .query_row(
                "SELECT MIN(call_id), SUM(cost), SUM(estimate), COUNT(*) > 1 FROM calls
                WHERE task_id = ?1 AND accepted_cost = ?2 AND cost > estimate
                GROUP BY task_id HAVING SUM(cost - estimate) >= ?3",
                params![task_id, UNASKED_COST, UNASKED_OVERRUN_STOP],
                read,
            )
            .optional()
    };
    let increased = match increased {
        Some(one) => Some(one),
        None => added_up()?,
    };
    if let Some((call_id, cost, estimate, is_sum)) = increased {
        return Err(LedgerError::CostIncreased {
            call_id,
            cost,
            estimate,
            is_sum,
        });
    }
    Ok(())
}

impl Limits {
    fn question(&self, task_id: String, estimate: i64) -> LedgerError {
        LedgerError::NeedsConfirmation {
            task_id,
            estimate_micro_dollars: estimate,
            // Never below the price when there is no threshold to name.
            threshold_micro_dollars: self.confirm_above.unwrap_or(estimate),
        }
    }
}

/// `held` is what the sums already count for the calls that are checked.
fn check_limits(
    connection: &Connection,
    limits: Limits,
    mut offer: AllowanceOffer,
    held: i64,
) -> Result<(), LedgerError> {
    let strictest = strictest(
        connection,
        "calls",
        limits,
        &offer.task_id,
        &offer.project_id,
        &offer.month,
    )?;
    let Some((scope, left)) = strictest else {
        return Ok(());
    };
    let left = left.saturating_add(held);
    if offer.estimate <= left {
        return Ok(());
    }
    offer.scope = scope;

    Err(LedgerError::OverLimit {
        scope,
        left_micro_dollars: left.max(0),
        estimate_micro_dollars: offer.estimate,
        offer: Box::new(offer),
    })
}

fn strictest(
    connection: &Connection,
    spending_table: &str,
    limits: Limits,
    task_id: &str,
    project_id: &str,
    month: &str,
) -> rusqlite::Result<Option<(Scope, i64)>> {
    let scopes = [
        (Scope::Task, limits.task, "task_id", task_id),
        (Scope::Project, limits.project, "project_id", project_id),
        (Scope::Month, limits.month, MONTH, month),
    ];

    let mut strictest: Option<(Scope, i64)> = None;
    for (scope, limit, matching, key) in scopes {
        let Some(limit) = limit else { continue };
        let spent: i64 = connection.query_row(
            &format!("SELECT {SPENT} FROM {spending_table} WHERE {matching} = ?1"),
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
