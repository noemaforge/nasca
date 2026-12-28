use crate::app::{AppError, GitExcludeStatus};
use crate::io::store::{MAX_LEASE_TTL_SECS, MIN_LEASE_TTL_SECS, StoreError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Structured result of `nasca init --json`.
///
/// `App::init` returns the live [`App`] handle rather than a serializable
/// summary, so the CLI projects the pinned workspace metadata into this
/// stable JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitResult {
    /// Canonical repository root.
    pub repo_root: PathBuf,
    /// Path of the workspace SQLite database (`.nasca/state.db`).
    pub workspace_path: PathBuf,
    /// Git commit SHA pinned in workspace metadata (the preserved old pin on
    /// un-repinned drift; empty outside a git repo).
    pub git_commit: String,
    /// Previously stored pin before this init run (null on first init).
    pub previous_commit: Option<String>,
    /// Current git `HEAD` observed during this init run.
    pub current_commit: String,
    /// Whether the existing workspace was pinned at a commit different from
    /// current `HEAD`.
    pub drifted: bool,
    /// Whether this run accepted the new `HEAD` (only with `--repin`).
    pub repinned: bool,
    /// Adapter ids detected for the repository.
    pub adapters: Vec<String>,
    /// Creation timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub created_at: String,
    /// Whether `.nasca/` was added to the git `info/exclude` file.
    pub git_exclude: GitExcludeStatus,
    /// How the root relates to the enclosing git work tree: `top_level`,
    /// `subdirectory` (a tracked directory of a larger repository, with its
    /// `prefix`), `untracked` (inside a repository that tracks nothing under
    /// it: no commit is pinned), `not_a_repository`, or `unavailable`.
    pub git_location: crate::io::git_repo::GitLocation,
}

/// Runtime (non-usage) CLI failure with a stable machine-readable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// Stable snake_case error kind for `--json` stderr payloads.
    pub code: &'static str,
    /// Human-readable message (never includes submitted payloads/secrets).
    pub message: String,
    /// Process exit code for this error (default `1`; bad input may use `2`).
    pub(super) exit_code: i32,
}

impl CliError {
    /// Construct a CLI error with the given code and message (exit code `1`).
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self::with_exit_code(code, message, 1)
    }

    /// Construct a CLI error with an explicit process exit code.
    pub fn with_exit_code(code: &'static str, message: impl Into<String>, exit_code: i32) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code,
        }
    }

    /// Process exit code for this error (`1` by default; `2` for bad input).
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

impl From<AppError> for CliError {
    fn from(err: AppError) -> Self {
        let code = match &err {
            AppError::Store(_) => "store_error",
            AppError::Io(_) => "io_error",
            AppError::Json(_) => "json_error",
            AppError::Payload(_) => "payload_error",
            AppError::Adapter(_) => "adapter_error",
            AppError::InvalidGlobPattern { .. } => "invalid_glob_pattern",
            AppError::WorkspaceNotOpen { .. } => "workspace_not_open",
            AppError::Emit(_) => "emit_error",
            AppError::SecurityRules(err) => err.code(),
            AppError::Citation(_) => "citation_error",
            AppError::TaskNotFound { .. } => "task_not_found",
            AppError::TaskNotClaimed { .. } => "task_not_claimed",
            AppError::ClaimNotActive { .. } => "claim_not_active",
            AppError::SourceKindMismatch { .. } => "source_kind_mismatch",
            AppError::EnumMismatch { .. } => "enum_mismatch",
            AppError::InvalidStoredFragment { .. } => "invalid_stored_fragment",
            AppError::TaskRetired { .. } => "task_retired",
            AppError::RegisterRoute(_) => "register_route_error",
            AppError::Probe(_) => "probe_error",
            AppError::ProbeRun(_) => "probe_run_error",
            AppError::Check(_) => "check_error",
            AppError::StaleCitations { .. } => "stale_citations",
            AppError::ConcurrentModification { .. } => "concurrent_modification",
            AppError::ForeignOutput { .. } => "foreign_output",
            AppError::InvalidServerUrl { .. } => "invalid_server_url",
            AppError::BlankAssembleMetadata { .. } => "invalid_arguments",
            AppError::OutputExists { .. } => "output_exists",
            AppError::RefreshBaseMissing { .. } => "refresh_base_missing",
            AppError::InvalidGitRef { .. } => "invalid_git_ref",
            AppError::RepoRootUntracked(err) => err.code(),
            AppError::Git { .. } => "git_error",
        };
        Self::new(code, err.to_string())
    }
}

impl From<StoreError> for CliError {
    fn from(err: StoreError) -> Self {
        Self::from(AppError::from(err))
    }
}

impl From<std::io::Error> for CliError {
    fn from(err: std::io::Error) -> Self {
        Self::new("io_error", err.to_string())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::new("json_error", err.to_string())
    }
}

/// Parse a `--batch` value, rejecting zero and non-integers as clap usage
/// errors (exit code 2).
pub(super) fn parse_batch(value: &str) -> Result<usize, String> {
    let batch: usize = value
        .parse()
        .map_err(|_| format!("invalid batch size {value:?}: expected an integer >= 1"))?;
    if batch == 0 {
        return Err("batch size must be at least 1".to_owned());
    }
    Ok(batch)
}

/// Parse a query `--limit` value, rejecting zero and non-integers as clap
/// usage errors (exit code 2). Values above 200 are clamped by the query.
pub(super) fn parse_query_limit(value: &str) -> Result<usize, String> {
    let limit: usize = value
        .parse()
        .map_err(|_| format!("invalid limit {value:?}: expected an integer >= 1"))?;
    if limit == 0 {
        return Err("limit must be at least 1".to_owned());
    }
    Ok(limit)
}

/// Parse a `--lease-secs` value, rejecting zero, out-of-range values
/// (outside `1..=86400`), and non-integers as clap usage errors (exit code 2).
pub(super) fn parse_lease_secs(value: &str) -> Result<i64, String> {
    let secs: i64 = value.parse().map_err(|_| {
        format!(
            "invalid lease duration {value:?}: expected an integer between \
             {MIN_LEASE_TTL_SECS} and {MAX_LEASE_TTL_SECS}"
        )
    })?;
    if !(MIN_LEASE_TTL_SECS..=MAX_LEASE_TTL_SECS).contains(&secs) {
        return Err(format!(
            "lease duration must be between {MIN_LEASE_TTL_SECS} and \
             {MAX_LEASE_TTL_SECS} seconds, got {secs}"
        ));
    }
    Ok(secs)
}

/// Parse a `--timeout-secs` value, rejecting zero and non-integers as clap
/// usage errors (exit code 2).
pub(super) fn parse_timeout_secs(value: &str) -> Result<u64, String> {
    let secs: u64 = value
        .parse()
        .map_err(|_| format!("invalid timeout {value:?}: expected an integer >= 1"))?;
    if secs == 0 {
        return Err("timeout must be at least 1 second".to_owned());
    }
    Ok(secs)
}

/// Resolve the repository root: positional first, then `--repo`, then `.`.
pub(super) fn resolve_repo(global: Option<&Path>, positional: Option<&Path>) -> PathBuf {
    positional
        .or(global)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}
