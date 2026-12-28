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

mod claims;
mod schema;
mod sql;
mod transactions;
mod types;

pub use schema::backup_workspace_read_only;
use sql::*;
use types::*;
pub use types::{
    CapturedExample, ClaimBatch, ClaimRenewal, DropRecord, Meta, ProbeRun, StoreError,
    SubmitOutcome, Task, TaskKind, TaskStatus, VerifiedFragment, format_timestamp, parse_timestamp,
    timestamp_plus_secs, unix_now,
};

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

/// SQLite-backed workspace state store.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    path: PathBuf,
}

/// Transaction-scoped store operations used by [`Store::with_transaction`].
///
/// Methods execute on the enclosing transaction and never commit or roll back
/// on their own.
pub struct StoreTx<'a> {
    tx: rusqlite::Transaction<'a>,
}

#[cfg(test)]
mod tests;
