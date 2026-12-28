//! Store errors, persisted record types, status enums, and timestamp helpers.

use super::*;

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
pub(super) fn lease_anchor(now_secs: i64, claimed_at: Option<&str>) -> i64 {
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
pub(super) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
