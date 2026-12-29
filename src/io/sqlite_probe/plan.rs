//! Declarative TOML probe plan for cross-runtime SQLite verification
//! (issue #221).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::sqlite_contract::SqliteLedgerMatchMode;

use super::runner::SqliteProbeError;

/// Current SQLite probe plan schema version.
pub const SQLITE_PROBE_PLAN_VERSION: &str = "1.0";

const fn default_timeout_secs() -> u64 {
    30
}

fn default_db_name() -> String {
    "store.db".to_owned()
}

const fn default_true() -> bool {
    true
}

/// One runtime command executed as a direct argv array (NO `sh -c`).
///
/// The placeholder `{db}` in any argument is substituted with the isolated
/// SQLite database file path. `NASCA_SQLITE_DB` and `NASCA_SQLITE_ROLE`
/// (`writer` or `reader`) are also provided in the process environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteRuntimeCommand {
    /// Non-empty executable + arguments vector.
    pub argv: Vec<String>,
    /// Optional extra environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// One SQL query checked across both runtimes' databases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteProbeQuery {
    /// Human-readable query identifier.
    pub name: String,
    /// SQL `SELECT` query executed read-only against the SQLite DB.
    pub sql: String,
    /// Whether rows must match identically across A and B (default `true`).
    #[serde(default = "default_true")]
    pub expect_rows_match: bool,
}

/// Declarative TOML plan for cross-runtime SQLite write-A / read-B verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteProbePlan {
    /// Plan format version (`"1.0"`).
    pub version: String,
    /// Optional path to a registered `SqliteContractDoc` JSON file.
    #[serde(default)]
    pub contract: Option<PathBuf>,
    /// Database filename created inside the isolated temp directory.
    #[serde(default = "default_db_name")]
    pub db_name: String,
    /// Optional explicit migration ledger table name.
    #[serde(default)]
    pub ledger_table: Option<String>,
    /// Optional explicit migration ledger version column name.
    #[serde(default)]
    pub ledger_version_col: Option<String>,
    /// Optional explicit migration ledger applied_at column name.
    #[serde(default)]
    pub ledger_applied_at_col: Option<String>,
    /// Migration ledger comparison mode (`exact` or `prefix`).
    #[serde(default)]
    pub ledger_mode: SqliteLedgerMatchMode,
    /// Also run reverse B-write / A-read verification (default `false`).
    #[serde(default)]
    pub verify_reverse: bool,
    /// Enforce connection-scoped PRAGMAs (`synchronous`, `foreign_keys`,
    /// `busy_timeout`) on the read-only inspection connection as well as
    /// DB-header `journal_mode`.
    #[serde(default)]
    pub strict_connection_pragmas: bool,
    /// Per-command execution timeout in seconds.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Runtime A argv command (e.g. original Go implementation).
    pub runtime_a: SqliteRuntimeCommand,
    /// Runtime B argv command (e.g. ported Blood/Rust implementation).
    pub runtime_b: SqliteRuntimeCommand,
    /// Read-only verification queries run after writes.
    #[serde(default)]
    pub queries: Vec<SqliteProbeQuery>,
}

impl SqliteProbePlan {
    /// Validate plan invariants before launching any subprocess.
    pub fn validate(&self) -> Result<(), SqliteProbeError> {
        if self.version != SQLITE_PROBE_PLAN_VERSION {
            return Err(SqliteProbeError::InvalidPlan(format!(
                "unsupported plan version {:?} (expected {SQLITE_PROBE_PLAN_VERSION:?})",
                self.version
            )));
        }
        if self.db_name.trim().is_empty()
            || self.db_name.contains('/')
            || self.db_name.contains('\\')
            || self.db_name.contains("..")
        {
            return Err(SqliteProbeError::InvalidPlan(format!(
                "invalid db_name {:?}: must be a simple filename",
                self.db_name
            )));
        }
        if self.timeout_secs == 0 {
            return Err(SqliteProbeError::InvalidPlan(
                "timeout_secs must be >= 1".to_owned(),
            ));
        }
        if self.runtime_a.argv.is_empty() || self.runtime_a.argv[0].trim().is_empty() {
            return Err(SqliteProbeError::InvalidPlan(
                "runtime_a.argv must be non-empty".to_owned(),
            ));
        }
        if self.runtime_b.argv.is_empty() || self.runtime_b.argv[0].trim().is_empty() {
            return Err(SqliteProbeError::InvalidPlan(
                "runtime_b.argv must be non-empty".to_owned(),
            ));
        }
        for (i, q) in self.queries.iter().enumerate() {
            if q.name.trim().is_empty() || q.sql.trim().is_empty() {
                return Err(SqliteProbeError::InvalidPlan(format!(
                    "queries[{i}] must have non-empty name and sql"
                )));
            }
        }
        Ok(())
    }
}

/// Load and validate a TOML [`SqliteProbePlan`] from disk.
pub fn load_sqlite_probe_plan(path: &Path) -> Result<SqliteProbePlan, SqliteProbeError> {
    let raw = fs::read_to_string(path).map_err(|err| SqliteProbeError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    let plan: SqliteProbePlan = toml::from_str(&raw).map_err(|err| {
        SqliteProbeError::InvalidPlan(format!("failed to parse {}: {err}", path.display()))
    })?;
    plan.validate()?;
    Ok(plan)
}
