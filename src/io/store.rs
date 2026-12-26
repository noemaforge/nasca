//! `.nasca/state.db` storage layer (SQLite WAL).
//!
//! # Conventions
//!
//! - The database lives at `<repo>/.nasca/state.db` and is opened in SQLite
//!   WAL mode with a busy timeout so concurrent MCP/CLI connections serialize
//!   writes safely.
//! - All timestamps are fixed-width ISO-8601 UTC strings
//!   (`YYYY-MM-DDTHH:MM:SSZ`). They sort lexicographically, which lets stale
//!   lease checks compare `claimed_at` directly in SQL.
//! - Lease-sensitive operations take an explicit `now_secs` (Unix epoch
//!   seconds) and `lease_ttl_secs` in their `_at` variants so tests can advance
//!   time deterministically without sleeping. The non-`_at` variants use the
//!   system clock and [`DEFAULT_LEASE_TTL_SECS`] (five minutes).
//! - Every claimed task stores the lease TTL it was claimed with in
//!   `tasks.lease_secs`; stale checks use that per-row TTL, and submission
//!   refreshes `claimed_at` using the same lease. Leases are bounded to
//!   `1..=86400` seconds.
//! - `drops` is append-only, enforced by SQLite triggers that abort `UPDATE`,
//!   `DELETE`, and `INSERT OR REPLACE` (via `PRAGMA recursive_triggers = ON`).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, TransactionBehavior, params};

/// Current schema version stored in `PRAGMA user_version`.
///
/// v3 adds per-row verification provenance (`verified_commit`,
/// `nasca_version`, `verified_at`) to `verified_fragments`. v4 adds assembly
/// metadata and emitted-output fingerprints (`spec_title`, `spec_version`,
/// `servers_json`, `emitted_outputs_json`) to `meta`. v5 adds the per-task
/// lease TTL (`lease_secs`) to `tasks`. v6 adds `captured_examples`, and what to
/// do with them (`examples_mode`) to `meta`.
pub const SCHEMA_VERSION: i32 = 6;

/// Default lease duration for claimed tasks (five minutes).
pub const DEFAULT_LEASE_TTL_SECS: i64 = 300;

/// Minimum lease duration accepted for claims and renewals (one second).
pub const MIN_LEASE_TTL_SECS: i64 = 1;

/// Maximum lease duration accepted for claims and renewals (24 hours).
pub const MAX_LEASE_TTL_SECS: i64 = 86_400;

/// Default busy timeout for concurrent SQLite writers.
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    repo_path TEXT PRIMARY KEY,
    git_commit TEXT NOT NULL,
    adapters_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    spec_title TEXT,
    spec_version TEXT,
    servers_json TEXT,
    emitted_outputs_json TEXT,
    examples_mode TEXT
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
    target_key TEXT NOT NULL,
    transport TEXT,
    discovery_source TEXT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
    claim_id TEXT,
    claimed_at TEXT,
    lease_secs INTEGER NOT NULL DEFAULT 300,
    payload_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_tasks_kind_status ON tasks (kind, status);
CREATE INDEX IF NOT EXISTS idx_tasks_status_claimed_at ON tasks (status, claimed_at);

CREATE TABLE IF NOT EXISTS verified_fragments (
    task_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    target_key TEXT NOT NULL,
    fragment_json TEXT NOT NULL,
    evidence_json TEXT NOT NULL,
    kept_element_count INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL,
    verified_commit TEXT NOT NULL DEFAULT '',
    nasca_version TEXT NOT NULL DEFAULT '',
    verified_at TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS drops (
    id INTEGER PRIMARY KEY,
    task_id TEXT NOT NULL,
    element_kind TEXT NOT NULL,
    pointer TEXT NOT NULL,
    drop_reason TEXT NOT NULL,
    citation_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drops_task_id ON drops (task_id);

CREATE TRIGGER IF NOT EXISTS drops_no_update
BEFORE UPDATE ON drops
BEGIN
    SELECT RAISE(ABORT, 'drops table is append-only');
END;

CREATE TRIGGER IF NOT EXISTS drops_no_delete
BEFORE DELETE ON drops
BEGIN
    SELECT RAISE(ABORT, 'drops table is append-only');
END;

CREATE TABLE IF NOT EXISTS probe_runs (
    id INTEGER PRIMARY KEY,
    base_url TEXT NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    summary_json TEXT
);

CREATE TABLE IF NOT EXISTS captured_examples (
    pointer TEXT NOT NULL,
    step TEXT NOT NULL,
    run INTEGER NOT NULL,
    captured_at TEXT NOT NULL,
    body_json TEXT NOT NULL,
    PRIMARY KEY (pointer, step)
);
"#;

/// Errors returned by the state store.
#[derive(Debug)]
pub enum StoreError {
    /// SQLite error.
    Sqlite(rusqlite::Error),
    /// Filesystem error while creating the workspace directory.
    Io(std::io::Error),
    /// Invalid or unsupported value encountered in the database or arguments.
    InvalidValue(String),
    /// Renewal found no tasks currently claimed under the given claim id.
    ClaimNotActive {
        /// Claim id that was not active.
        claim_id: String,
    },
    /// The database was created by a newer schema version.
    UnsupportedSchemaVersion { found: i32, supported: i32 },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(err) => write!(f, "sqlite error: {err}"),
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::InvalidValue(message) => write!(f, "invalid store value: {message}"),
            Self::ClaimNotActive { claim_id } => write!(
                f,
                "claim {claim_id:?} has no claimed tasks (invalid or expired)"
            ),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "unsupported state.db schema version {found} (supported: {supported})"
            ),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(err) => Some(err),
            Self::Io(err) => Some(err),
            Self::InvalidValue(_)
            | Self::ClaimNotActive { .. }
            | Self::UnsupportedSchemaVersion { .. } => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Result alias for state store operations.
pub type StoreResult<T> = std::result::Result<T, StoreError>;

#[cfg(test)]
thread_local! {
    /// Test-only seam: the next committed transaction on this thread fails
    /// before the SQLite commit, exercising output-snapshot compensation.
    static FAIL_NEXT_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test-only seam that makes the next transaction's commit fail on this
/// thread after its closure returns `Ok`, leaving closure writes rolled back.
#[cfg(test)]
pub(crate) fn fail_next_commit() {
    FAIL_NEXT_COMMIT.with(|flag| flag.set(true));
}

/// Task category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskKind {
    /// Phase 1.5 shared component schema task.
    Schema,
    /// Phase 2 per-operation route task.
    Route,
    /// Requeue task created by probe mismatches or hygiene findings.
    Requeue,
}

impl TaskKind {
    /// Database spelling of this kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Schema => "schema",
            Self::Route => "route",
            Self::Requeue => "requeue",
        }
    }

    /// Parse a database spelling into a [`TaskKind`].
    pub fn parse(value: &str) -> StoreResult<Self> {
        match value {
            "schema" => Ok(Self::Schema),
            "route" => Ok(Self::Route),
            "requeue" => Ok(Self::Requeue),
            other => Err(StoreError::InvalidValue(format!(
                "unknown task kind {other:?}"
            ))),
        }
    }
}

impl fmt::Display for TaskKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromSql for TaskKind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        Self::parse(text).map_err(|err| FromSqlError::Other(Box::new(err)))
    }
}

/// Task lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskStatus {
    /// Waiting to be claimed.
    Pending,
    /// Leased to a claimer under `claim_id` until the lease expires.
    Claimed,
    /// Completed by a submitted fragment.
    Done,
    /// Deliberately excluded from work.
    Excluded,
}

impl TaskStatus {
    /// Database spelling of this status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Claimed => "claimed",
            Self::Done => "done",
            Self::Excluded => "excluded",
        }
    }

    /// Parse a database spelling into a [`TaskStatus`].
    pub fn parse(value: &str) -> StoreResult<Self> {
        match value {
            "pending" => Ok(Self::Pending),
            "claimed" => Ok(Self::Claimed),
            "done" => Ok(Self::Done),
            "excluded" => Ok(Self::Excluded),
            other => Err(StoreError::InvalidValue(format!(
                "unknown task status {other:?}"
            ))),
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromSql for TaskStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        Self::parse(text).map_err(|err| FromSqlError::Other(Box::new(err)))
    }
}

/// Workspace metadata row (`meta` table).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Meta {
    /// Repository root the workspace was initialized for.
    pub repo_path: String,
    /// Git commit SHA pinned at initialization.
    pub git_commit: String,
    /// JSON array of adapter ids used for discovery.
    pub adapters_json: String,
    /// Creation timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub created_at: String,
    /// Persisted OpenAPI `info.title` override from `assemble --title`.
    pub spec_title: Option<String>,
    /// Persisted OpenAPI `info.version` override from `assemble --api-version`.
    pub spec_version: Option<String>,
    /// JSON array of OpenAPI `servers[].url` values from `assemble --server`.
    pub servers_json: Option<String>,
    /// JSON map of output directory key -> last emitted file SHA-256 hashes,
    /// used to recognize outputs Nasca previously wrote.
    pub emitted_outputs_json: Option<String>,
    /// What to do with captured responses, from `assemble --examples`.
    pub examples_mode: Option<String>,
}

/// A discovery or requeue task (`tasks` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub kind: TaskKind,
    pub target_key: String,
    pub transport: Option<String>,
    pub discovery_source: Option<String>,
    pub status: TaskStatus,
    pub claim_id: Option<String>,
    pub claimed_at: Option<String>,
    /// Lease TTL in seconds recorded for the current (or next) claim; written
    /// when the task is claimed and used for stale checks and submit renewal.
    pub lease_secs: i64,
    pub payload_json: Option<String>,
}

impl Task {
    /// Construct a new pending task with no lease or payload.
    pub fn pending(id: impl Into<String>, kind: TaskKind, target_key: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind,
            target_key: target_key.into(),
            transport: None,
            discovery_source: None,
            status: TaskStatus::Pending,
            claim_id: None,
            claimed_at: None,
            lease_secs: DEFAULT_LEASE_TTL_SECS,
            payload_json: None,
        }
    }
}

/// Result of an atomic claim operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimBatch {
    /// Unique identifier shared by all tasks claimed in this batch.
    pub claim_id: String,
    /// Tasks transitioned to `claimed`, with lease fields populated.
    pub tasks: Vec<Task>,
}

/// Result of an atomic [`Store::submit_fragment`] operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitOutcome {
    /// Task that was completed by the submission.
    pub task_id: String,
    /// Number of drop records appended in the same transaction.
    pub drops_appended: usize,
    /// Lease expiry after this submission's `claimed_at` refresh
    /// (`YYYY-MM-DDTHH:MM:SSZ`), computed with the task's persisted lease.
    pub lease_expires_at: String,
}

/// Result of an atomic [`Store::renew_claim_at`] operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRenewal {
    /// Renewed claim id.
    pub claim_id: String,
    /// Tasks still claimed under the claim id, in insertion order.
    pub task_ids: Vec<String>,
    /// Refreshed `claimed_at` timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub claimed_at: String,
    /// Lease TTL now recorded on the tasks (seconds).
    pub lease_ttl_secs: i64,
    /// Updated lease expiry (`YYYY-MM-DDTHH:MM:SSZ`).
    pub lease_expires_at: String,
}

/// A citation-gate-verified fragment (`verified_fragments` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedFragment {
    pub task_id: String,
    pub kind: String,
    pub target_key: String,
    pub fragment_json: String,
    pub evidence_json: String,
    /// Number of kept elements represented by this fragment row (for example
    /// an operation plus its verified parameters, request body, and responses).
    pub kept_element_count: usize,
    pub updated_at: String,
    /// Git commit SHA of the repository when this fragment was verified
    /// (empty for rows migrated from pre-v3 schemas).
    pub verified_commit: String,
    /// Nasca version that verified this fragment (empty for migrated rows).
    pub nasca_version: String,
    /// Fixed-width UTC timestamp when the fragment was verified (backfilled
    /// from `updated_at` for migrated rows).
    pub verified_at: String,
}

/// An append-only dropped-element audit record (`drops` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropRecord {
    pub id: Option<i64>,
    pub task_id: String,
    pub element_kind: String,
    pub pointer: String,
    pub drop_reason: String,
    pub citation_json: String,
    pub created_at: String,
}

impl DropRecord {
    /// Construct a drop record; the store assigns the `id` on append.
    pub fn new(
        task_id: impl Into<String>,
        element_kind: impl Into<String>,
        pointer: impl Into<String>,
        drop_reason: impl Into<String>,
        citation_json: impl Into<String>,
        created_at: impl Into<String>,
    ) -> Self {
        Self {
            id: None,
            task_id: task_id.into(),
            element_kind: element_kind.into(),
            pointer: pointer.into(),
            drop_reason: drop_reason.into(),
            citation_json: citation_json.into(),
            created_at: created_at.into(),
        }
    }
}

/// A live probe run (`probe_runs` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRun {
    pub id: Option<i64>,
    pub base_url: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub summary_json: Option<String>,
}

/// The body of a response, as a probe got it (`captured_examples` table). Only
/// the latest for each response and step is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedExample {
    /// The response in the contract.
    pub pointer: String,
    /// The name of the step in the probe plan.
    pub step: String,
    /// The probe run.
    pub run: i64,
    /// When the run ended.
    pub captured_at: String,
    /// The body.
    pub body_json: String,
}

/// Return the current Unix time in seconds.
pub fn unix_now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(err) => -i64::try_from(err.duration().as_secs()).unwrap_or(i64::MAX),
    }
}

/// Effective anchor for a lease refresh: never earlier than the stored
/// `claimed_at`, so a backwards clock cannot shorten a lease.
fn lease_anchor(now_secs: i64, claimed_at: Option<&str>) -> i64 {
    claimed_at
        .and_then(parse_timestamp)
        .map_or(now_secs, |claimed| now_secs.max(claimed))
}

/// Format Unix epoch seconds as a fixed-width ISO-8601 UTC timestamp
/// (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_timestamp(unix_secs: i64) -> String {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parse a fixed-width ISO-8601 UTC timestamp
/// (`YYYY-MM-DDTHH:MM:SSZ`) into Unix epoch seconds.
pub fn parse_timestamp(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return None;
    }
    let field = |range: std::ops::Range<usize>| value.get(range)?.parse::<i64>().ok();
    let year = field(0..4)?;
    let month = field(5..7)?;
    let day = field(8..10)?;
    let hour = field(11..13)?;
    let minute = field(14..16)?;
    let second = field(17..19)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(
        days.saturating_mul(86_400)
            .saturating_add(hour * 3_600)
            .saturating_add(minute * 60)
            .saturating_add(second),
    )
}

/// Add `delta_secs` to a fixed-width ISO-8601 UTC timestamp, returning a
/// formatted timestamp (`YYYY-MM-DDTHH:MM:SSZ`) or `None` if unparseable.
pub fn timestamp_plus_secs(timestamp: &str, delta_secs: i64) -> Option<String> {
    parse_timestamp(timestamp).map(|secs| format_timestamp(secs.saturating_add(delta_secs)))
}

/// Days since the Unix epoch for a proleptic Gregorian civil date
/// (Howard Hinnant's civil-from-days inverse).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// SQLite-backed workspace state store.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    path: PathBuf,
}

impl Store {
    /// Open (or initialize) the state database at `path`.
    ///
    /// Parent directories are created automatically, the database is switched
    /// to WAL mode, pragmas are applied, and the schema is migrated up to
    /// [`SCHEMA_VERSION`].
    pub fn open(path: impl AsRef<Path>) -> StoreResult<Self> {
        let path = path.as_ref();
        let is_memory = path == Path::new(":memory:");
        if !is_memory
            && let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut conn = Connection::open(path)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !is_memory && !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::InvalidValue(format!(
                "expected SQLite WAL journal mode, got {journal_mode:?}"
            )));
        }
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA recursive_triggers = ON;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;",
        )?;

        Self::init_schema(&mut conn)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Alias for [`Store::open`], emphasizing first-time workspace setup.
    pub fn init(path: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open(path)
    }

    /// Open (or initialize) `<repo_root>/.nasca/state.db`.
    pub fn open_workspace(repo_root: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open(repo_root.as_ref().join(".nasca").join("state.db"))
    }

    /// Path to the opened database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Current schema version from `PRAGMA user_version`.
    pub fn schema_version(&self) -> StoreResult<i32> {
        let version = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        Ok(version)
    }

    fn init_schema(conn: &mut Connection) -> StoreResult<()> {
        let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::UnsupportedSchemaVersion {
                found: version,
                supported: SCHEMA_VERSION,
            });
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA_SQL)?;
        // Version 1 -> 2 migration: track kept elements per fragment row.
        if !column_exists(&tx, "verified_fragments", "kept_element_count")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN kept_element_count INTEGER NOT NULL DEFAULT 1;",
            )?;
        }
        // Version 2 -> 3 migration: verification provenance per fragment row.
        // Existing rows are preserved; unknown provenance stays empty and the
        // verification timestamp backfills from `updated_at`.
        if !column_exists(&tx, "verified_fragments", "verified_commit")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN verified_commit TEXT NOT NULL DEFAULT '';",
            )?;
        }
        if !column_exists(&tx, "verified_fragments", "nasca_version")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN nasca_version TEXT NOT NULL DEFAULT '';",
            )?;
        }
        if !column_exists(&tx, "verified_fragments", "verified_at")? {
            tx.execute_batch(
                "ALTER TABLE verified_fragments
                 ADD COLUMN verified_at TEXT NOT NULL DEFAULT '';",
            )?;
        }
        tx.execute(
            "UPDATE verified_fragments
             SET verified_at = updated_at
             WHERE verified_at = ''",
            [],
        )?;
        // Version 3 -> 4 migration: persisted assembly metadata and emitted
        // output fingerprints on the workspace metadata row. Existing rows
        // keep NULL (no override, no recorded outputs).
        for column in [
            "spec_title",
            "spec_version",
            "servers_json",
            "emitted_outputs_json",
        ] {
            if !column_exists(&tx, "meta", column)? {
                tx.execute_batch(&format!("ALTER TABLE meta ADD COLUMN {column} TEXT;"))?;
            }
        }
        // Version 4 -> 5 migration: per-task lease TTL. Existing rows keep
        // their status/lease fields and default to the five-minute lease.
        if !column_exists(&tx, "tasks", "lease_secs")? {
            tx.execute_batch(&format!(
                "ALTER TABLE tasks
                 ADD COLUMN lease_secs INTEGER NOT NULL DEFAULT {DEFAULT_LEASE_TTL_SECS};"
            ))?;
        }
        // Version 5 -> 6 migration: captured responses. The table is new, so only
        // the metadata column has to be added.
        if !column_exists(&tx, "meta", "examples_mode")? {
            tx.execute_batch("ALTER TABLE meta ADD COLUMN examples_mode TEXT;")?;
        }
        if version != SCHEMA_VERSION {
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Write the single workspace metadata row, replacing any previous row.
    pub fn set_meta(&mut self, meta: &Meta) -> StoreResult<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        set_meta_on(&tx, meta)?;
        tx.commit()?;
        Ok(())
    }

    /// Read the workspace metadata row, if initialized.
    pub fn get_meta(&self) -> StoreResult<Option<Meta>> {
        read_meta_on(&self.conn)
    }

    /// Insert a task or update its discovery fields if the id already exists.
    ///
    /// Upserts preserve `status`, `claim_id`, and `claimed_at`, so re-running
    /// discovery never loses claimed or completed work. The supplied status is
    /// used only when the task is first inserted.
    pub fn enqueue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_task_on(&self.conn, task)
    }

    /// Insert or update a requeue task, reopening terminal rows.
    ///
    /// See [`StoreTx::enqueue_requeue_task`]: `done`/`excluded` rows become
    /// `pending` with their lease cleared; pending/claimed rows keep status
    /// and lease while their payload/discovery fields are updated.
    pub fn enqueue_requeue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_requeue_task_on(&self.conn, task)
    }

    /// Set a task's lifecycle status and clear any lease/claim metadata.
    ///
    /// Used by discover's schema reachability parking/re-enable transitions
    /// (`pending` <-> `excluded`); callers choose which existing statuses to
    /// transition.
    pub fn set_task_status(&mut self, task_id: &str, status: TaskStatus) -> StoreResult<bool> {
        set_task_status_on(&self.conn, task_id, status)
    }

    /// Fetch a task by id.
    pub fn get_task(&self, task_id: &str) -> StoreResult<Option<Task>> {
        let task = self
            .conn
            .query_row(
                "SELECT id, kind, target_key, transport, discovery_source, status,
                        claim_id, claimed_at, lease_secs, payload_json
                 FROM tasks WHERE id = ?1",
                params![task_id],
                task_from_row,
            )
            .optional()?;
        Ok(task)
    }

    /// List tasks in insertion order, optionally filtered by kind and status.
    pub fn list_tasks(
        &self,
        kind: Option<TaskKind>,
        status: Option<TaskStatus>,
    ) -> StoreResult<Vec<Task>> {
        list_tasks_on(&self.conn, kind, status)
    }

    /// Total number of tasks.
    pub fn count_tasks(&self) -> StoreResult<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative task count".to_owned()))
    }

    /// Atomically claim the next pending or stale-claimed tasks using the
    /// default five-minute lease and the system clock.
    pub fn claim_batch(&mut self, kind: Option<TaskKind>, limit: usize) -> StoreResult<ClaimBatch> {
        self.claim_batch_at(kind, limit, DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Atomically claim the next pending or stale-claimed tasks.
    ///
    /// A claimed task is stale when its own persisted lease has elapsed:
    /// `claimed_at <= now_secs - lease_secs` (rows with no `claimed_at` are
    /// stale immediately). Newly claimed tasks record `lease_ttl_secs` as
    /// their lease for later stale checks, submit refreshes, and renewals.
    /// The whole select-and-update runs inside an `IMMEDIATE` transaction so
    /// concurrent claimers cannot receive the same task.
    pub fn claim_batch_at(
        &mut self,
        kind: Option<TaskKind>,
        limit: usize,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> StoreResult<ClaimBatch> {
        validate_lease_ttl(lease_ttl_secs)?;
        if limit == 0 {
            return Err(StoreError::InvalidValue(
                "claim batch limit must be > 0".to_owned(),
            ));
        }
        let claim_id = generate_claim_id(now_secs);
        let claimed_at = format_timestamp(now_secs);
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut tasks = {
            let mut stmt = tx.prepare(
                "SELECT id, kind, target_key, transport, discovery_source, status,
                        claim_id, claimed_at, lease_secs, payload_json
                 FROM tasks
                 WHERE (
                     status = 'pending'
                     OR (
                         status = 'claimed'
                         AND (
                             claimed_at IS NULL
                             OR claimed_at <= strftime(
                                 '%Y-%m-%dT%H:%M:%SZ', ?1 - lease_secs, 'unixepoch'
                             )
                         )
                     )
                 )
                   AND (?2 IS NULL OR kind = ?2)
                 ORDER BY rowid
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(
                params![now_secs, kind.map(TaskKind::as_str), limit_i64],
                task_from_row,
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        for task in &mut tasks {
            tx.execute(
                "UPDATE tasks
                 SET status = 'claimed', claim_id = ?1, claimed_at = ?2, lease_secs = ?3
                 WHERE id = ?4",
                params![claim_id, claimed_at, lease_ttl_secs, task.id],
            )?;
            task.status = TaskStatus::Claimed;
            task.claim_id = Some(claim_id.clone());
            task.claimed_at = Some(claimed_at.clone());
            task.lease_secs = lease_ttl_secs;
        }
        tx.commit()?;

        Ok(ClaimBatch { claim_id, tasks })
    }

    /// Reset stale claims to `pending` using each task's persisted lease and
    /// the system clock.
    pub fn reclaim_stale_claims(&mut self) -> StoreResult<usize> {
        self.reclaim_stale_claims_at(DEFAULT_LEASE_TTL_SECS, unix_now())
    }

    /// Reset stale claims to `pending`, clearing their lease fields.
    ///
    /// Staleness uses each claimed task's persisted `lease_secs` (the TTL it
    /// was claimed or last renewed with), not the caller's `lease_ttl_secs`,
    /// which is validated for API compatibility and bounds-checking. Returns
    /// the number of reclaimed tasks.
    pub fn reclaim_stale_claims_at(
        &mut self,
        lease_ttl_secs: i64,
        now_secs: i64,
    ) -> StoreResult<usize> {
        validate_lease_ttl(lease_ttl_secs)?;
        let changed = self.conn.execute(
            "UPDATE tasks
             SET status = 'pending', claim_id = NULL, claimed_at = NULL,
                 lease_secs = ?2
             WHERE status = 'claimed'
               AND (
                   claimed_at IS NULL
                   OR claimed_at <= strftime(
                       '%Y-%m-%dT%H:%M:%SZ', ?1 - lease_secs, 'unixepoch'
                   )
               )",
            params![now_secs, DEFAULT_LEASE_TTL_SECS],
        )?;
        Ok(changed)
    }

    /// Mark a task `done` only if it is still claimed under `claim_id`.
    ///
    /// All completion paths require the lease `claim_id`; stale or wrong
    /// claims return `Ok(false)` and leave the task untouched.
    pub fn mark_done_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.conn, task_id, TaskStatus::Done, claim_id)
    }

    /// Mark a task `excluded` only if it is still claimed under `claim_id`.
    ///
    /// Stale or wrong claims return `Ok(false)` and leave the task untouched.
    pub fn mark_excluded_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.conn, task_id, TaskStatus::Excluded, claim_id)
    }

    /// Release every task currently claimed under `claim_id` back to
    /// `pending`, clearing its lease fields.
    ///
    /// Returns the number of tasks released. Tasks already finished under
    /// another status, or claimed under a different `claim_id`, are untouched.
    pub fn release_claim(&mut self, claim_id: &str) -> StoreResult<usize> {
        let changed = self.conn.execute(
            "UPDATE tasks
             SET status = 'pending', claim_id = NULL, claimed_at = NULL,
                 lease_secs = ?2
             WHERE claim_id = ?1 AND status = 'claimed'",
            params![claim_id, DEFAULT_LEASE_TTL_SECS],
        )?;
        Ok(changed)
    }

    /// Renew every task currently claimed under `claim_id` using the system
    /// clock, keeping each task's existing lease TTL.
    pub fn renew_claim(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
    ) -> StoreResult<ClaimRenewal> {
        self.renew_claim_at(claim_id, lease_ttl_secs, unix_now())
    }

    /// Refresh `claimed_at` to `now_secs` for every task still `claimed`
    /// under `claim_id` (optionally replacing their lease TTL with
    /// `lease_ttl_secs`), returning the refreshed task ids and lease expiry.
    ///
    /// Returns [`StoreError::ClaimNotActive`] when no task is still claimed
    /// under the claim id or the lease has already expired (`claimed_at +
    /// lease_secs <= now_secs`): unknown, completed, released, expired, or
    /// already reclaimed claims cannot be renewed.
    pub fn renew_claim_at(
        &mut self,
        claim_id: &str,
        lease_ttl_secs: Option<i64>,
        now_secs: i64,
    ) -> StoreResult<ClaimRenewal> {
        if let Some(ttl) = lease_ttl_secs {
            validate_lease_ttl(ttl)?;
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let rows: Vec<(String, i64, Option<String>)> = {
            let mut stmt = tx.prepare(
                "SELECT id, lease_secs, claimed_at FROM tasks
                 WHERE claim_id = ?1 AND status = 'claimed'
                 ORDER BY rowid",
            )?;
            let rows = stmt.query_map(params![claim_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let expired = rows.is_empty()
            || rows.iter().any(|(_, lease_secs, claimed_at)| {
                claimed_at
                    .as_deref()
                    .and_then(parse_timestamp)
                    .is_none_or(|claimed| claimed.saturating_add(*lease_secs) <= now_secs)
            });
        if expired {
            return Err(StoreError::ClaimNotActive {
                claim_id: claim_id.to_owned(),
            });
        }
        let latest_claimed = rows
            .iter()
            .filter_map(|(_, _, claimed_at)| claimed_at.as_deref().and_then(parse_timestamp))
            .max()
            .unwrap_or(now_secs);
        let anchor = now_secs.max(latest_claimed);
        let claimed_at = format_timestamp(anchor);
        let effective_lease = lease_ttl_secs.unwrap_or(rows[0].1);
        if let Some(ttl) = lease_ttl_secs {
            tx.execute(
                "UPDATE tasks
                 SET claimed_at = ?1, lease_secs = ?2
                 WHERE claim_id = ?3 AND status = 'claimed'",
                params![claimed_at, ttl, claim_id],
            )?;
        } else {
            tx.execute(
                "UPDATE tasks
                 SET claimed_at = ?1
                 WHERE claim_id = ?2 AND status = 'claimed'",
                params![claimed_at, claim_id],
            )?;
        }
        tx.commit()?;
        Ok(ClaimRenewal {
            claim_id: claim_id.to_owned(),
            task_ids: rows.into_iter().map(|(id, _, _)| id).collect(),
            claimed_at,
            lease_ttl_secs: effective_lease,
            lease_expires_at: format_timestamp(anchor.saturating_add(effective_lease)),
        })
    }

    /// Insert or replace the verified fragment for a task.
    pub fn upsert_verified_fragment(&mut self, fragment: &VerifiedFragment) -> StoreResult<()> {
        upsert_fragment_on(&self.conn, fragment)
    }

    /// Fetch the verified fragment stored for a task.
    pub fn get_verified_fragment(&self, task_id: &str) -> StoreResult<Option<VerifiedFragment>> {
        let fragment = self
            .conn
            .query_row(
                "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                        kept_element_count, updated_at, verified_commit, nasca_version,
                        verified_at
                 FROM verified_fragments WHERE task_id = ?1",
                params![task_id],
                fragment_from_row,
            )
            .optional()?;
        Ok(fragment)
    }

    /// Remove the verified fragment stored for a task, returning whether a
    /// row was deleted.
    ///
    /// Used by `nasca refresh` when a route or schema disappeared from the
    /// source: the retired elements are first appended to the append-only
    /// `drops` audit trail with reason `removed_since`, then the fragment row
    /// is removed so it can no longer reach the assembled spec.
    pub fn delete_verified_fragment(&mut self, task_id: &str) -> StoreResult<bool> {
        let changed = self.conn.execute(
            "DELETE FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )?;
        Ok(changed > 0)
    }

    /// List all verified fragments ordered by task id.
    pub fn list_verified_fragments(&self) -> StoreResult<Vec<VerifiedFragment>> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                    kept_element_count, updated_at, verified_commit, nasca_version,
                    verified_at
             FROM verified_fragments ORDER BY task_id",
        )?;
        let rows = stmt.query_map([], fragment_from_row)?;
        let fragments = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(fragments)
    }

    /// Number of `verified_fragments` rows (tasks with a kept fragment).
    ///
    /// This counts fragment rows, not kept elements. For `proposed == kept +
    /// dropped` accounting use [`Store::count_kept_elements`].
    pub fn count_verified_fragments(&self) -> StoreResult<usize> {
        self.scalar_count("SELECT COUNT(*) FROM verified_fragments", [])
    }

    /// Number of verified fragment rows for one task (0 or 1).
    pub fn count_verified_fragments_for_task(&self, task_id: &str) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COUNT(*) FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )
    }

    /// Sum of `kept_element_count` across all verified fragments.
    ///
    /// Together with [`Store::count_drops`] this supports the citation-gate
    /// conservation check `proposed == kept + dropped`.
    pub fn count_kept_elements(&self) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COALESCE(SUM(kept_element_count), 0) FROM verified_fragments",
            [],
        )
    }

    /// Sum of `kept_element_count` for one task (0 when no fragment is stored).
    pub fn count_kept_elements_for_task(&self, task_id: &str) -> StoreResult<usize> {
        self.scalar_count(
            "SELECT COALESCE(SUM(kept_element_count), 0)
             FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )
    }

    fn scalar_count(&self, sql: &str, params: impl rusqlite::Params) -> StoreResult<usize> {
        let count: i64 = self.conn.query_row(sql, params, |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative row count".to_owned()))
    }

    /// Append a drop record and return its assigned id.
    ///
    /// The `drops` table rejects updates, deletes, and `INSERT OR REPLACE`
    /// via triggers (with `PRAGMA recursive_triggers = ON`).
    pub fn append_drop(&mut self, drop: &DropRecord) -> StoreResult<i64> {
        append_drop_on(&self.conn, drop)
    }

    /// List all drop records in insertion order.
    pub fn list_drops(&self) -> StoreResult<Vec<DropRecord>> {
        self.query_drops(
            "SELECT id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
             FROM drops ORDER BY id",
            [],
        )
    }

    /// List drop records for one task in insertion order.
    pub fn list_drops_for_task(&self, task_id: &str) -> StoreResult<Vec<DropRecord>> {
        self.query_drops(
            "SELECT id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
             FROM drops WHERE task_id = ?1 ORDER BY id",
            params![task_id],
        )
    }

    fn query_drops(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> StoreResult<Vec<DropRecord>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| {
            Ok(DropRecord {
                id: Some(row.get(0)?),
                task_id: row.get(1)?,
                element_kind: row.get(2)?,
                pointer: row.get(3)?,
                drop_reason: row.get(4)?,
                citation_json: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;
        let drops = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(drops)
    }

    /// Total number of dropped elements.
    pub fn count_drops(&self) -> StoreResult<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM drops", [], |row| row.get(0))?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative drop count".to_owned()))
    }

    /// Number of dropped elements for one task.
    pub fn count_drops_for_task(&self, task_id: &str) -> StoreResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM drops WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidValue("negative drop count".to_owned()))
    }

    /// Insert a probe run and return its assigned id.
    ///
    /// If `run.id` is `Some`, that id is inserted explicitly; otherwise SQLite
    /// assigns the next rowid.
    pub fn insert_probe_run(&mut self, run: &ProbeRun) -> StoreResult<i64> {
        insert_probe_run_on(&self.conn, run)
    }

    /// Update an existing probe run, typically when it finishes.
    pub fn update_probe_run(&mut self, run: &ProbeRun) -> StoreResult<bool> {
        update_probe_run_on(&self.conn, run)
    }

    /// Mark a probe run finished with its completion timestamp and summary.
    pub fn finish_probe_run(
        &mut self,
        id: i64,
        finished_at: &str,
        summary_json: Option<&str>,
    ) -> StoreResult<bool> {
        finish_probe_run_on(&self.conn, id, finished_at, summary_json)
    }

    /// Fetch a probe run by id.
    pub fn get_probe_run(&self, id: i64) -> StoreResult<Option<ProbeRun>> {
        let run = self
            .conn
            .query_row(
                "SELECT id, base_url, started_at, finished_at, summary_json
                 FROM probe_runs WHERE id = ?1",
                params![id],
                probe_run_from_row,
            )
            .optional()?;
        Ok(run)
    }

    /// List all probe runs in insertion order.
    pub fn list_probe_runs(&self) -> StoreResult<Vec<ProbeRun>> {
        list_probe_runs_on(&self.conn)
    }

    /// The captured responses, by pointer and step.
    pub fn list_captured_examples(&self) -> StoreResult<Vec<CapturedExample>> {
        list_captured_examples_on(&self.conn)
    }

    /// Clear what was deleted from the files as well. The free space of a store
    /// that Nasca 0.7.0 or earlier wrote to can hold it, so the store is built
    /// anew, and then the write-ahead log is emptied. Fails when another
    /// connection prevents either. The log goes when the last connection closes,
    /// but nothing makes up for a store that was not built anew.
    pub fn clear_deleted(&self) -> StoreResult<()> {
        let rebuilt = self.conn.execute_batch("VACUUM");
        let busy: bool = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        rebuilt?;
        if busy {
            return Err(StoreError::InvalidValue(
                "another connection uses the write-ahead log".to_owned(),
            ));
        }
        Ok(())
    }

    /// Run `f` inside an `IMMEDIATE` SQLite transaction.
    ///
    /// The closure receives a transaction-scoped [`StoreTx`] exposing the
    /// mutating store operations. Returning `Ok` commits all changes; returning
    /// `Err` rolls back every statement executed by the closure.
    pub fn with_transaction<T>(
        &mut self,
        f: impl FnOnce(&mut StoreTx<'_>) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut store_tx = StoreTx { tx };
        match f(&mut store_tx) {
            Ok(value) => {
                let StoreTx { tx } = store_tx;
                #[cfg(test)]
                if FAIL_NEXT_COMMIT.with(|flag| flag.replace(false)) {
                    let _ = tx.rollback();
                    return Err(StoreError::InvalidValue(
                        "injected commit failure".to_owned(),
                    ));
                }
                tx.commit()?;
                Ok(value)
            }
            Err(err) => {
                let StoreTx { tx } = store_tx;
                let _ = tx.rollback();
                Err(err)
            }
        }
    }

    /// Atomically store a verified fragment, append its drops, and mark the
    /// claimed task `done` using the system clock.
    ///
    /// All three steps commit together or roll back together. If `task_id` is
    /// not currently claimed under `claim_id`, returns
    /// [`StoreError::InvalidValue`] and persists nothing.
    pub fn submit_fragment(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
    ) -> StoreResult<SubmitOutcome> {
        self.submit_fragment_at(fragment, drops, task_id, claim_id, unix_now())
    }

    /// [`Store::submit_fragment`] with an explicit clock (`now_secs`) for
    /// deterministic lease-refresh tests.
    ///
    /// Refreshes `claimed_at` to `now_secs` for rows still claimed under
    /// `claim_id` (the completed task itself is now `done`, so this refreshes
    /// any co-claimed batch siblings). The returned `lease_expires_at` is
    /// computed with the completed task's persisted lease TTL.
    pub fn submit_fragment_at(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
        now_secs: i64,
    ) -> StoreResult<SubmitOutcome> {
        if fragment.task_id != task_id {
            return Err(StoreError::InvalidValue(format!(
                "fragment task_id {:?} does not match task {task_id:?}",
                fragment.task_id
            )));
        }
        self.with_transaction(|tx| {
            let task = tx
                .get_task(task_id)?
                .filter(|task| {
                    task.status == TaskStatus::Claimed && task.claim_id.as_deref() == Some(claim_id)
                })
                .ok_or_else(|| {
                    StoreError::InvalidValue(format!(
                        "task {task_id:?} is not claimed by {claim_id:?}"
                    ))
                })?;
            let anchor = lease_anchor(now_secs, task.claimed_at.as_deref());
            let lease_expires_at = format_timestamp(anchor.saturating_add(task.lease_secs));
            tx.upsert_verified_fragment(fragment)?;
            for drop in drops {
                tx.append_drop(drop)?;
            }
            if !tx.mark_done_for_claim(task_id, claim_id)? {
                return Err(StoreError::InvalidValue(format!(
                    "task {task_id:?} is not claimed by {claim_id:?}"
                )));
            }
            tx.refresh_claim_lease(claim_id, anchor)?;
            Ok(SubmitOutcome {
                task_id: task_id.to_owned(),
                drops_appended: drops.len(),
                lease_expires_at,
            })
        })
    }

    /// Atomically store a partially verified fragment (a submission with
    /// drops) and append its drops while leaving the task **claimed** under
    /// `claim_id` using the system clock.
    ///
    /// A drop-heavy submission stays claimed so the agent can resubmit a
    /// corrected fragment under the same claim; every submission refreshes
    /// `claimed_at` to the submission time using the task's persisted lease
    /// TTL, extending the lease. A stale-lease reclaim
    /// ([`Store::reclaim_stale_claims_at`]) still recovers the task to
    /// `pending` if the agent dies. Unlike [`Store::submit_fragment`],
    /// `task_id` names the task whose claim is verified (the completed
    /// canonical or requeue task) and may differ from `fragment.task_id`,
    /// which stays the canonical task the fragment row is attributed to. If
    /// `task_id` is not currently claimed under `claim_id`, returns
    /// [`StoreError::InvalidValue`] and persists nothing.
    pub fn stage_fragment(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
    ) -> StoreResult<SubmitOutcome> {
        self.stage_fragment_at(fragment, drops, task_id, claim_id, unix_now())
    }

    /// [`Store::stage_fragment`] with an explicit clock (`now_secs`) for
    /// deterministic lease-refresh tests.
    pub fn stage_fragment_at(
        &mut self,
        fragment: &VerifiedFragment,
        drops: &[DropRecord],
        task_id: &str,
        claim_id: &str,
        now_secs: i64,
    ) -> StoreResult<SubmitOutcome> {
        self.with_transaction(|tx| {
            let task = tx
                .get_task(task_id)?
                .filter(|task| {
                    task.status == TaskStatus::Claimed && task.claim_id.as_deref() == Some(claim_id)
                })
                .ok_or_else(|| {
                    StoreError::InvalidValue(format!(
                        "task {task_id:?} is not claimed by {claim_id:?}"
                    ))
                })?;
            let anchor = lease_anchor(now_secs, task.claimed_at.as_deref());
            let lease_expires_at = format_timestamp(anchor.saturating_add(task.lease_secs));
            tx.upsert_verified_fragment(fragment)?;
            for drop in drops {
                tx.append_drop(drop)?;
            }
            tx.refresh_claim_lease(claim_id, anchor)?;
            Ok(SubmitOutcome {
                task_id: task_id.to_owned(),
                drops_appended: drops.len(),
                lease_expires_at,
            })
        })
    }
}

/// Copy `<repo_root>/.nasca/state.db` to `target` without writing to the
/// source workspace.
///
/// When the database has no `-wal` side file it is opened with
/// `SQLITE_OPEN_READ_ONLY` through an `immutable=1` URI and copied with SQLite
/// `VACUUM INTO`: no WAL pragma, schema migration, checkpoint, lock, or side
/// file ever touches the user's workspace, so the source may live in a
/// read-only directory.
///
/// If a `-wal` file exists, SQLite readers would have to write shared-memory
/// read marks, so the database files are copied into a staging directory beside
/// `target` and vacuumed from the copy instead. That fallback reads the files
/// without a lock and is best-effort if some other process is writing at the
/// same instant; it never opens the source through SQLite.
///
/// `target` must be in a writable scratch location and is replaced if it
/// already exists.
pub fn backup_workspace_read_only(repo_root: &Path, target: &Path) -> StoreResult<()> {
    let source = repo_root.join(".nasca").join("state.db");
    if target.exists() {
        fs::remove_file(target)?;
    }
    if !sidecar(&source, "-wal").is_file() && vacuum_immutable(&source, target).is_ok() {
        return Ok(());
    }
    if target.exists() {
        fs::remove_file(target)?;
    }
    let staging = target
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("state-copy");
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    let copied = staging.join("state.db");
    let result = (|| -> StoreResult<()> {
        fs::copy(&source, &copied)?;
        for suffix in ["-wal", "-shm"] {
            let from = sidecar(&source, suffix);
            if from.is_file() {
                fs::copy(&from, sidecar(&copied, suffix))?;
            }
        }
        let conn = Connection::open(&copied)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        vacuum_into(&conn, target)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn vacuum_immutable(source: &Path, target: &Path) -> StoreResult<()> {
    let url = url::Url::from_file_path(source).map_err(|()| {
        StoreError::InvalidValue(format!(
            "workspace path is not an absolute file path: {}",
            source.display()
        ))
    })?;
    let uri = format!("{url}?mode=ro&immutable=1");
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
    vacuum_into(&conn, target)
}

fn vacuum_into(conn: &Connection, target: &Path) -> StoreResult<()> {
    let target = target.to_str().ok_or_else(|| {
        StoreError::InvalidValue(format!(
            "backup target is not valid UTF-8: {}",
            target.display()
        ))
    })?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(())
}

/// Transaction-scoped store operations used by [`Store::with_transaction`].
///
/// Methods execute on the enclosing transaction and never commit or roll back
/// on their own.
pub struct StoreTx<'a> {
    tx: rusqlite::Transaction<'a>,
}

impl StoreTx<'_> {
    /// Upsert a task inside the transaction.
    pub fn enqueue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_task_on(&self.tx, task)
    }

    /// Upsert a requeue task inside the transaction, reopening terminal rows.
    ///
    /// New rows are inserted with the provided status and lease fields. On
    /// conflict the discovery/payload fields are updated as with
    /// [`Self::enqueue_task`], but a terminal `done` or `excluded` row is
    /// reopened to `pending` with `claim_id`/`claimed_at` cleared so a rerun
    /// mismatch is claimable again. Pending and claimed rows keep their
    /// existing status and lease.
    pub fn enqueue_requeue_task(&mut self, task: &Task) -> StoreResult<()> {
        enqueue_requeue_task_on(&self.tx, task)
    }

    /// Set a task's lifecycle status and clear any lease/claim metadata
    /// inside the transaction. See [`Store::set_task_status`].
    pub fn set_task_status(&mut self, task_id: &str, status: TaskStatus) -> StoreResult<bool> {
        set_task_status_on(&self.tx, task_id, status)
    }

    /// List all verified fragments ordered by task id inside the transaction.
    pub fn list_verified_fragments(&self) -> StoreResult<Vec<VerifiedFragment>> {
        let mut stmt = self.tx.prepare(
            "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                    kept_element_count, updated_at, verified_commit, nasca_version,
                    verified_at
             FROM verified_fragments ORDER BY task_id",
        )?;
        let rows = stmt.query_map([], fragment_from_row)?;
        let fragments = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(fragments)
    }

    /// Mark a claimed task `done` inside the transaction.
    pub fn mark_done_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.tx, task_id, TaskStatus::Done, claim_id)
    }

    /// Mark a claimed task `excluded` inside the transaction.
    pub fn mark_excluded_for_claim(&mut self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        finish_task_on(&self.tx, task_id, TaskStatus::Excluded, claim_id)
    }

    /// Whether `task_id` is currently `claimed` under `claim_id`, leaving the
    /// lease untouched.
    ///
    /// Used when only a lease-holder check is needed — no status transition.
    pub fn claim_held(&self, task_id: &str, claim_id: &str) -> StoreResult<bool> {
        let held: i64 = self.tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks
              WHERE id = ?1 AND claim_id = ?2 AND status = 'claimed')",
            params![task_id, claim_id],
            |row| row.get(0),
        )?;
        Ok(held != 0)
    }

    /// Refresh `claimed_at` for rows still `claimed` under `claim_id`, leaving
    /// their status and lease TTL intact. The stored timestamp never moves
    /// backwards (it is clamped to `max(now_secs, claimed_at)`), so a clock
    /// step back cannot shorten a lease. Returns the number of refreshed rows.
    pub fn refresh_claim_lease(&mut self, claim_id: &str, now_secs: i64) -> StoreResult<usize> {
        let claimed_at = format_timestamp(now_secs);
        let changed = self.tx.execute(
            "UPDATE tasks
             SET claimed_at = CASE WHEN claimed_at > ?1 THEN claimed_at ELSE ?1 END
             WHERE claim_id = ?2 AND status = 'claimed'",
            params![claimed_at, claim_id],
        )?;
        Ok(changed)
    }

    /// List all tasks in insertion order inside the transaction.
    pub fn list_tasks(&self) -> StoreResult<Vec<Task>> {
        list_tasks_on(&self.tx, None, None)
    }

    /// List all probe runs in insertion order inside the transaction.
    pub fn list_probe_runs(&self) -> StoreResult<Vec<ProbeRun>> {
        list_probe_runs_on(&self.tx)
    }

    /// The captured responses, by pointer and step.
    pub fn list_captured_examples(&self) -> StoreResult<Vec<CapturedExample>> {
        list_captured_examples_on(&self.tx)
    }

    /// Keep a captured response in place of the one from an earlier run.
    pub fn put_captured_example(&mut self, example: &CapturedExample) -> StoreResult<()> {
        self.tx.execute(
            "INSERT OR REPLACE INTO captured_examples
                 (pointer, step, run, captured_at, body_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                example.pointer,
                example.step,
                example.run,
                example.captured_at,
                example.body_json
            ],
        )?;
        Ok(())
    }

    /// Delete every captured response.
    pub fn delete_captured_examples(&mut self) -> StoreResult<()> {
        self.tx.execute("DELETE FROM captured_examples", [])?;
        Ok(())
    }

    /// Delete the response excerpts that probe mismatches left in requeue tasks,
    /// and return how many there were. The tasks stay as they are otherwise,
    /// with their status and lease.
    pub fn delete_response_excerpts(&mut self) -> StoreResult<usize> {
        // SQLite may test the conditions in any order, and `json_type` fails on
        // text that is not JSON.
        let deleted = self.tx.execute(
            "UPDATE tasks SET payload_json = json_remove(payload_json, '$.response_json')
             WHERE kind = 'requeue'
               AND CASE WHEN json_valid(payload_json)
                        THEN json_type(payload_json, '$.response_json') IS NOT NULL
                        ELSE 0 END",
            [],
        )?;
        Ok(deleted)
    }

    /// Read the workspace metadata row inside the transaction, if initialized.
    pub fn get_meta(&self) -> StoreResult<Option<Meta>> {
        read_meta_on(&self.tx)
    }

    /// Replace the workspace metadata row inside the transaction.
    pub fn set_meta(&mut self, meta: &Meta) -> StoreResult<()> {
        set_meta_on(&self.tx, meta)
    }

    /// Fetch a task by id inside the transaction.
    pub fn get_task(&self, task_id: &str) -> StoreResult<Option<Task>> {
        let task = self
            .tx
            .query_row(
                "SELECT id, kind, target_key, transport, discovery_source, status,
                        claim_id, claimed_at, lease_secs, payload_json
                 FROM tasks WHERE id = ?1",
                params![task_id],
                task_from_row,
            )
            .optional()?;
        Ok(task)
    }

    /// Fetch the verified fragment stored for a task inside the transaction.
    pub fn get_verified_fragment(&self, task_id: &str) -> StoreResult<Option<VerifiedFragment>> {
        let fragment = self
            .tx
            .query_row(
                "SELECT task_id, kind, target_key, fragment_json, evidence_json,
                        kept_element_count, updated_at, verified_commit, nasca_version,
                        verified_at
                 FROM verified_fragments WHERE task_id = ?1",
                params![task_id],
                fragment_from_row,
            )
            .optional()?;
        Ok(fragment)
    }

    /// Remove the verified fragment stored for a task inside the transaction.
    /// See [`Store::delete_verified_fragment`].
    pub fn delete_verified_fragment(&mut self, task_id: &str) -> StoreResult<bool> {
        let changed = self.tx.execute(
            "DELETE FROM verified_fragments WHERE task_id = ?1",
            params![task_id],
        )?;
        Ok(changed > 0)
    }

    /// Upsert a verified fragment inside the transaction.
    pub fn upsert_verified_fragment(&mut self, fragment: &VerifiedFragment) -> StoreResult<()> {
        upsert_fragment_on(&self.tx, fragment)
    }

    /// Append a drop record inside the transaction.
    pub fn append_drop(&mut self, drop: &DropRecord) -> StoreResult<i64> {
        append_drop_on(&self.tx, drop)
    }

    /// Insert a probe run inside the transaction.
    pub fn insert_probe_run(&mut self, run: &ProbeRun) -> StoreResult<i64> {
        insert_probe_run_on(&self.tx, run)
    }

    /// Update a probe run inside the transaction.
    pub fn update_probe_run(&mut self, run: &ProbeRun) -> StoreResult<bool> {
        update_probe_run_on(&self.tx, run)
    }

    /// Finish a probe run inside the transaction.
    pub fn finish_probe_run(
        &mut self,
        id: i64,
        finished_at: &str,
        summary_json: Option<&str>,
    ) -> StoreResult<bool> {
        finish_probe_run_on(&self.tx, id, finished_at, summary_json)
    }
}

fn list_tasks_on(
    conn: &Connection,
    kind: Option<TaskKind>,
    status: Option<TaskStatus>,
) -> StoreResult<Vec<Task>> {
    let mut stmt = conn.prepare(
        "SELECT id, kind, target_key, transport, discovery_source, status,
                claim_id, claimed_at, lease_secs, payload_json
         FROM tasks
         WHERE (?1 IS NULL OR kind = ?1)
           AND (?2 IS NULL OR status = ?2)
         ORDER BY rowid",
    )?;
    let rows = stmt.query_map(
        params![kind.map(TaskKind::as_str), status.map(TaskStatus::as_str)],
        task_from_row,
    )?;
    let tasks = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tasks)
}

fn list_probe_runs_on(conn: &Connection) -> StoreResult<Vec<ProbeRun>> {
    let mut stmt = conn.prepare(
        "SELECT id, base_url, started_at, finished_at, summary_json
         FROM probe_runs ORDER BY id",
    )?;
    let rows = stmt.query_map([], probe_run_from_row)?;
    let runs = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(runs)
}

fn list_captured_examples_on(conn: &Connection) -> StoreResult<Vec<CapturedExample>> {
    let mut stmt = conn.prepare(
        "SELECT pointer, step, run, captured_at, body_json
         FROM captured_examples ORDER BY pointer, step",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(CapturedExample {
            pointer: row.get(0)?,
            step: row.get(1)?,
            run: row.get(2)?,
            captured_at: row.get(3)?,
            body_json: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn read_meta_on(conn: &Connection) -> StoreResult<Option<Meta>> {
    let meta = conn
        .query_row(
            "SELECT repo_path, git_commit, adapters_json, created_at,
                    spec_title, spec_version, servers_json, emitted_outputs_json,
                    examples_mode
             FROM meta LIMIT 1",
            [],
            |row| {
                Ok(Meta {
                    repo_path: row.get(0)?,
                    git_commit: row.get(1)?,
                    adapters_json: row.get(2)?,
                    created_at: row.get(3)?,
                    spec_title: row.get(4)?,
                    spec_version: row.get(5)?,
                    servers_json: row.get(6)?,
                    emitted_outputs_json: row.get(7)?,
                    examples_mode: row.get(8)?,
                })
            },
        )
        .optional()?;
    Ok(meta)
}

fn set_meta_on(conn: &Connection, meta: &Meta) -> StoreResult<()> {
    conn.execute("DELETE FROM meta", [])?;
    conn.execute(
        "INSERT INTO meta (
             repo_path, git_commit, adapters_json, created_at,
             spec_title, spec_version, servers_json, emitted_outputs_json,
             examples_mode
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            meta.repo_path,
            meta.git_commit,
            meta.adapters_json,
            meta.created_at,
            meta.spec_title,
            meta.spec_version,
            meta.servers_json,
            meta.emitted_outputs_json,
            meta.examples_mode
        ],
    )?;
    Ok(())
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> StoreResult<bool> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_lease_ttl(lease_ttl_secs: i64) -> StoreResult<()> {
    if !(MIN_LEASE_TTL_SECS..=MAX_LEASE_TTL_SECS).contains(&lease_ttl_secs) {
        return Err(StoreError::InvalidValue(format!(
            "lease_ttl_secs must be between {MIN_LEASE_TTL_SECS} and \
             {MAX_LEASE_TTL_SECS}, got {lease_ttl_secs}"
        )));
    }
    Ok(())
}

fn enqueue_task_on(conn: &Connection, task: &Task) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO tasks (
             id, kind, target_key, transport, discovery_source, status,
             claim_id, claimed_at, lease_secs, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             transport = excluded.transport,
             discovery_source = excluded.discovery_source,
             payload_json = excluded.payload_json",
        params![
            task.id,
            task.kind.as_str(),
            task.target_key,
            task.transport,
            task.discovery_source,
            task.status.as_str(),
            task.claim_id,
            task.claimed_at,
            task.lease_secs,
            task.payload_json
        ],
    )?;
    Ok(())
}

fn enqueue_requeue_task_on(conn: &Connection, task: &Task) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO tasks (
             id, kind, target_key, transport, discovery_source, status,
             claim_id, claimed_at, lease_secs, payload_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             transport = excluded.transport,
             discovery_source = excluded.discovery_source,
             payload_json = excluded.payload_json,
             status = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN 'pending'
                 ELSE tasks.status
             END,
             claim_id = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN NULL
                 ELSE tasks.claim_id
             END,
             claimed_at = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN NULL
                 ELSE tasks.claimed_at
             END,
             lease_secs = CASE
                 WHEN tasks.status IN ('done', 'excluded') THEN ?11
                 ELSE tasks.lease_secs
             END",
        params![
            task.id,
            task.kind.as_str(),
            task.target_key,
            task.transport,
            task.discovery_source,
            task.status.as_str(),
            task.claim_id,
            task.claimed_at,
            task.lease_secs,
            task.payload_json,
            DEFAULT_LEASE_TTL_SECS
        ],
    )?;
    Ok(())
}

fn set_task_status_on(conn: &Connection, task_id: &str, status: TaskStatus) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE tasks
         SET status = ?1, claim_id = NULL, claimed_at = NULL, lease_secs = ?2
         WHERE id = ?3",
        params![status.as_str(), DEFAULT_LEASE_TTL_SECS, task_id],
    )?;
    Ok(changed > 0)
}

fn finish_task_on(
    conn: &Connection,
    task_id: &str,
    status: TaskStatus,
    claim_id: &str,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE tasks
         SET status = ?1, claim_id = NULL, claimed_at = NULL, lease_secs = ?4
         WHERE id = ?2 AND claim_id = ?3 AND status = 'claimed'",
        params![status.as_str(), task_id, claim_id, DEFAULT_LEASE_TTL_SECS],
    )?;
    Ok(changed > 0)
}

fn upsert_fragment_on(conn: &Connection, fragment: &VerifiedFragment) -> StoreResult<()> {
    let kept_element_count = i64::try_from(fragment.kept_element_count)
        .map_err(|_| StoreError::InvalidValue("kept_element_count exceeds i64::MAX".to_owned()))?;
    conn.execute(
        "INSERT INTO verified_fragments (
             task_id, kind, target_key, fragment_json, evidence_json,
             kept_element_count, updated_at, verified_commit, nasca_version,
             verified_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(task_id) DO UPDATE SET
             kind = excluded.kind,
             target_key = excluded.target_key,
             fragment_json = excluded.fragment_json,
             evidence_json = excluded.evidence_json,
             kept_element_count = excluded.kept_element_count,
             updated_at = excluded.updated_at,
             verified_commit = excluded.verified_commit,
             nasca_version = excluded.nasca_version,
             verified_at = excluded.verified_at",
        params![
            fragment.task_id,
            fragment.kind,
            fragment.target_key,
            fragment.fragment_json,
            fragment.evidence_json,
            kept_element_count,
            fragment.updated_at,
            fragment.verified_commit,
            fragment.nasca_version,
            fragment.verified_at
        ],
    )?;
    Ok(())
}

fn append_drop_on(conn: &Connection, drop: &DropRecord) -> StoreResult<i64> {
    conn.execute(
        "INSERT INTO drops (
             task_id, element_kind, pointer, drop_reason, citation_json, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            drop.task_id,
            drop.element_kind,
            drop.pointer,
            drop.drop_reason,
            drop.citation_json,
            drop.created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

fn insert_probe_run_on(conn: &Connection, run: &ProbeRun) -> StoreResult<i64> {
    if let Some(id) = run.id {
        conn.execute(
            "INSERT INTO probe_runs (id, base_url, started_at, finished_at, summary_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                run.base_url,
                run.started_at,
                run.finished_at,
                run.summary_json
            ],
        )?;
        Ok(id)
    } else {
        conn.execute(
            "INSERT INTO probe_runs (base_url, started_at, finished_at, summary_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                run.base_url,
                run.started_at,
                run.finished_at,
                run.summary_json
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }
}

fn update_probe_run_on(conn: &Connection, run: &ProbeRun) -> StoreResult<bool> {
    let id = run
        .id
        .ok_or_else(|| StoreError::InvalidValue("probe run update requires an id".to_owned()))?;
    let changed = conn.execute(
        "UPDATE probe_runs
         SET base_url = ?1, started_at = ?2, finished_at = ?3, summary_json = ?4
         WHERE id = ?5",
        params![
            run.base_url,
            run.started_at,
            run.finished_at,
            run.summary_json,
            id
        ],
    )?;
    Ok(changed > 0)
}

fn finish_probe_run_on(
    conn: &Connection,
    id: i64,
    finished_at: &str,
    summary_json: Option<&str>,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE probe_runs
         SET finished_at = ?1, summary_json = ?2
         WHERE id = ?3",
        params![finished_at, summary_json, id],
    )?;
    Ok(changed > 0)
}

fn fragment_from_row(row: &Row<'_>) -> rusqlite::Result<VerifiedFragment> {
    let kept_element_count: i64 = row.get(5)?;
    let kept_element_count = usize::try_from(kept_element_count).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Integer,
            Box::new(StoreError::InvalidValue(
                "negative kept_element_count".to_owned(),
            )),
        )
    })?;
    Ok(VerifiedFragment {
        task_id: row.get(0)?,
        kind: row.get(1)?,
        target_key: row.get(2)?,
        fragment_json: row.get(3)?,
        evidence_json: row.get(4)?,
        kept_element_count,
        updated_at: row.get(6)?,
        verified_commit: row.get(7)?,
        nasca_version: row.get(8)?,
        verified_at: row.get(9)?,
    })
}

fn task_from_row(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        kind: row.get(1)?,
        target_key: row.get(2)?,
        transport: row.get(3)?,
        discovery_source: row.get(4)?,
        status: row.get(5)?,
        claim_id: row.get(6)?,
        claimed_at: row.get(7)?,
        lease_secs: row.get(8)?,
        payload_json: row.get(9)?,
    })
}

fn probe_run_from_row(row: &Row<'_>) -> rusqlite::Result<ProbeRun> {
    Ok(ProbeRun {
        id: Some(row.get(0)?),
        base_url: row.get(1)?,
        started_at: row.get(2)?,
        finished_at: row.get(3)?,
        summary_json: row.get(4)?,
    })
}

fn generate_claim_id(now_secs: i64) -> String {
    static CLAIM_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = CLAIM_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("claim-{}-{now_secs}-{nanos}-{seq}", std::process::id())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};
    use std::thread;

    use tempfile::tempdir;

    use super::*;

    fn open_temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempdir().expect("tempdir");
        let store = Store::open_workspace(dir.path()).expect("open workspace store");
        (dir, store)
    }

    fn enqueue_n(store: &mut Store, prefix: &str, kind: TaskKind, n: usize) {
        for i in 0..n {
            let task = Task::pending(format!("{prefix}:{i}"), kind, format!("/{prefix}/{i}"));
            store.enqueue_task(&task).expect("enqueue task");
        }
    }

    #[test]
    fn a_store_in_use_is_not_said_to_be_cleared() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let store = Store::open(&path).expect("store");
        store.clear_deleted().expect("cleared");
        store
            .conn
            .busy_timeout(std::time::Duration::ZERO)
            .expect("timeout");
        let other = Connection::open(&path).expect("other");
        other.execute_batch("BEGIN IMMEDIATE").expect("write lock");
        assert!(store.clear_deleted().is_err());
        other.execute_batch("ROLLBACK").expect("unlock");
        store.clear_deleted().expect("cleared");
    }

    #[test]
    fn open_initializes_wal_schema_and_workspace() {
        let dir = tempdir().expect("tempdir");
        let store = Store::open_workspace(dir.path()).expect("open workspace");
        let expected_path = dir.path().join(".nasca").join("state.db");
        assert_eq!(store.path(), expected_path);
        assert!(expected_path.exists());
        assert_eq!(
            store.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );

        let journal_mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let foreign_keys: i64 = store
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("foreign keys");
        assert_eq!(foreign_keys, 1);

        let recursive_triggers: i64 = store
            .conn
            .query_row("PRAGMA recursive_triggers", [], |row| row.get(0))
            .expect("recursive triggers");
        assert_eq!(recursive_triggers, 1);

        let tables: Vec<String> = store
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .expect("prepare tables")
            .query_map([], |row| row.get(0))
            .expect("query tables")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("collect tables");
        for expected in [
            "captured_examples",
            "drops",
            "meta",
            "probe_runs",
            "tasks",
            "verified_fragments",
        ] {
            assert!(
                tables.iter().any(|name| name == expected),
                "missing table {expected}"
            );
        }
        drop(store);

        // Reopening an initialized database is idempotent.
        let reopened = Store::open(&expected_path).expect("reopen store");
        assert_eq!(
            reopened.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        let reopened_recursive: i64 = reopened
            .conn
            .query_row("PRAGMA recursive_triggers", [], |row| row.get(0))
            .expect("reopened recursive triggers");
        assert_eq!(reopened_recursive, 1);
    }

    #[test]
    fn open_rejects_newer_schema_version() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).expect("open raw db");
        conn.pragma_update(None, "user_version", 99)
            .expect("set user_version");
        drop(conn);

        let err = Store::open(&path).expect_err("should reject newer schema");
        assert!(matches!(
            err,
            StoreError::UnsupportedSchemaVersion {
                found: 99,
                supported: SCHEMA_VERSION
            }
        ));
    }

    #[test]
    fn migrates_v1_verified_fragments_schema() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).expect("open raw db");
        conn.execute_batch(
            "CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );
             PRAGMA user_version = 1;",
        )
        .expect("create v1 schema");
        drop(conn);

        let mut store = Store::open(&path).expect("migrate v1 store");
        assert_eq!(
            store.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        let fragment = VerifiedFragment {
            task_id: "schema:RunSummary".to_owned(),
            kind: "schema".to_owned(),
            target_key: "RunSummary".to_owned(),
            fragment_json: "{}".to_owned(),
            evidence_json: "{}".to_owned(),
            kept_element_count: 4,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        store
            .upsert_verified_fragment(&fragment)
            .expect("store fragment after migration");
        assert_eq!(store.count_kept_elements().expect("kept elements"), 4);
    }

    #[test]
    fn migrates_full_v2_schema_preserving_all_rows_and_provenance_columns() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).expect("open raw db");
        let legacy_time = format_timestamp(1_234);
        conn.execute_batch(
            "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 kept_element_count INTEGER NOT NULL DEFAULT 1,
                 updated_at TEXT NOT NULL
             );
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TRIGGER drops_no_update
             BEFORE UPDATE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TRIGGER drops_no_delete
             BEFORE DELETE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 2;",
        )
        .expect("create full v2 schema");
        conn.execute(
            "INSERT INTO meta (repo_path, git_commit, adapters_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["/repo", "oldsha", r#"["rust-axum"]"#, legacy_time],
        )
        .expect("seed meta");
        conn.execute(
            "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "schema:RunSummary",
                "schema",
                "RunSummary",
                Option::<String>::None,
                "adapter_static",
                "pending",
                Option::<String>::None,
                Option::<String>::None,
                Option::<String>::None
            ],
        )
        .expect("seed task");
        conn.execute(
            "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                "schema:RunSummary",
                "schema",
                "RunSummary",
                r#"{"kind":"schema"}"#,
                r#"{"kept":[]}"#,
                3,
                legacy_time
            ],
        )
        .expect("seed v2 fragment row");
        conn.execute(
            "INSERT INTO drops (
                 task_id, element_kind, pointer, drop_reason, citation_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                "schema:RunSummary",
                "requestField",
                "/components/schemas/RunSummary/properties/old",
                "fileMissing",
                "null",
                legacy_time
            ],
        )
        .expect("seed drop");
        conn.execute(
            "INSERT INTO probe_runs (
                 base_url, started_at, finished_at, summary_json
             ) VALUES (?1, ?2, ?3, ?4)",
            params!["http://127.0.0.1:9", legacy_time, legacy_time, "{}"],
        )
        .expect("seed probe run");
        drop(conn);

        let mut store = Store::open(&path).expect("migrate v2 store");
        assert_eq!(
            store.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        let meta = store.get_meta().expect("get meta").expect("meta row");
        assert_eq!(meta.repo_path, "/repo");
        assert_eq!(meta.git_commit, "oldsha");
        assert_eq!(meta.adapters_json, r#"["rust-axum"]"#);
        assert_eq!(meta.created_at, legacy_time);
        assert_eq!(meta.spec_title, None);
        assert_eq!(meta.spec_version, None);
        assert_eq!(meta.servers_json, None);
        assert_eq!(meta.emitted_outputs_json, None);
        let tasks = store.list_tasks(None, None).expect("list tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "schema:RunSummary");
        let drops = store.list_drops().expect("list drops");
        assert_eq!(drops.len(), 1);
        assert_eq!(
            drops[0].pointer,
            "/components/schemas/RunSummary/properties/old"
        );
        let runs = store.list_probe_runs().expect("list probe runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].base_url, "http://127.0.0.1:9");

        let rows = store.list_verified_fragments().expect("list migrated rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].task_id, "schema:RunSummary");
        assert_eq!(rows[0].kept_element_count, 3);
        assert_eq!(rows[0].updated_at, legacy_time);
        assert_eq!(rows[0].verified_commit, "");
        assert_eq!(rows[0].nasca_version, "");
        assert_eq!(rows[0].verified_at, legacy_time);

        // Append-only drop trigger remains intact after migration.
        let update = store.conn.execute(
            "UPDATE drops SET pointer = '/changed' WHERE task_id = 'schema:RunSummary'",
            [],
        );
        assert!(update.is_err(), "drops must stay append-only");

        let mut row = rows[0].clone();
        row.verified_commit = "abc123".to_owned();
        row.nasca_version = "0.1.0".to_owned();
        row.verified_at = format_timestamp(2_000);
        store
            .upsert_verified_fragment(&row)
            .expect("upsert migrated row");
        let fetched = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(fetched.verified_commit, "abc123");
        assert_eq!(fetched.nasca_version, "0.1.0");
        assert_eq!(fetched.verified_at, format_timestamp(2_000));
        assert_eq!(fetched.kept_element_count, 3);
    }

    #[test]
    fn migrates_v3_meta_table_to_v4_preserving_rows() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).expect("open raw db");
        let legacy_time = format_timestamp(1_567);
        conn.execute_batch(
            "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 kept_element_count INTEGER NOT NULL DEFAULT 1,
                 updated_at TEXT NOT NULL,
                 verified_commit TEXT NOT NULL DEFAULT '',
                 nasca_version TEXT NOT NULL DEFAULT '',
                 verified_at TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TRIGGER drops_no_update
             BEFORE UPDATE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TRIGGER drops_no_delete
             BEFORE DELETE ON drops
             BEGIN
                 SELECT RAISE(ABORT, 'drops table is append-only');
             END;
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 3;",
        )
        .expect("create full v3 schema");
        conn.execute(
            "INSERT INTO meta (repo_path, git_commit, adapters_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["/repo", "v3sha", r#"["python-ha"]"#, legacy_time],
        )
        .expect("seed v3 meta");
        conn.execute(
            "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at, verified_commit,
                 nasca_version, verified_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                "schema:Thing",
                "schema",
                "Thing",
                r#"{"kind":"schema"}"#,
                r#"{"kept":[]}"#,
                2,
                legacy_time,
                "deadbeef",
                "0.1.0",
                legacy_time
            ],
        )
        .expect("seed v3 fragment");
        drop(conn);

        let mut store = Store::open(&path).expect("migrate v3 store");
        assert_eq!(
            store.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        for column in [
            "spec_title",
            "spec_version",
            "servers_json",
            "emitted_outputs_json",
        ] {
            assert!(
                column_exists(&store.conn, "meta", column).expect("column check"),
                "v3->v4 migration must add meta.{column}"
            );
        }
        let meta = store.get_meta().expect("get meta").expect("meta row");
        assert_eq!(meta.repo_path, "/repo");
        assert_eq!(meta.git_commit, "v3sha");
        assert_eq!(meta.adapters_json, r#"["python-ha"]"#);
        assert_eq!(meta.created_at, legacy_time);
        assert_eq!(meta.spec_title, None);
        assert_eq!(meta.spec_version, None);
        assert_eq!(meta.servers_json, None);
        assert_eq!(meta.emitted_outputs_json, None);

        let fragment = store
            .get_verified_fragment("schema:Thing")
            .expect("get fragment")
            .expect("fragment row");
        assert_eq!(fragment.kept_element_count, 2);
        assert_eq!(fragment.verified_commit, "deadbeef");
        assert_eq!(fragment.nasca_version, "0.1.0");
        assert_eq!(fragment.verified_at, legacy_time);

        // New v4 columns round-trip on the migrated row.
        let mut updated = meta;
        updated.spec_title = Some("Migrated API".to_owned());
        updated.spec_version = Some("4.0.0".to_owned());
        updated.servers_json = Some(r#"["https://migrated.example.com"]"#.to_owned());
        updated.emitted_outputs_json =
            Some(r#"{"/repo":{"openapi_sha256":"x","evidence_sha256":"y"}}"#.to_owned());
        store.set_meta(&updated).expect("set migrated meta");
        assert_eq!(store.get_meta().expect("get meta"), Some(updated));

        // Reopening the already-migrated database is a no-op that keeps the data.
        drop(store);
        let reopened = Store::open(&path).expect("reopen migrated store");
        assert_eq!(
            reopened.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        assert_eq!(
            reopened
                .get_meta()
                .expect("get meta")
                .expect("meta row")
                .spec_title,
            Some("Migrated API".to_owned())
        );
    }

    #[test]
    fn migrates_v4_tasks_lease_secs_preserving_rows_with_default() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("state.db");
        let conn = Connection::open(&path).expect("open raw db");
        let claimed_at = format_timestamp(1_000);
        conn.execute_batch(
            "CREATE TABLE meta (
                 repo_path TEXT PRIMARY KEY,
                 git_commit TEXT NOT NULL,
                 adapters_json TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 spec_title TEXT,
                 spec_version TEXT,
                 servers_json TEXT,
                 emitted_outputs_json TEXT
             );
             CREATE TABLE tasks (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL CHECK (kind IN ('schema', 'route', 'requeue')),
                 target_key TEXT NOT NULL,
                 transport TEXT,
                 discovery_source TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'claimed', 'done', 'excluded')),
                 claim_id TEXT,
                 claimed_at TEXT,
                 payload_json TEXT
             );
             CREATE INDEX idx_tasks_kind_status ON tasks (kind, status);
             CREATE INDEX idx_tasks_status_claimed_at ON tasks (status, claimed_at);
             CREATE TABLE verified_fragments (
                 task_id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 target_key TEXT NOT NULL,
                 fragment_json TEXT NOT NULL,
                 evidence_json TEXT NOT NULL,
                 kept_element_count INTEGER NOT NULL DEFAULT 1,
                 updated_at TEXT NOT NULL,
                 verified_commit TEXT NOT NULL DEFAULT '',
                 nasca_version TEXT NOT NULL DEFAULT '',
                 verified_at TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE drops (
                 id INTEGER PRIMARY KEY,
                 task_id TEXT NOT NULL,
                 element_kind TEXT NOT NULL,
                 pointer TEXT NOT NULL,
                 drop_reason TEXT NOT NULL,
                 citation_json TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX idx_drops_task_id ON drops (task_id);
             CREATE TABLE probe_runs (
                 id INTEGER PRIMARY KEY,
                 base_url TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 finished_at TEXT,
                 summary_json TEXT
             );
             PRAGMA user_version = 4;",
        )
        .expect("create v4 schema");
        conn.execute(
            "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "route:GET /v4",
                "route",
                "GET /v4",
                "http",
                "adapter_static",
                "claimed",
                "claim-v4",
                claimed_at,
                r#"{"v":4}"#
            ],
        )
        .expect("seed claimed v4 task");
        conn.execute(
            "INSERT INTO tasks (
                 id, kind, target_key, transport, discovery_source, status,
                 claim_id, claimed_at, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "schema:Thing",
                "schema",
                "Thing",
                Option::<String>::None,
                "adapter_static",
                "pending",
                Option::<String>::None,
                Option::<String>::None,
                Option::<String>::None
            ],
        )
        .expect("seed pending v4 task");
        conn.execute(
            "INSERT INTO verified_fragments (
                 task_id, kind, target_key, fragment_json, evidence_json,
                 kept_element_count, updated_at, verified_commit,
                 nasca_version, verified_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                "route:GET /v4",
                "route",
                "GET /v4",
                "{}",
                r#"{"kept":[]}"#,
                1,
                claimed_at,
                "deadbeef",
                "0.1.0",
                claimed_at
            ],
        )
        .expect("seed v4 fragment");
        drop(conn);

        let mut store = Store::open(&path).expect("migrate v4 store");
        assert_eq!(store.get_meta().expect("meta"), None);
        assert!(store.list_captured_examples().expect("captured").is_empty());
        assert_eq!(
            store.schema_version().expect("schema version"),
            SCHEMA_VERSION
        );
        assert!(
            column_exists(&store.conn, "tasks", "lease_secs").expect("column check"),
            "v4->v5 migration must add tasks.lease_secs"
        );
        let claimed = store
            .get_task("route:GET /v4")
            .expect("get claimed task")
            .expect("claimed task preserved");
        assert_eq!(claimed.status, TaskStatus::Claimed);
        assert_eq!(claimed.claim_id.as_deref(), Some("claim-v4"));
        assert_eq!(claimed.claimed_at.as_deref(), Some(claimed_at.as_str()));
        assert_eq!(claimed.lease_secs, DEFAULT_LEASE_TTL_SECS);
        assert_eq!(claimed.payload_json.as_deref(), Some(r#"{"v":4}"#));
        let pending = store
            .get_task("schema:Thing")
            .expect("get pending task")
            .expect("pending task preserved");
        assert_eq!(pending.status, TaskStatus::Pending);
        assert_eq!(pending.lease_secs, DEFAULT_LEASE_TTL_SECS);
        let fragment = store
            .get_verified_fragment("route:GET /v4")
            .expect("get fragment")
            .expect("fragment preserved");
        assert_eq!(fragment.verified_commit, "deadbeef");

        // The migrated claimed row is still renewable/completable with the
        // default lease before its original expiry.
        let renewed = store
            .renew_claim_at("claim-v4", None, 1_100)
            .expect("renew migrated claim");
        assert_eq!(renewed.task_ids, vec!["route:GET /v4".to_owned()]);
        assert_eq!(renewed.lease_ttl_secs, DEFAULT_LEASE_TTL_SECS);
        assert_eq!(
            renewed.lease_expires_at,
            format_timestamp(1_100 + DEFAULT_LEASE_TTL_SECS)
        );
    }

    #[test]
    fn meta_roundtrip_and_overwrite() {
        let (_dir, mut store) = open_temp_store();
        assert_eq!(store.get_meta().expect("empty meta"), None);

        let first = Meta {
            repo_path: "/tmp/repo".to_owned(),
            git_commit: "abc123".to_owned(),
            adapters_json: r#"["rust-axum"]"#.to_owned(),
            created_at: format_timestamp(1_700_000_000),
            spec_title: Some("Widgets API".to_owned()),
            spec_version: Some("2.1.0".to_owned()),
            servers_json: Some(r#"["https://api.example.com"]"#.to_owned()),
            emitted_outputs_json: Some(r#"{"/tmp/repo":{"openapi_sha256":"a"}}"#.to_owned()),
            examples_mode: Some("redact".to_owned()),
        };
        store.set_meta(&first).expect("set meta");
        assert_eq!(store.get_meta().expect("get meta"), Some(first));

        let second = Meta {
            repo_path: "/tmp/repo".to_owned(),
            git_commit: "def456".to_owned(),
            adapters_json: r#"["rust-axum","python-ha"]"#.to_owned(),
            created_at: format_timestamp(1_700_000_100),
            ..Meta::default()
        };
        store.set_meta(&second).expect("overwrite meta");
        assert_eq!(store.get_meta().expect("get meta"), Some(second));

        let rows: i64 = store
            .conn
            .query_row("SELECT COUNT(*) FROM meta", [], |row| row.get(0))
            .expect("meta count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn enqueue_is_idempotent_and_preserves_terminal_status() {
        let (_dir, mut store) = open_temp_store();
        let mut task = Task::pending("route:GET /health", TaskKind::Route, "GET /health");
        task.transport = Some("http".to_owned());
        task.discovery_source = Some("adapter_static".to_owned());
        task.payload_json = Some(r#"{"v":1}"#.to_owned());
        store.enqueue_task(&task).expect("enqueue");

        let mut updated = task.clone();
        updated.payload_json = Some(r#"{"v":2}"#.to_owned());
        store.enqueue_task(&updated).expect("upsert");
        assert_eq!(store.count_tasks().expect("task count"), 1);

        let fetched = store
            .get_task("route:GET /health")
            .expect("get task")
            .expect("task exists");
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":2}"#));
        assert_eq!(fetched.status, TaskStatus::Pending);

        let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
        assert_eq!(batch.tasks.len(), 1);
        assert!(
            store
                .mark_done_for_claim("route:GET /health", &batch.claim_id)
                .expect("mark done")
        );
        let mut requeued = updated.clone();
        requeued.payload_json = Some(r#"{"v":3}"#.to_owned());
        store.enqueue_task(&requeued).expect("re-enqueue");
        let fetched = store
            .get_task("route:GET /health")
            .expect("get task")
            .expect("task exists");
        assert_eq!(fetched.status, TaskStatus::Done);
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":3}"#));
        assert_eq!(fetched.claim_id, None);
        assert_eq!(fetched.claimed_at, None);
    }

    #[test]
    fn enqueue_requeue_task_reopens_done_and_excluded_but_preserves_active_leases() {
        let (_dir, mut store) = open_temp_store();
        let mut task = Task::pending("requeue:GET /x", TaskKind::Requeue, "GET /x");
        task.payload_json = Some(r#"{"v":1}"#.to_owned());
        store.enqueue_requeue_task(&task).expect("insert requeue");
        let fetched = store
            .get_task("requeue:GET /x")
            .expect("get task")
            .expect("exists");
        assert_eq!(fetched.status, TaskStatus::Pending);

        // Pending rows stay pending, with the payload refreshed.
        task.payload_json = Some(r#"{"v":2}"#.to_owned());
        store.enqueue_requeue_task(&task).expect("update pending");
        let fetched = store
            .get_task("requeue:GET /x")
            .expect("get task")
            .expect("exists");
        assert_eq!(fetched.status, TaskStatus::Pending);
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":2}"#));

        // Claimed rows preserve their status and lease.
        let batch = store
            .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 1_000)
            .expect("claim requeue");
        assert_eq!(batch.tasks.len(), 1);
        let claim_id = batch.claim_id.clone();
        task.payload_json = Some(r#"{"v":3}"#.to_owned());
        store.enqueue_requeue_task(&task).expect("update claimed");
        let fetched = store
            .get_task("requeue:GET /x")
            .expect("get task")
            .expect("exists");
        assert_eq!(fetched.status, TaskStatus::Claimed);
        assert_eq!(fetched.claim_id.as_deref(), Some(claim_id.as_str()));
        assert!(fetched.claimed_at.is_some());
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":3}"#));

        // Done rows reopen to pending with the lease cleared.
        assert!(
            store
                .mark_done_for_claim("requeue:GET /x", &claim_id)
                .expect("mark done")
        );
        task.payload_json = Some(r#"{"v":4}"#.to_owned());
        store.enqueue_requeue_task(&task).expect("reopen done");
        let fetched = store
            .get_task("requeue:GET /x")
            .expect("get task")
            .expect("exists");
        assert_eq!(fetched.status, TaskStatus::Pending);
        assert_eq!(fetched.claim_id, None);
        assert_eq!(fetched.claimed_at, None);
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":4}"#));

        // Excluded rows also reopen to pending with the lease cleared.
        let batch = store
            .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 2_000)
            .expect("claim reopened");
        assert_eq!(batch.tasks.len(), 1);
        assert!(
            store
                .mark_excluded_for_claim("requeue:GET /x", &batch.claim_id)
                .expect("mark excluded")
        );
        task.payload_json = Some(r#"{"v":5}"#.to_owned());
        store.enqueue_requeue_task(&task).expect("reopen excluded");
        let fetched = store
            .get_task("requeue:GET /x")
            .expect("get task")
            .expect("exists");
        assert_eq!(fetched.status, TaskStatus::Pending);
        assert_eq!(fetched.claim_id, None);
        assert_eq!(fetched.claimed_at, None);
        assert_eq!(fetched.payload_json.as_deref(), Some(r#"{"v":5}"#));
    }

    #[test]
    fn claim_batch_filters_kind_and_respects_limit() {
        let (_dir, mut store) = open_temp_store();
        enqueue_n(&mut store, "schema", TaskKind::Schema, 2);
        enqueue_n(&mut store, "route", TaskKind::Route, 3);
        enqueue_n(&mut store, "requeue", TaskKind::Requeue, 1);

        let batch = store
            .claim_batch_at(Some(TaskKind::Schema), 1, 300, 1_000)
            .expect("claim schema");
        assert_eq!(batch.tasks.len(), 1);
        assert_eq!(batch.tasks[0].id, "schema:0");
        assert_eq!(batch.tasks[0].status, TaskStatus::Claimed);
        assert_eq!(
            batch.tasks[0].claim_id.as_deref(),
            Some(batch.claim_id.as_str())
        );
        assert_eq!(
            batch.tasks[0].claimed_at.as_deref(),
            Some(format_timestamp(1_000).as_str())
        );

        let route_batch = store
            .claim_batch_at(Some(TaskKind::Route), 10, 300, 1_000)
            .expect("claim routes");
        assert_eq!(route_batch.tasks.len(), 3);
        assert!(route_batch.tasks.iter().all(|t| t.kind == TaskKind::Route));

        let remaining = store
            .claim_batch_at(None, 10, 300, 1_000)
            .expect("claim remaining");
        let ids: HashSet<&str> = remaining.tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, HashSet::from(["schema:1", "requeue:0"]));

        let done = store
            .mark_done_for_claim("schema:0", &batch.claim_id)
            .expect("mark done with claim");
        assert!(done);
        assert!(
            !store
                .mark_done_for_claim("schema:0", &batch.claim_id)
                .expect("second done no-op")
        );
        let excluded = store
            .mark_excluded_for_claim("requeue:0", &remaining.claim_id)
            .expect("mark excluded");
        assert!(excluded);
        assert_eq!(
            store
                .get_task("requeue:0")
                .expect("get excluded")
                .expect("exists")
                .status,
            TaskStatus::Excluded
        );

        let listed_routes = store
            .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Claimed))
            .expect("list routes");
        assert_eq!(listed_routes.len(), 3);
    }

    #[test]
    fn lease_expiry_allows_reclaim_without_double_claim() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
            .expect("enqueue");

        let first = store
            .claim_batch_at(None, 1, 300, 1_000)
            .expect("initial claim");
        assert_eq!(first.tasks.len(), 1);

        // 299 seconds later the lease is still valid.
        let early = store
            .claim_batch_at(None, 1, 300, 1_299)
            .expect("early claim");
        assert!(early.tasks.is_empty());

        // At exactly the TTL boundary the claim is stale and can be reclaimed.
        let expired = store
            .claim_batch_at(None, 1, 300, 1_300)
            .expect("expired claim");
        assert_eq!(expired.tasks.len(), 1);
        assert_eq!(expired.tasks[0].id, "route:0");
        assert_ne!(expired.claim_id, first.claim_id);
        assert_eq!(
            expired.tasks[0].claimed_at.as_deref(),
            Some(format_timestamp(1_300).as_str())
        );

        // The stale claim id can no longer complete the task.
        assert!(
            !store
                .mark_done_for_claim("route:0", &first.claim_id)
                .expect("stale claim completion")
        );
        assert!(
            store
                .mark_done_for_claim("route:0", &expired.claim_id)
                .expect("current claim completion")
        );
    }

    #[test]
    fn explicit_reclaim_resets_stale_claims_to_pending() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("schema:0", TaskKind::Schema, "RunSummary"))
            .expect("enqueue");

        let batch = store.claim_batch_at(None, 1, 300, 5_000).expect("claim");
        assert_eq!(batch.tasks.len(), 1);
        assert_eq!(
            store
                .reclaim_stale_claims_at(300, 5_299)
                .expect("reclaim early"),
            0
        );
        assert_eq!(
            store
                .reclaim_stale_claims_at(300, 5_300)
                .expect("reclaim stale"),
            1
        );

        let task = store
            .get_task("schema:0")
            .expect("get task")
            .expect("task exists");
        assert_eq!(task.status, TaskStatus::Pending);
        assert_eq!(task.claim_id, None);
        assert_eq!(task.claimed_at, None);

        let reclaimed = store
            .claim_batch_at(None, 1, 300, 5_301)
            .expect("reclaim via claim");
        assert_eq!(reclaimed.tasks.len(), 1);
        assert_eq!(reclaimed.tasks[0].id, "schema:0");
    }

    #[test]
    fn mark_excluded_for_claim_rejects_stale_claim() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("schema:0", TaskKind::Schema, "RunSummary"))
            .expect("enqueue");

        let first = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
        assert_eq!(first.tasks.len(), 1);

        let second = store.claim_batch_at(None, 1, 300, 1_300).expect("reclaim");
        assert_eq!(second.tasks.len(), 1);
        assert_ne!(first.claim_id, second.claim_id);

        assert!(
            !store
                .mark_excluded_for_claim("schema:0", &first.claim_id)
                .expect("stale exclusion")
        );
        let still_claimed = store
            .get_task("schema:0")
            .expect("get task")
            .expect("task exists");
        assert_eq!(still_claimed.status, TaskStatus::Claimed);
        assert_eq!(
            still_claimed.claim_id.as_deref(),
            Some(second.claim_id.as_str())
        );

        assert!(
            store
                .mark_excluded_for_claim("schema:0", &second.claim_id)
                .expect("current exclusion")
        );
        let excluded = store
            .get_task("schema:0")
            .expect("get task")
            .expect("task exists");
        assert_eq!(excluded.status, TaskStatus::Excluded);
        assert_eq!(excluded.claim_id, None);
    }

    #[test]
    fn lease_ttl_and_batch_limit_are_validated() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
            .expect("enqueue");

        let zero_ttl = store
            .claim_batch_at(None, 1, 0, 1_000)
            .expect_err("zero ttl must fail");
        assert!(matches!(zero_ttl, StoreError::InvalidValue(_)));
        let negative_ttl = store
            .claim_batch_at(None, 1, -5, 1_000)
            .expect_err("negative ttl must fail");
        assert!(matches!(negative_ttl, StoreError::InvalidValue(_)));
        let zero_limit = store
            .claim_batch_at(None, 0, 300, 1_000)
            .expect_err("zero limit must fail");
        assert!(matches!(zero_limit, StoreError::InvalidValue(_)));
        let over_max = store
            .claim_batch_at(None, 1, MAX_LEASE_TTL_SECS + 1, 1_000)
            .expect_err("over-max ttl must fail");
        assert!(matches!(over_max, StoreError::InvalidValue(_)));
        let reclaim_negative = store
            .reclaim_stale_claims_at(-1, 1_000)
            .expect_err("negative reclaim ttl must fail");
        assert!(matches!(reclaim_negative, StoreError::InvalidValue(_)));
        let renew_over_max = store
            .renew_claim_at("claim", Some(MAX_LEASE_TTL_SECS + 1), 1_000)
            .expect_err("over-max renew ttl must fail");
        assert!(matches!(renew_over_max, StoreError::InvalidValue(_)));

        let task = store
            .get_task("route:0")
            .expect("get task")
            .expect("task exists");
        assert_eq!(task.status, TaskStatus::Pending);
        assert_eq!(task.claim_id, None);
    }

    #[test]
    fn custom_lease_ttl_is_honoured_by_stale_claims_and_reclaim() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("route:0", TaskKind::Route, "GET /0"))
            .expect("enqueue");

        let claim = store
            .claim_batch_at(Some(TaskKind::Route), 1, 60, 1_000)
            .expect("claim with 60s lease");
        assert_eq!(claim.tasks.len(), 1);
        let claimed_id = claim.tasks[0].id.clone();
        assert_eq!(claim.tasks[0].lease_secs, 60);

        // A later caller using the default 300s lease must still honour the
        // row's persisted 60s lease: not stale at +59s.
        let early = store
            .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_059)
            .expect("early claim");
        assert!(early.tasks.is_empty());
        assert_eq!(
            store
                .reclaim_stale_claims_at(300, 1_059)
                .expect("early reclaim"),
            0
        );

        // At +60s the 60s lease is stale even with a 300s caller lease.
        let expired = store
            .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_060)
            .expect("reclaim custom lease");
        assert_eq!(expired.tasks.len(), 1);
        assert_eq!(expired.tasks[0].id, claimed_id);
        assert_ne!(expired.claim_id, claim.claim_id);
        assert_eq!(expired.tasks[0].lease_secs, 300);

        // Explicit reclaim uses the persisted per-row lease as well.
        let (_dir2, mut store2) = open_temp_store();
        store2
            .enqueue_task(&Task::pending("route:1", TaskKind::Route, "GET /1"))
            .expect("enqueue second");
        let other = store2
            .claim_batch_at(Some(TaskKind::Route), 1, 60, 2_000)
            .expect("claim second with 60s lease");
        assert_eq!(other.tasks.len(), 1);
        assert_eq!(
            store2
                .reclaim_stale_claims_at(300, 2_059)
                .expect("early reclaim second"),
            0
        );
        assert_eq!(
            store2
                .reclaim_stale_claims_at(300, 2_060)
                .expect("stale reclaim second"),
            1
        );
        let reclaimed = store2
            .get_task(&other.tasks[0].id)
            .expect("get second")
            .expect("second exists");
        assert_eq!(reclaimed.status, TaskStatus::Pending);
        assert_eq!(reclaimed.claimed_at, None);
        assert_eq!(reclaimed.lease_secs, DEFAULT_LEASE_TTL_SECS);
    }

    #[test]
    fn stage_fragment_refreshes_claim_lease_with_persisted_ttl() {
        let (_dir, mut store) = open_temp_store();
        let task_id = "route:POST /api/runs";
        let other_id = "route:POST /api/other";
        store
            .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
            .expect("enqueue");
        store
            .enqueue_task(&Task::pending(other_id, TaskKind::Route, "POST /api/other"))
            .expect("enqueue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Route), 2, 120, 1_000)
            .expect("claim");
        assert_eq!(batch.tasks.len(), 2);
        let fragment = VerifiedFragment {
            task_id: task_id.to_owned(),
            kind: "route".to_owned(),
            target_key: "POST /api/runs".to_owned(),
            fragment_json: r#"{"kind":"route"}"#.to_owned(),
            evidence_json: r#"{"operation":"cited"}"#.to_owned(),
            kept_element_count: 1,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        let drops = vec![DropRecord::new(
            task_id,
            "statusCode",
            "/paths/~1api~1runs/post/responses/200",
            "snippetMismatch",
            "{}",
            format_timestamp(1_000),
        )];

        let outcome = store
            .stage_fragment_at(&fragment, &drops, task_id, &batch.claim_id, 1_100)
            .expect("stage at +100s");
        assert_eq!(outcome.lease_expires_at, format_timestamp(1_220));
        let still_claimed = store
            .get_task(task_id)
            .expect("get task")
            .expect("task exists");
        assert_eq!(still_claimed.status, TaskStatus::Claimed);
        assert_eq!(
            still_claimed.claimed_at.as_deref(),
            Some(format_timestamp(1_100).as_str())
        );
        assert_eq!(still_claimed.lease_secs, 120);
        // Co-claimed batch rows are also refreshed under the same claim id.
        let sibling = store
            .get_task(other_id)
            .expect("get sibling")
            .expect("sibling exists");
        assert_eq!(
            sibling.claimed_at.as_deref(),
            Some(format_timestamp(1_100).as_str())
        );

        // The original expiry (+1120s) no longer reclaims the task; the new
        // expiry (+1220s) does.
        assert!(
            store
                .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_199)
                .expect("before refreshed expiry")
                .tasks
                .is_empty()
        );
        let reclaimed = store
            .claim_batch_at(Some(TaskKind::Route), 2, 300, 1_220)
            .expect("at refreshed expiry");
        assert_eq!(reclaimed.tasks.len(), 2);
    }

    #[test]
    fn submit_fragment_refreshes_lease_expiry_and_returns_it() {
        let (_dir, mut store) = open_temp_store();
        let task_id = "schema:RunSummary";
        store
            .enqueue_task(&Task::pending(task_id, TaskKind::Schema, "RunSummary"))
            .expect("enqueue");
        let batch = store.claim_batch_at(None, 1, 120, 1_000).expect("claim");
        let fragment = VerifiedFragment {
            task_id: task_id.to_owned(),
            kind: "schema".to_owned(),
            target_key: "RunSummary".to_owned(),
            fragment_json: r#"{"kind":"schema"}"#.to_owned(),
            evidence_json: r#"{"kept":[]}"#.to_owned(),
            kept_element_count: 1,
            updated_at: format_timestamp(1_100),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        let outcome = store
            .submit_fragment_at(&fragment, &[], task_id, &batch.claim_id, 1_100)
            .expect("submit at +100s");
        assert_eq!(outcome.lease_expires_at, format_timestamp(1_220));
        assert_eq!(outcome.drops_appended, 0);
        let done = store
            .get_task(task_id)
            .expect("get task")
            .expect("task exists");
        assert_eq!(done.status, TaskStatus::Done);
    }

    #[test]
    fn renew_claim_refreshes_tasks_and_validates_active_claim() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("schema:A", TaskKind::Schema, "A"))
            .expect("enqueue A");
        store
            .enqueue_task(&Task::pending("schema:B", TaskKind::Schema, "B"))
            .expect("enqueue B");
        let batch = store
            .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_000)
            .expect("claim");
        assert_eq!(batch.tasks.len(), 2);

        let renewal = store
            .renew_claim_at(&batch.claim_id, Some(120), 1_050)
            .expect("renew claim");
        assert_eq!(renewal.claim_id, batch.claim_id);
        assert_eq!(renewal.task_ids, vec!["schema:A", "schema:B"]);
        assert_eq!(renewal.claimed_at, format_timestamp(1_050));
        assert_eq!(renewal.lease_ttl_secs, 120);
        assert_eq!(renewal.lease_expires_at, format_timestamp(1_170));
        let task = store
            .get_task("schema:A")
            .expect("get A")
            .expect("A exists");
        assert_eq!(
            task.claimed_at.as_deref(),
            Some(format_timestamp(1_050).as_str())
        );
        assert_eq!(task.lease_secs, 120);

        // Renewal without a new lease keeps the persisted 120s lease.
        let keep = store
            .renew_claim_at(&batch.claim_id, None, 1_100)
            .expect("renew keep lease");
        assert_eq!(keep.lease_ttl_secs, 120);
        assert_eq!(keep.lease_expires_at, format_timestamp(1_220));
        assert!(
            store
                .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_219)
                .expect("before expiry")
                .tasks
                .is_empty()
        );
        let reclaimed = store
            .claim_batch_at(Some(TaskKind::Schema), 2, 300, 1_220)
            .expect("at expiry");
        assert_eq!(reclaimed.tasks.len(), 2);

        // The old claim id no longer renews after reclaim.
        let err = store
            .renew_claim_at(&batch.claim_id, None, 1_221)
            .expect_err("reclaimed claim");
        assert!(matches!(
            err,
            StoreError::ClaimNotActive { ref claim_id } if claim_id == &batch.claim_id
        ));
        let unknown = store
            .renew_claim_at("claim-does-not-exist", None, 1_221)
            .expect_err("unknown claim");
        assert!(matches!(unknown, StoreError::ClaimNotActive { .. }));

        // An expired lease that has not been reclaimed yet is also inactive
        // for renewal.
        store
            .enqueue_task(&Task::pending("schema:C", TaskKind::Schema, "C"))
            .expect("enqueue C");
        let expiring = store
            .claim_batch_at(Some(TaskKind::Schema), 1, 60, 2_000)
            .expect("claim C");
        assert_eq!(
            store
                .renew_claim_at(&expiring.claim_id, None, 2_059)
                .expect("renew before expiry")
                .lease_ttl_secs,
            60
        );
        let expired = store
            .renew_claim_at(&expiring.claim_id, Some(300), 2_119)
            .expect_err("expired claim cannot renew");
        assert!(matches!(expired, StoreError::ClaimNotActive { .. }));
    }

    #[test]
    fn submit_fragment_commits_atomically_and_rolls_back_on_error() {
        let (_dir, mut store) = open_temp_store();
        let task_id = "route:POST /api/runs";
        store
            .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
            .expect("enqueue");
        let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
        assert_eq!(batch.tasks.len(), 1);

        let fragment = VerifiedFragment {
            task_id: task_id.to_owned(),
            kind: "route".to_owned(),
            target_key: "POST /api/runs".to_owned(),
            fragment_json: r#"{"kind":"route"}"#.to_owned(),
            evidence_json: r#"{"operation":"cited"}"#.to_owned(),
            kept_element_count: 2,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        let drops = vec![
            DropRecord::new(
                task_id,
                "param",
                "/paths/~1api~1runs/post/parameters/0",
                "missing_anchor",
                "{}",
                format_timestamp(1_000),
            ),
            DropRecord::new(
                task_id,
                "header",
                "/paths/~1api~1runs/post/responses/200/headers/x-trace",
                "identifier_not_found",
                "{}",
                format_timestamp(1_000),
            ),
        ];

        let err = store
            .submit_fragment(&fragment, &drops, task_id, "wrong-claim")
            .expect_err("wrong claim must roll back");
        assert!(matches!(err, StoreError::InvalidValue(_)));
        assert_eq!(
            store
                .get_verified_fragment(task_id)
                .expect("get fragment after rollback"),
            None
        );
        assert_eq!(store.count_drops().expect("drops after rollback"), 0);
        let still_claimed = store
            .get_task(task_id)
            .expect("get task")
            .expect("task exists");
        assert_eq!(still_claimed.status, TaskStatus::Claimed);

        let mismatch = store
            .submit_fragment(&fragment, &drops, "route:other", &batch.claim_id)
            .expect_err("mismatched task id must fail");
        assert!(matches!(mismatch, StoreError::InvalidValue(_)));
        assert_eq!(store.count_drops().expect("drops after mismatch"), 0);

        let outcome = store
            .submit_fragment(&fragment, &drops, task_id, &batch.claim_id)
            .expect("atomic submit");
        assert_eq!(outcome.task_id, task_id);
        assert_eq!(outcome.drops_appended, 2);
        assert_eq!(
            store.get_verified_fragment(task_id).expect("get fragment"),
            Some(fragment)
        );
        assert_eq!(store.count_drops().expect("drops"), 2);
        let done = store
            .get_task(task_id)
            .expect("get task")
            .expect("task exists");
        assert_eq!(done.status, TaskStatus::Done);
        assert_eq!(done.claim_id, None);
    }

    #[test]
    fn stage_fragment_persists_partial_evidence_and_keeps_the_lease() {
        let (_dir, mut store) = open_temp_store();
        let task_id = "route:POST /api/runs";
        store
            .enqueue_task(&Task::pending(task_id, TaskKind::Route, "POST /api/runs"))
            .expect("enqueue");
        let batch = store.claim_batch_at(None, 1, 300, 1_000).expect("claim");
        let fragment = VerifiedFragment {
            task_id: task_id.to_owned(),
            kind: "route".to_owned(),
            target_key: "POST /api/runs".to_owned(),
            fragment_json: r#"{"kind":"route"}"#.to_owned(),
            evidence_json: r#"{"operation":"cited"}"#.to_owned(),
            kept_element_count: 1,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        let drops = vec![DropRecord::new(
            task_id,
            "statusCode",
            "/paths/~1api~1runs/post/responses/200",
            "snippetMismatch",
            "{}",
            format_timestamp(1_000),
        )];

        // A wrong claim rolls the staging back completely.
        let err = store
            .stage_fragment(&fragment, &drops, task_id, "wrong-claim")
            .expect_err("wrong claim must roll back");
        assert!(matches!(err, StoreError::InvalidValue(_)));
        assert_eq!(
            store
                .get_verified_fragment(task_id)
                .expect("get fragment after rollback"),
            None
        );
        assert_eq!(store.count_drops().expect("drops after rollback"), 0);

        // Staging under the live claim stores the partial fragment and drop
        // but leaves the task claimed under its lease.
        let outcome = store
            .stage_fragment(&fragment, &drops, task_id, &batch.claim_id)
            .expect("stage partial fragment");
        assert_eq!(outcome.task_id, task_id);
        assert_eq!(outcome.drops_appended, 1);
        assert_eq!(
            store.get_verified_fragment(task_id).expect("get fragment"),
            Some(fragment.clone())
        );
        assert_eq!(store.count_drops().expect("drops"), 1);
        let still_claimed = store
            .get_task(task_id)
            .expect("get task")
            .expect("task exists");
        assert_eq!(still_claimed.status, TaskStatus::Claimed);
        assert_eq!(
            still_claimed.claim_id.as_deref(),
            Some(batch.claim_id.as_str())
        );
        assert!(still_claimed.claimed_at.is_some());

        // Staging may also be attributed to a different claimed task than the
        // fragment's canonical task (the requeue-completion path).
        let requeue_id = "requeue:POST /api/runs";
        store
            .enqueue_task(&Task::pending(
                requeue_id,
                TaskKind::Requeue,
                "POST /api/runs",
            ))
            .expect("enqueue requeue");
        let requeue_batch = store
            .claim_batch_at(None, 1, 300, 1_100)
            .expect("claim requeue");
        let outcome = store
            .stage_fragment(&fragment, &drops, requeue_id, &requeue_batch.claim_id)
            .expect("stage for requeue task");
        assert_eq!(outcome.task_id, requeue_id);
        assert_eq!(
            store
                .get_task(requeue_id)
                .expect("get requeue")
                .expect("requeue exists")
                .status,
            TaskStatus::Claimed
        );
    }

    #[test]
    fn concurrent_claimers_never_double_claim() {
        let dir = tempdir().expect("tempdir");
        let path = {
            let mut store = Store::open_workspace(dir.path()).expect("open workspace");
            enqueue_n(&mut store, "route", TaskKind::Route, 24);
            store.path().to_path_buf()
        };

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let path = path.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(thread::spawn(move || {
                let mut store = Store::open(&path).expect("thread store");
                barrier.wait();
                let mut claimed = Vec::new();
                loop {
                    let batch = store
                        .claim_batch_at(None, 4, 300, 10_000)
                        .expect("concurrent claim");
                    if batch.tasks.is_empty() {
                        break;
                    }
                    for task in batch.tasks {
                        assert_eq!(task.status, TaskStatus::Claimed);
                        claimed.push(task.id);
                    }
                }
                claimed
            }));
        }

        let mut all_claimed = Vec::new();
        for handle in handles {
            all_claimed.extend(handle.join().expect("thread join"));
        }

        assert_eq!(all_claimed.len(), 24);
        let unique: HashSet<&str> = all_claimed.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), 24);

        let store = Store::open(&path).expect("verify store");
        let claimed_tasks = store
            .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Claimed))
            .expect("list claimed");
        assert_eq!(claimed_tasks.len(), 24);
        assert!(
            store
                .list_tasks(Some(TaskKind::Route), Some(TaskStatus::Pending))
                .expect("list pending")
                .is_empty()
        );
    }

    #[test]
    fn verified_fragments_upsert_and_query() {
        let (_dir, mut store) = open_temp_store();
        let first = VerifiedFragment {
            task_id: "route:POST /api/runs".to_owned(),
            kind: "route".to_owned(),
            target_key: "POST /api/runs".to_owned(),
            fragment_json: r#"{"kind":"route"}"#.to_owned(),
            evidence_json: r#"{"operation":"cited"}"#.to_owned(),
            kept_element_count: 2,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        store
            .upsert_verified_fragment(&first)
            .expect("insert fragment");
        assert_eq!(
            store
                .get_verified_fragment("route:POST /api/runs")
                .expect("get fragment"),
            Some(first.clone())
        );

        let mut second = first.clone();
        second.fragment_json = r#"{"kind":"route","v":2}"#.to_owned();
        second.kept_element_count = 3;
        second.updated_at = format_timestamp(2_000);
        store
            .upsert_verified_fragment(&second)
            .expect("update fragment");
        assert_eq!(store.count_verified_fragments().expect("fragment rows"), 1);
        assert_eq!(
            store
                .count_verified_fragments_for_task("route:POST /api/runs")
                .expect("task fragment rows"),
            1
        );
        assert_eq!(
            store
                .count_verified_fragments_for_task("missing")
                .expect("missing fragment rows"),
            0
        );
        assert_eq!(store.count_kept_elements().expect("kept elements"), 3);
        assert_eq!(
            store
                .count_kept_elements_for_task("route:POST /api/runs")
                .expect("task kept elements"),
            3
        );
        assert_eq!(
            store
                .count_kept_elements_for_task("missing")
                .expect("missing kept elements"),
            0
        );
        assert_eq!(
            store
                .get_verified_fragment("route:POST /api/runs")
                .expect("get fragment"),
            Some(second)
        );
        assert_eq!(
            store
                .get_verified_fragment("missing")
                .expect("missing fragment"),
            None
        );
    }

    #[test]
    fn drops_are_append_only_and_support_conservation_counts() {
        let (_dir, mut store) = open_temp_store();

        let fragment = VerifiedFragment {
            task_id: "route:POST /api/runs".to_owned(),
            kind: "route".to_owned(),
            target_key: "POST /api/runs".to_owned(),
            fragment_json: r#"{"kind":"route","parameters":[1,2],"responses":{"200":{}}}"#
                .to_owned(),
            evidence_json: r#"{"operation":"cited","param:0":"cited","response:200":"cited"}"#
                .to_owned(),
            kept_element_count: 3,
            updated_at: format_timestamp(1_000),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        };
        store
            .upsert_verified_fragment(&fragment)
            .expect("store kept fragment");

        let first = DropRecord::new(
            "route:POST /api/runs",
            "param",
            "/paths/~1api~1runs/post/parameters/0",
            "missing_anchor",
            r#"{"file":"src/server.rs","start_line":10}"#,
            format_timestamp(1_000),
        );
        let second = DropRecord::new(
            "route:POST /api/runs",
            "status_code",
            "/paths/~1api~1runs/post/responses/418",
            "status_symbol_mismatch",
            r#"{"file":"src/server.rs","start_line":20}"#,
            format_timestamp(1_001),
        );
        let other = DropRecord::new(
            "schema:RunSummary",
            "field",
            "/components/schemas/RunSummary/properties/seed",
            "identifier_not_found",
            r#"{"file":"src/domain.rs","start_line":122}"#,
            format_timestamp(1_002),
        );

        let id1 = store.append_drop(&first).expect("append first drop");
        let id2 = store.append_drop(&second).expect("append second drop");
        let id3 = store.append_drop(&other).expect("append other drop");
        assert!(id2 > id1);
        assert!(id3 > id2);

        assert_eq!(store.count_drops().expect("count drops"), 3);
        assert_eq!(
            store
                .count_drops_for_task("route:POST /api/runs")
                .expect("count task drops"),
            2
        );
        let task_drops = store
            .list_drops_for_task("route:POST /api/runs")
            .expect("list task drops");
        assert_eq!(task_drops.len(), 2);
        assert_eq!(task_drops[0].id, Some(id1));
        assert_eq!(task_drops[0].drop_reason, "missing_anchor");
        assert_eq!(task_drops[1].id, Some(id2));

        // One fragment row carries three kept elements; proposed = kept + dropped.
        assert_eq!(
            store
                .count_verified_fragments_for_task("route:POST /api/runs")
                .expect("route fragment rows"),
            1
        );
        assert_eq!(
            store
                .count_verified_fragments_for_task("schema:RunSummary")
                .expect("schema fragment rows"),
            0
        );
        let kept_elements = store.count_kept_elements().expect("kept elements");
        assert_eq!(kept_elements, 3);
        assert_eq!(
            store
                .count_kept_elements_for_task("route:POST /api/runs")
                .expect("route kept elements"),
            3
        );
        assert_eq!(
            store
                .count_kept_elements_for_task("schema:RunSummary")
                .expect("schema kept elements"),
            0
        );
        let dropped = store.count_drops().expect("dropped count");
        assert_eq!(dropped, 3);
        let proposed = 3 + 3;
        assert_eq!(proposed, kept_elements + dropped);

        // Append-only triggers reject mutation, deletion, and INSERT OR REPLACE.
        let update_err = store
            .conn
            .execute(
                "UPDATE drops SET drop_reason = 'tampered' WHERE id = ?1",
                params![id1],
            )
            .expect_err("update must fail");
        assert!(
            update_err
                .to_string()
                .contains("drops table is append-only")
        );
        let delete_err = store
            .conn
            .execute("DELETE FROM drops WHERE id = ?1", params![id1])
            .expect_err("delete must fail");
        assert!(
            delete_err
                .to_string()
                .contains("drops table is append-only")
        );

        let replace_err = store
            .conn
            .execute(
                "INSERT OR REPLACE INTO drops (
                     id, task_id, element_kind, pointer, drop_reason, citation_json, created_at
                 ) VALUES (?1, 'schema:RunSummary', 'field', '/x', 'replaced', '{}', ?2)",
                params![id1, format_timestamp(1_003)],
            )
            .expect_err("INSERT OR REPLACE must fail");
        assert!(
            replace_err
                .to_string()
                .contains("drops table is append-only")
        );

        assert_eq!(store.count_drops().expect("count drops"), 3);
        let all = store.list_drops().expect("list all drops");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].task_id, "route:POST /api/runs");
    }

    #[test]
    fn probe_runs_insert_finish_and_update() {
        let (_dir, mut store) = open_temp_store();
        let run = ProbeRun {
            id: None,
            base_url: "http://127.0.0.1:8080".to_owned(),
            started_at: format_timestamp(2_000),
            finished_at: None,
            summary_json: None,
        };
        let id = store.insert_probe_run(&run).expect("insert probe run");
        assert_eq!(id, 1);
        let stored = store
            .get_probe_run(id)
            .expect("get probe run")
            .expect("probe run exists");
        assert_eq!(stored.finished_at, None);
        assert_eq!(stored.base_url, "http://127.0.0.1:8080");

        assert!(
            store
                .finish_probe_run(
                    id,
                    &format_timestamp(2_100),
                    Some(r#"{"steps":3,"confirmed":2,"mismatch":1}"#)
                )
                .expect("finish probe run")
        );
        let finished = store
            .get_probe_run(id)
            .expect("get finished run")
            .expect("exists");
        assert_eq!(
            finished.finished_at.as_deref(),
            Some(format_timestamp(2_100).as_str())
        );
        assert_eq!(
            finished.summary_json.as_deref(),
            Some(r#"{"steps":3,"confirmed":2,"mismatch":1}"#)
        );

        let mut updated = finished.clone();
        updated.base_url = "http://localhost:9090".to_owned();
        updated.summary_json = Some(r#"{"steps":4}"#.to_owned());
        assert!(store.update_probe_run(&updated).expect("update probe run"));
        assert_eq!(store.get_probe_run(id).expect("get updated"), Some(updated));

        let mut missing = run.clone();
        missing.id = Some(999);
        assert!(!store.update_probe_run(&missing).expect("missing update"));
        assert!(
            !store
                .finish_probe_run(999, &format_timestamp(2_200), None)
                .expect("missing finish")
        );
        assert_eq!(store.list_probe_runs().expect("list probe runs").len(), 1);
    }

    #[test]
    fn timestamps_are_fixed_width_iso8601_utc() {
        assert_eq!(format_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_timestamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_timestamp(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_timestamp(-1), "1969-12-31T23:59:59Z");
    }
    #[test]
    fn long_custom_lease_is_not_reclaimed_by_default_ttl() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("route:long", TaskKind::Route, "GET /long"))
            .expect("enqueue");
        let claim = store
            .claim_batch_at(Some(TaskKind::Route), 1, 600, 1_000)
            .expect("claim 600s");
        assert_eq!(claim.tasks[0].lease_secs, 600);

        // A caller with the default 300s lease must not reclaim at +300/+301.
        for now in [1_300, 1_301] {
            let early = store
                .claim_batch_at(Some(TaskKind::Route), 1, 300, now)
                .expect("early claim");
            assert!(early.tasks.is_empty(), "reclaimed at {now}");
        }
        // At its own expiry it is stale.
        let expired = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_600)
            .expect("reclaim at expiry");
        assert_eq!(expired.tasks.len(), 1);
        assert_eq!(expired.tasks[0].id, "route:long");
    }

    #[test]
    fn backwards_clock_does_not_shorten_lease() {
        let (_dir, mut store) = open_temp_store();
        store
            .enqueue_task(&Task::pending("route:clock", TaskKind::Route, "GET /clock"))
            .expect("enqueue");
        let claim = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_000)
            .expect("claim");
        let claim_id = claim.claim_id.clone();

        // Clock steps back: renew must keep the later stored claimed_at.
        let renewal = store
            .renew_claim_at(&claim_id, None, 900)
            .expect("renew with backwards clock");
        assert_eq!(renewal.claimed_at, "1970-01-01T00:16:40Z");
        assert_eq!(renewal.lease_expires_at, "1970-01-01T00:21:40Z");

        // Same for a refresh under an active claim.
        store
            .with_transaction(|tx| tx.refresh_claim_lease(&claim_id, 800))
            .expect("refresh");
        let task = store.get_task("route:clock").expect("get").expect("task");
        assert_eq!(task.claimed_at.as_deref(), Some("1970-01-01T00:16:40Z"));
        let early = store
            .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_299)
            .expect("not stale");
        assert!(early.tasks.is_empty());
    }
}
