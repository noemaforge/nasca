//! MCP tool name constants, structured `ToolError`, and path/workspace helpers.

use super::*;

/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_INIT: &str = "nasca_init";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_DISCOVER: &str = "nasca_discover";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_REFRESH: &str = "nasca_refresh";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_NEXT: &str = "nasca_next";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_REGISTER_ROUTE: &str = "nasca_register_route";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_SUBMIT: &str = "nasca_submit";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_RENEW: &str = "nasca_renew";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_ASSEMBLE: &str = "nasca_assemble";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_CHECK: &str = "nasca_check";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_PROBE: &str = "nasca_probe";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_REPORT: &str = "nasca_report";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_EXPLAIN: &str = "nasca_explain";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_FIND_OPERATION: &str = "nasca_find_operation";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_IMPACT: &str = "nasca_impact";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_UNKNOWNS: &str = "nasca_unknowns";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_CHANGES: &str = "nasca_changes";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_EVIDENCE: &str = "nasca_evidence";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_FIND_SCHEMA: &str = "nasca_find_schema";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_USAGES: &str = "nasca_usages";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_CITATIONS: &str = "nasca_citations";

/// All tools advertised by the server, in the order documented in the
/// blueprint (§7) and issue #58, plus `nasca_renew` (issue #87),
/// `nasca_explain` (issue #109), `nasca_refresh` (issue #105), the query
/// tools of issue #130 (`nasca_find_operation`, `nasca_impact`,
/// `nasca_unknowns`, `nasca_changes`, `nasca_evidence`), and the query
/// extensions of issue #144 (`nasca_find_schema`, `nasca_usages`,
/// `nasca_citations`).
pub const TOOL_NAMES: [&str; 20] = [
    TOOL_INIT,
    TOOL_DISCOVER,
    TOOL_REFRESH,
    TOOL_NEXT,
    TOOL_REGISTER_ROUTE,
    TOOL_SUBMIT,
    TOOL_RENEW,
    TOOL_ASSEMBLE,
    TOOL_CHECK,
    TOOL_PROBE,
    TOOL_REPORT,
    TOOL_EXPLAIN,
    TOOL_FIND_OPERATION,
    TOOL_IMPACT,
    TOOL_UNKNOWNS,
    TOOL_CHANGES,
    TOOL_EVIDENCE,
    TOOL_FIND_SCHEMA,
    TOOL_USAGES,
    TOOL_CITATIONS,
];

/// Structured tool error returned as an MCP tool result with `isError: true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    /// Stable snake_case error kind (`invalid_arguments`,
    /// `workspace_not_initialized`, or an [`AppError`] kind).
    pub code: String,
    /// Human-readable message (never includes submitted fragment payloads or
    /// environment secrets).
    pub message: String,
}

impl ToolError {
    /// Construct a structured tool error.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Render the error as the shared CLI/MCP JSON envelope.
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "error": {
                "code": self.code,
                "message": self.message,
            }
        })
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ToolError {}

impl IntoCallToolResult for ToolError {
    fn into_call_tool_result(self) -> Result<CallToolResponse, ErrorData> {
        Ok(CallToolResult::structured_error(self.to_json()).into())
    }
}

/// Map an [`AppError`] to the same stable snake_case codes the CLI `--json`
/// surface uses.
#[must_use]
pub fn app_error_code(err: &AppError) -> &'static str {
    match err {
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
    }
}

impl From<AppError> for ToolError {
    fn from(err: AppError) -> Self {
        Self::new(app_error_code(&err), err.to_string())
    }
}

impl From<crate::io::store::StoreError> for ToolError {
    fn from(err: crate::io::store::StoreError) -> Self {
        Self::from(AppError::from(err))
    }
}

/// Serialize a typed service-layer payload into a structured MCP tool result.
///
/// The JSON value is placed in `structuredContent` and rendered as its
/// compact JSON text in `content[0].text`, so clients reading either
/// representation observe exactly the CLI `--json` payload.
pub fn success_result<T: Serialize>(value: &T) -> Result<CallToolResult, ToolError> {
    let value = serde_json::to_value(value)
        .map_err(|err| ToolError::new("serialization_error", err.to_string()))?;
    Ok(CallToolResult::structured(value))
}

/// Select the program `nasca_check` runs over MCP under the server policy.
///
/// `value` is the caller's `vimanam` argument and `configured` the
/// server-configured binaries (`nasca mcp --vimanam-bin`, then
/// `NASCA_VIMANAM_BIN`), both fixed by the human who started the server.
///
/// - omitted: the first configured binary, else `vimanam`;
/// - exactly `vimanam` ([`DEFAULT_VIMANAM_BIN`]): the default name;
/// - exactly a configured binary: that binary.
///
/// Every other value (another program name, any path, blank) is
/// `invalid_arguments`: the caller cannot choose what program runs.
pub(super) fn select_mcp_vimanam(
    value: Option<&str>,
    configured: &[PathBuf],
) -> Result<PathBuf, ToolError> {
    let Some(value) = value else {
        return Ok(configured
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_VIMANAM_BIN)));
    };
    if value == DEFAULT_VIMANAM_BIN {
        return Ok(PathBuf::from(DEFAULT_VIMANAM_BIN));
    }
    if configured
        .iter()
        .any(|binary| binary.as_os_str() == std::ffi::OsStr::new(value))
    {
        return Ok(PathBuf::from(value));
    }
    Err(ToolError::new(
        "invalid_arguments",
        format!(
            "vimanam over MCP must be omitted, exactly {DEFAULT_VIMANAM_BIN:?}, or exactly the \
             server-configured binary (nasca mcp --vimanam-bin PATH or NASCA_VIMANAM_BIN); \
             got {value:?}"
        ),
    ))
}

pub(super) fn resolve_init_root(
    configured: &Path,
    repo: Option<&str>,
) -> Result<PathBuf, ToolError> {
    match repo {
        Some(repo) => confine_relative_path(configured, repo, "repo"),
        None => Ok(configured.to_path_buf()),
    }
}

/// Confine a caller-supplied path to the configured repository root.
///
/// Rejects empty values, absolute paths, `..` traversal, and symlinks that
/// resolve outside the root. Returns the (non-canonicalized) confined path.
pub(super) fn confine_relative_path(
    configured: &Path,
    value: &str,
    field: &str,
) -> Result<PathBuf, ToolError> {
    if value.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            format!("{field} path must not be empty"),
        ));
    }
    let path = Path::new(value);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(ToolError::new(
            "invalid_arguments",
            format!("{field} must be a relative path inside the configured repository root"),
        ));
    }
    let candidate = configured.join(path);
    let canonical_root =
        std::fs::canonicalize(configured).unwrap_or_else(|_| configured.to_path_buf());
    let absolute_candidate = if candidate.is_absolute() {
        candidate.clone()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&candidate))
            .unwrap_or_else(|_| candidate.clone())
    };
    let canonical_candidate = canonicalize_with_missing_suffix(&absolute_candidate);
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(ToolError::new(
            "invalid_arguments",
            format!("{field} must stay inside the configured repository root"),
        ));
    }
    Ok(candidate)
}

/// Canonicalize `path`, resolving the deepest existing ancestor and appending
/// any not-yet-created trailing components verbatim. This catches escaping
/// symlinks in existing parents while supporting paths that do not exist yet.
pub(super) fn canonicalize_with_missing_suffix(path: &Path) -> PathBuf {
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(mut canonical) = std::fs::canonicalize(cursor) {
            for component in suffix.iter().rev() {
                canonical.push(component);
            }
            return canonical;
        }
        let Some(name) = cursor.file_name() else {
            return path.to_path_buf();
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return path.to_path_buf();
        };
        cursor = parent;
    }
}

pub(super) fn open_existing_workspace(repo_root: &Path) -> Result<App, ToolError> {
    let metadata = std::fs::metadata(repo_root).map_err(|err| {
        ToolError::new(
            "io_error",
            format!("repository root {}: {err}", repo_root.display()),
        )
    })?;
    if !metadata.is_dir() {
        return Err(ToolError::new(
            "io_error",
            format!("repository root {} is not a directory", repo_root.display()),
        ));
    }
    let workspace_path = repo_root.join(".nasca").join("state.db");
    if !workspace_path.is_file() {
        return Err(ToolError::new(
            "workspace_not_initialized",
            format!(
                "workspace at {} is not initialized; run nasca_init first",
                repo_root.display()
            ),
        ));
    }
    App::open(repo_root).map_err(ToolError::from)
}

pub(super) fn init_result_from_app(
    outcome: crate::app::InitOutcome,
) -> Result<InitResult, ToolError> {
    let previous_commit = outcome.previous_commit;
    let current_commit = outcome.current_commit;
    let drifted = outcome.drifted;
    let repinned = outcome.repinned;
    let git_location = outcome.git_location;
    let app = outcome.app;
    let repo_root = app
        .repo_root()
        .ok_or_else(|| AppError::WorkspaceNotOpen { repo_root: None })?
        .to_path_buf();
    let store = app.store().ok_or_else(|| AppError::WorkspaceNotOpen {
        repo_root: Some(repo_root.clone()),
    })?;
    let workspace_path = store.path().to_path_buf();
    let meta = store
        .get_meta()?
        .ok_or_else(|| ToolError::new("missing_meta", "workspace metadata row was not written"))?;
    let adapters: Vec<String> = serde_json::from_str(&meta.adapters_json)
        .map_err(|err| ToolError::new("json_error", err.to_string()))?;
    let git_exclude = crate::app::exclude_workspace_from_git(&repo_root);
    Ok(InitResult {
        repo_root,
        workspace_path,
        git_commit: meta.git_commit,
        previous_commit,
        current_commit,
        drifted,
        repinned,
        adapters,
        created_at: meta.created_at,
        git_exclude,
        git_location,
    })
}
