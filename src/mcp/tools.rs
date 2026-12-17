//! Typed MCP tool wrappers over [`crate::app::App`].
//!
//! See `docs/implementation.md`, section 7.
//!
//! # Workspace model
//!
//! Every tool operates against the repository root configured when the server
//! starts (`nasca mcp --repo PATH`, default `.`). The server does not hold a
//! long-lived [`App`]: each call opens a fresh connection against the existing
//! `.nasca/state.db` (SQLite WAL with a busy timeout makes concurrent tool
//! calls safe, matching the CLI and parallel subagents). `nasca_init` is the
//! explicit initialization entrypoint: it calls [`App::init`] on the configured
//! root or on an optional `repo` path. `repo` must be a relative path confined
//! to the configured root (absolute paths, `..` traversal, and escaping
//! symlinks are rejected with `invalid_arguments`). Nested relative paths are
//! allowed and initialize a workspace below the configured root, but every
//! other tool always opens the configured root itself, so a nested `repo`
//! initializes a separate workspace that the other tools do not target. Every
//! other tool opens the existing workspace with [`App::open`] and returns a
//! structured `workspace_not_initialized` tool error before touching the
//! filesystem when `.nasca/state.db` does not exist yet.
//!
//! # Error results
//!
//! Tool failures never crash or tear down the server. Handlers return a
//! tool-level MCP error (`isError: true`) whose text and `structuredContent`
//! are the same structured JSON shape the CLI uses on stderr with `--json`:
//! `{"error":{"code":"<kind>","message":"<message>"}}`.

use std::fmt;
use std::path::{Path, PathBuf};

use rmcp::ErrorData;
use rmcp::handler::server::tool::IntoCallToolResult;
use rmcp::model::{CallToolResponse, CallToolResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{
    App, AppError, AssembleResult, CheckResult, DiscoverSummary, NextBatch, ProbeAppResult,
    ProbeOptions, RegisterRouteInput, RegisterRouteResult, Report, SubmitResult,
};
use crate::cli::commands::InitResult;
use crate::core::discovery::Transport;
use crate::core::fragment::Citation;
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::TaskKind;
use crate::io::vimanam::{DEFAULT_VIMANAM_BIN, VimanamOptions};

/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_INIT: &str = "nasca_init";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_DISCOVER: &str = "nasca_discover";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_NEXT: &str = "nasca_next";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_REGISTER_ROUTE: &str = "nasca_register_route";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_SUBMIT: &str = "nasca_submit";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_ASSEMBLE: &str = "nasca_assemble";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_CHECK: &str = "nasca_check";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_PROBE: &str = "nasca_probe";
/// Stable MCP tool names exposed by the Nasca server.
pub const TOOL_REPORT: &str = "nasca_report";

/// All tools advertised by the server, in the order documented in the
/// blueprint (§7) and issue #58.
pub const TOOL_NAMES: [&str; 9] = [
    TOOL_INIT,
    TOOL_DISCOVER,
    TOOL_NEXT,
    TOOL_REGISTER_ROUTE,
    TOOL_SUBMIT,
    TOOL_ASSEMBLE,
    TOOL_CHECK,
    TOOL_PROBE,
    TOOL_REPORT,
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
        AppError::Citation(_) => "citation_error",
        AppError::TaskNotFound { .. } => "task_not_found",
        AppError::TaskNotClaimed { .. } => "task_not_claimed",
        AppError::SourceKindMismatch { .. } => "source_kind_mismatch",
        AppError::InvalidStoredFragment { .. } => "invalid_stored_fragment",
        AppError::RegisterRoute(_) => "register_route_error",
        AppError::Probe(_) => "probe_error",
        AppError::ProbeRun(_) => "probe_run_error",
        AppError::Check(_) => "check_error",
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

/// Arguments for `nasca_init`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct InitArgs {
    /// Optional repository path to initialize. Defaults to the repository
    /// root configured at server startup. Must be a relative path confined to
    /// that root (absolute paths and `..` traversal are rejected); nested
    /// paths are allowed but initialize a separate workspace below the root,
    /// while every other tool targets the configured root.
    #[serde(default)]
    pub repo: Option<String>,
}

/// Arguments for `nasca_discover`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct DiscoverArgs {
    /// Optional include glob patterns restricting adapter scanning (same
    /// semantics as `nasca discover --include GLOB`).
    #[serde(default)]
    pub include: Vec<String>,
}

/// Task-kind filter accepted by `nasca_next`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NextKind {
    /// Shared schema tasks.
    Schema,
    /// Route tasks.
    Route,
    /// Requeue tasks from probe mismatches or hygiene findings.
    Requeue,
}

impl From<NextKind> for TaskKind {
    fn from(value: NextKind) -> Self {
        match value {
            NextKind::Schema => Self::Schema,
            NextKind::Route => Self::Route,
            NextKind::Requeue => Self::Requeue,
        }
    }
}

/// Arguments for `nasca_next`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct NextArgs {
    /// Optional task-kind filter (`schema`, `route`, or `requeue`).
    #[serde(default)]
    pub kind: Option<NextKind>,
    /// Maximum number of tasks to claim (default 1, must be at least 1).
    #[serde(default = "default_batch")]
    #[schemars(range(min = 1))]
    pub batch: usize,
}

fn default_batch() -> usize {
    1
}

impl Default for NextArgs {
    fn default() -> Self {
        Self {
            kind: None,
            batch: default_batch(),
        }
    }
}

/// Route transport accepted by `nasca_register_route`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransportArg {
    /// Ordinary request/response HTTP.
    Http,
    /// Server-sent events.
    Sse,
    /// WebSocket upgrade.
    Websocket,
    /// SPA/asset static fallback (`static_fallback` or `static-fallback`).
    #[serde(alias = "static-fallback")]
    StaticFallback,
}

impl From<TransportArg> for Transport {
    fn from(value: TransportArg) -> Self {
        match value {
            TransportArg::Http => Self::Http,
            TransportArg::Sse => Self::Sse,
            TransportArg::Websocket => Self::Websocket,
            TransportArg::StaticFallback => Self::StaticFallback,
        }
    }
}

/// Arguments for `nasca_register_route`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RegisterRouteArgs {
    /// HTTP method (case-insensitive; canonicalized uppercase).
    pub method: String,
    /// Raw route path (must start with `/`).
    pub path: String,
    /// Repo-relative file containing the route registration citation.
    pub file: String,
    /// First cited line (1-based) of the operation citation.
    #[schemars(range(min = 1))]
    pub start_line: u32,
    /// Last cited line (1-based, inclusive) of the operation citation.
    #[schemars(range(min = 1))]
    pub end_line: u32,
    /// Verbatim source snippet at `[start_line..=end_line]`.
    pub snippet: String,
    /// Optional handler citation file (requires all other handler fields).
    #[serde(default)]
    pub handler_file: Option<String>,
    /// Optional handler citation first line (1-based).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub handler_start_line: Option<u32>,
    /// Optional handler citation last line (1-based, inclusive).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub handler_end_line: Option<u32>,
    /// Optional handler citation verbatim source snippet.
    #[serde(default)]
    pub handler_snippet: Option<String>,
    /// Route transport (default: `http`).
    #[serde(default)]
    pub transport: Option<TransportArg>,
}

/// Arguments for `nasca_submit`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SubmitArgs {
    /// Claim id returned by `nasca_next` (or the CLI `next --json`).
    pub claim_id: String,
    /// `DraftFragment` JSON object, or a string containing the fragment JSON.
    #[schemars(schema_with = "submit_fragment_schema")]
    pub fragment: Value,
}

fn submit_fragment_schema(
    _generator: &mut schemars::generate::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "description": "DraftFragment JSON object, or a JSON string containing a DraftFragment object",
        "oneOf": [
            { "type": "object" },
            { "type": "string" }
        ]
    })
}

/// Arguments for `nasca_assemble`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AssembleArgs {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[serde(default)]
    pub inline_evidence: bool,
}

/// Arguments for `nasca_report`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReportArgs {}

/// Arguments for `nasca_check`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CheckArgs {
    /// Optional spec file confined to the configured repository root (default:
    /// assembled `openapi.yaml`, assembled on demand when missing). Absolute
    /// paths and `..` traversal are rejected with `invalid_arguments`.
    #[serde(default)]
    pub spec: Option<String>,
    /// Optional `vimanam` binary selection. Over MCP the only accepted
    /// values are exactly `vimanam` (looked up on the server's `PATH`) or
    /// exactly the binary configured server-side (`nasca mcp --vimanam-bin
    /// PATH` or `NASCA_VIMANAM_BIN`). Any other value, including other
    /// program names and paths, is rejected with `invalid_arguments`.
    /// Default when omitted: `--vimanam-bin`, then `NASCA_VIMANAM_BIN`, then
    /// `vimanam` on `PATH`. Bare names are looked up only in absolute `PATH`
    /// directories.
    #[serde(default)]
    pub vimanam: Option<String>,
    /// Optional per-invocation timeout in seconds (must be >= 1).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub timeout_secs: Option<u64>,
}

fn default_probe_config() -> Option<String> {
    Some(crate::cli::commands::DEFAULT_PROBE_CONFIG.to_owned())
}

/// Arguments for `nasca_probe`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProbeArgs {
    /// Probe plan TOML path relative to the configured repository root
    /// (default: `nasca.probe.toml`; absolute paths are also accepted).
    #[serde(default = "default_probe_config")]
    pub config: Option<String>,
    /// Permit a remote base_url host (must be paired with `confirm_remote`).
    ///
    /// Over MCP this only takes effect when the server was started with
    /// `nasca mcp --allow-remote-probes` (a human decision at server start).
    /// Without that flag, any call that sets `allow_remote` or
    /// `confirm_remote` is refused with `remote_not_permitted` before any
    /// network activity; localhost probing is unaffected.
    #[serde(default)]
    pub allow_remote: bool,
    /// Explicitly confirm remote probing (paired with `allow_remote`).
    ///
    /// Gated by `nasca mcp --allow-remote-probes` exactly like `allow_remote`.
    #[serde(default)]
    pub confirm_remote: bool,
    /// Also send an unauthenticated copy of each step to verify security guards.
    #[serde(default)]
    pub check_unauthenticated: bool,
    /// Optional per-exchange timeout override in seconds (must be >= 1).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub timeout_secs: Option<u64>,
}

impl Default for ProbeArgs {
    fn default() -> Self {
        Self {
            config: default_probe_config(),
            allow_remote: false,
            confirm_remote: false,
            check_unauthenticated: false,
            timeout_secs: None,
        }
    }
}

/// Server-start policy for MCP tools, fixed by the human who launched
/// `nasca mcp` and never widened by tool arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerPolicy {
    /// `nasca mcp --allow-remote-probes`: when false, `nasca_probe` refuses
    /// `allow_remote`/`confirm_remote` with `remote_not_permitted`.
    pub allow_remote_probes: bool,
    /// `nasca mcp --vimanam-bin PATH`: the server-configured `vimanam`
    /// binary, used as the `nasca_check` default and accepted verbatim as the
    /// `vimanam` argument.
    pub vimanam_bin: Option<PathBuf>,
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
fn select_mcp_vimanam(value: Option<&str>, configured: &[PathBuf]) -> Result<PathBuf, ToolError> {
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

fn resolve_init_root(configured: &Path, repo: Option<&str>) -> Result<PathBuf, ToolError> {
    match repo {
        Some(repo) => confine_relative_path(configured, repo, "repo"),
        None => Ok(configured.to_path_buf()),
    }
}

/// Confine a caller-supplied path to the configured repository root.
///
/// Rejects empty values, absolute paths, `..` traversal, and symlinks that
/// resolve outside the root. Returns the (non-canonicalized) confined path.
fn confine_relative_path(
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
    let canonical_candidate =
        std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err(ToolError::new(
            "invalid_arguments",
            format!("{field} must stay inside the configured repository root"),
        ));
    }
    Ok(candidate)
}

fn open_existing_workspace(repo_root: &Path) -> Result<App, ToolError> {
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

fn init_result_from_app(app: App) -> Result<InitResult, ToolError> {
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
        adapters,
        created_at: meta.created_at,
        git_exclude,
    })
}

/// `nasca_init`: initialize (or refresh) the workspace metadata.
pub fn run_init(configured_root: &Path, args: &InitArgs) -> Result<InitResult, ToolError> {
    let target = resolve_init_root(configured_root, args.repo.as_deref())?;
    let app = App::init(&target).map_err(ToolError::from)?;
    init_result_from_app(app)
}

/// `nasca_discover`: run adapters and enqueue tasks.
pub fn run_discover(
    configured_root: &Path,
    args: &DiscoverArgs,
) -> Result<DiscoverSummary, ToolError> {
    let mut app = open_existing_workspace(configured_root)?;
    app.discover(&args.include).map_err(ToolError::from)
}

/// `nasca_next`: lease the next batch of tasks.
pub fn run_next(configured_root: &Path, args: &NextArgs) -> Result<NextBatch, ToolError> {
    let batch = args.batch;
    if batch == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "batch must be at least 1",
        ));
    }
    let mut app = open_existing_workspace(configured_root)?;
    app.next(args.kind.map(TaskKind::from), batch)
        .map_err(ToolError::from)
}

/// `nasca_register_route`: citation-gated fallback route registration.
pub fn run_register_route(
    configured_root: &Path,
    args: &RegisterRouteArgs,
) -> Result<RegisterRouteResult, ToolError> {
    if args.start_line == 0 || args.end_line == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "start_line and end_line must be at least 1",
        ));
    }
    if args.handler_start_line == Some(0) || args.handler_end_line == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "handler_start_line and handler_end_line must be at least 1",
        ));
    }
    let operation_citation = Citation {
        file: args.file.clone(),
        start_line: args.start_line,
        end_line: args.end_line,
        snippet: args.snippet.clone(),
    };
    let handler_citation = match (
        args.handler_file.as_ref(),
        args.handler_start_line,
        args.handler_end_line,
        args.handler_snippet.as_ref(),
    ) {
        (None, None, None, None) => None,
        (Some(file), Some(start_line), Some(end_line), Some(snippet)) => Some(Citation {
            file: file.clone(),
            start_line,
            end_line,
            snippet: snippet.clone(),
        }),
        _ => {
            return Err(ToolError::new(
                "invalid_arguments",
                "handler citation requires handler_file, handler_start_line, \
                 handler_end_line, and handler_snippet together",
            ));
        }
    };
    let input = RegisterRouteInput {
        method: args.method.clone(),
        path: args.path.clone(),
        transport: Some(args.transport.unwrap_or(TransportArg::Http).into()),
        operation_citation,
        handler_citation,
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.register_route(&input).map_err(ToolError::from)
}

/// `nasca_submit`: validate a DraftFragment, verify citations, and store it.
pub fn run_submit(configured_root: &Path, args: &SubmitArgs) -> Result<SubmitResult, ToolError> {
    let payload = match &args.fragment {
        Value::String(text) => text.clone(),
        Value::Object(_) => serde_json::to_string(&args.fragment)
            .map_err(|err| ToolError::new("json_error", err.to_string()))?,
        _ => {
            return Err(ToolError::new(
                "invalid_arguments",
                "fragment must be a JSON object or a string containing a DraftFragment object",
            ));
        }
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.submit(&args.claim_id, &payload)
        .map_err(ToolError::from)
}

/// `nasca_assemble`: emit `openapi.yaml` and `evidence.json`.
pub fn run_assemble(
    configured_root: &Path,
    args: &AssembleArgs,
) -> Result<AssembleResult, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.assemble(args.inline_evidence).map_err(ToolError::from)
}

/// `nasca_check`: run `vimanam surface` hygiene checks and enqueue requeues.
///
/// The `vimanam` argument is restricted by `select_mcp_vimanam`; the
/// default binary is `policy.vimanam_bin`, then `NASCA_VIMANAM_BIN`, then
/// `vimanam`. A bare program name is resolved to an absolute path through
/// `crate::io::program_path::resolve_program_on_path`, skipping empty and
/// relative `PATH` entries.
pub fn run_check(
    configured_root: &Path,
    policy: &ServerPolicy,
    args: &CheckArgs,
) -> Result<CheckResult, ToolError> {
    if args.timeout_secs == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "timeout_secs must be at least 1",
        ));
    }
    let mut options = VimanamOptions::default();
    if let Some(spec) = args.spec.as_deref() {
        options = options.with_spec(confine_relative_path(configured_root, spec, "spec")?);
    }
    let mut configured: Vec<PathBuf> = policy.vimanam_bin.iter().cloned().collect();
    if let Some(env) = std::env::var_os(crate::io::vimanam::VIMANAM_BIN_ENV)
        && !env.to_string_lossy().trim().is_empty()
    {
        configured.push(PathBuf::from(env));
    }
    let program = select_mcp_vimanam(args.vimanam.as_deref(), &configured)?;
    let path_var = std::env::var_os("PATH");
    options = options.with_binary(crate::io::program_path::resolve_program_on_path(
        &program,
        path_var.as_deref(),
    ));
    if let Some(timeout_secs) = args.timeout_secs {
        options = options.with_timeout(std::time::Duration::from_secs(timeout_secs));
    }
    let app = open_existing_workspace(configured_root)?;
    app.check(&options).map_err(ToolError::from)
}

/// `nasca_probe`: execute a probe plan, reconcile verdicts, and persist the run.
///
/// Remote probing over MCP needs the server-start flag
/// `nasca mcp --allow-remote-probes`; without it a call setting
/// `allow_remote` or `confirm_remote` is refused with `remote_not_permitted`
/// before the plan is read or any request is sent.
pub fn run_probe(
    configured_root: &Path,
    policy: &ServerPolicy,
    args: &ProbeArgs,
) -> Result<ProbeAppResult, ToolError> {
    if args.timeout_secs == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "timeout_secs must be at least 1",
        ));
    }
    if (args.allow_remote || args.confirm_remote) && !policy.allow_remote_probes {
        return Err(ToolError::new(
            "remote_not_permitted",
            "remote probing over MCP is disabled: restart the server with \
             `nasca mcp --allow-remote-probes` to let allow_remote/confirm_remote take effect \
             (localhost probing needs neither)",
        ));
    }
    // Accept both advertised default (`Some("nasca.probe.toml")`) and an
    // explicit null/None for compatibility with callers that omit the field.
    let config = match args.config.as_deref().map(str::trim) {
        Some("") => {
            return Err(ToolError::new(
                "invalid_arguments",
                "config must not be empty",
            ));
        }
        Some(config) => config,
        None => crate::cli::commands::DEFAULT_PROBE_CONFIG,
    };
    let mut run = RunOptions::default();
    if let Some(secs) = args.timeout_secs {
        run.timeout = std::time::Duration::from_secs(secs);
    }
    run.check_unauthenticated = args.check_unauthenticated;
    let options = ProbeOptions {
        run,
        policy: BaseUrlPolicy::new(args.allow_remote, args.confirm_remote),
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.probe(config, &options).map_err(ToolError::from)
}

/// `nasca_report`: read the workspace scorecard.
pub fn run_report(configured_root: &Path, _args: &ReportArgs) -> Result<Report, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.report().map_err(ToolError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    use serde_json::json;
    use tempfile::tempdir;

    const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

    const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route_service("/operator", ServeFile::new("operator.html"))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

    const REGISTER_SOURCE: &str = r#"pub struct Note {
    pub id: String,
}

pub fn register() {
    let router = make();
    router.route("/api/notes", get(list_notes));
    router.route("/api/tags", get(list_tags));
}
"#;

    fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempdir().expect("tempdir");
        for (rel, content) in files {
            let path = dir.path().join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&path, content).expect("write fixture");
        }
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn axum_repo() -> (tempfile::TempDir, PathBuf) {
        write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
    }

    fn find_line(source: &str, needle: &str) -> (u32, String) {
        let matches: Vec<(u32, String)> = source
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .map(|(index, line)| (index as u32 + 1, line.to_owned()))
            .collect();
        assert_eq!(matches.len(), 1, "expected one fixture line for {needle:?}");
        matches[0].clone()
    }

    fn citation_json(source: &str, file: &str, needle: &str) -> Value {
        let (line, snippet) = find_line(source, needle);
        json!({
            "file": file,
            "start_line": line,
            "end_line": line,
            "snippet": snippet,
        })
    }

    fn minimal_schema_fragment(source: &str) -> Value {
        json!({
            "kind": "schema",
            "task_id": "schema:RunSummary",
            "name": "RunSummary",
            "source_kind": "deterministic_static",
            "citation": citation_json(source, "src/server.rs", "pub struct RunSummary {"),
            "properties": {},
        })
    }

    #[test]
    fn tools_error_clearly_before_init_and_for_missing_root() {
        let (_dir, repo) = axum_repo();
        let err = run_discover(&repo, &DiscoverArgs::default()).expect_err("uninitialized");
        assert_eq!(err.code, "workspace_not_initialized");
        assert!(err.message.contains("nasca_init"), "{}", err.message);

        let err = run_report(&repo, &ReportArgs::default()).expect_err("uninitialized");
        assert_eq!(err.code, "workspace_not_initialized");

        let err = run_next(&repo, &NextArgs::default()).expect_err("uninitialized");
        assert_eq!(err.code, "workspace_not_initialized");

        let missing = repo.join("does-not-exist");
        let err = run_report(&missing, &ReportArgs::default()).expect_err("missing root");
        assert_eq!(err.code, "io_error");
        let payload = err.to_json();
        assert_eq!(payload["error"]["code"], "io_error");
        assert!(
            payload["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
        );
    }

    #[test]
    fn tools_init_discover_next_submit_assemble_report_roundtrip() {
        let (_dir, repo) = axum_repo();

        // Invalid batch and invalid include are structured tool errors that do
        // not mutate state.
        let init = run_init(&repo, &InitArgs::default()).expect("init");
        assert_eq!(
            init.repo_root,
            fs::canonicalize(&repo).expect("canonicalize")
        );
        assert!(
            init.adapters.iter().any(|adapter| adapter == "rust-axum"),
            "{:?}",
            init.adapters
        );
        assert_eq!(init.workspace_path, init.repo_root.join(".nasca/state.db"));

        let bad_glob = run_discover(
            &repo,
            &DiscoverArgs {
                include: vec!["   ".to_owned()],
            },
        )
        .expect_err("invalid glob");
        assert_eq!(bad_glob.code, "invalid_glob_pattern");

        let zero_batch = run_next(
            &repo,
            &NextArgs {
                kind: None,
                batch: 0,
            },
        )
        .expect_err("zero batch");
        assert_eq!(zero_batch.code, "invalid_arguments");

        let summary = run_discover(
            &repo,
            &DiscoverArgs {
                include: vec!["src/**".to_owned()],
            },
        )
        .expect("discover");
        assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
        assert_eq!(summary.schemas_enqueued, 1);
        assert_eq!(summary.routes_enqueued, 1);
        assert_eq!(summary.exclusions, 1);
        assert_eq!(summary.tasks_total, 3);

        let batch = run_next(&repo, &NextArgs::default()).expect("next");
        assert!(!batch.claim_id.is_empty());
        assert_eq!(batch.tasks.len(), 1);
        assert_eq!(batch.tasks[0].task_id, "schema:RunSummary");
        assert_eq!(batch.remaining_counts.route, 1);

        let submitted = run_submit(
            &repo,
            &SubmitArgs {
                claim_id: batch.claim_id.clone(),
                fragment: minimal_schema_fragment(AXUM_SOURCE),
            },
        )
        .expect("submit");
        assert_eq!(submitted.task_id, "schema:RunSummary");
        assert_eq!(submitted.claim_id, batch.claim_id);
        assert_eq!(submitted.proposed, 1);
        assert_eq!(submitted.kept, 1);
        assert_eq!(submitted.dropped, 0);

        let assembled = run_assemble(&repo, &AssembleArgs::default()).expect("assemble");
        let canonical_repo = fs::canonicalize(&repo).expect("canonicalize");
        assert_eq!(assembled.openapi_path, canonical_repo.join("openapi.yaml"));
        assert_eq!(
            assembled.evidence_path,
            canonical_repo.join("evidence.json")
        );
        assert!(assembled.openapi_path.is_file());
        assert!(assembled.evidence_path.is_file());
        assert_eq!(assembled.schemas, 1);
        assert!(assembled.yaml.contains("3.1.0"), "{}", assembled.yaml);
        assert!(assembled.yaml.contains("RunSummary"), "{}", assembled.yaml);

        let report = run_report(&repo, &ReportArgs::default()).expect("report");
        assert_eq!(report.route_coverage.pending, 1);
        assert_eq!(report.route_coverage.excluded, 1);
        assert_eq!(report.route_coverage.total, 2);
        assert_eq!(report.drop_rate.kept, 1);
        assert_eq!(report.drop_rate.dropped, 0);
        assert_eq!(report.drop_rate.proposed, 1);
        assert_eq!(report.evidence_mix.static_count, 1);
    }

    #[test]
    fn tools_submit_accepts_json_string_fragment() {
        let (_dir, repo) = axum_repo();
        run_init(&repo, &InitArgs::default()).expect("init");
        run_discover(&repo, &DiscoverArgs::default()).expect("discover");
        let batch = run_next(&repo, &NextArgs::default()).expect("next");
        let fragment = minimal_schema_fragment(AXUM_SOURCE).to_string();
        let submitted = run_submit(
            &repo,
            &SubmitArgs {
                claim_id: batch.claim_id,
                fragment: Value::String(fragment),
            },
        )
        .expect("submit string fragment");
        assert_eq!(submitted.kept, 1);
        assert_eq!(submitted.dropped, 0);

        let err = run_submit(
            &repo,
            &SubmitArgs {
                claim_id: "claim".to_owned(),
                fragment: Value::Number(7.into()),
            },
        )
        .expect_err("non-object fragment");
        assert_eq!(err.code, "invalid_arguments");
    }

    #[test]
    fn tools_register_route_success_handler_citation_and_duplicate_error() {
        let (_dir, repo) = write_repo(&[("src/routes.rs", REGISTER_SOURCE)]);
        run_init(&repo, &InitArgs::default()).expect("init");

        let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");
        let notes = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "get".to_owned(),
                path: "/api/notes".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: notes_line,
                end_line: notes_line,
                snippet: notes_snippet,
                handler_file: None,
                handler_start_line: None,
                handler_end_line: None,
                handler_snippet: None,
                transport: None,
            },
        )
        .expect("register route");
        assert_eq!(notes.task_id, "route:GET /api/notes");
        assert_eq!(notes.method.as_str(), "GET");
        assert_eq!(notes.transport.as_str(), "http");
        assert_eq!(notes.discovery_source.as_str(), "agent_registered");
        assert_eq!(notes.status.as_str(), "pending");

        let (tags_line, tags_snippet) = find_line(REGISTER_SOURCE, "\"/api/tags\"");
        let (handler_line, handler_snippet) = find_line(REGISTER_SOURCE, "pub struct Note {");
        let tags = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "GET".to_owned(),
                path: "/api/tags".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: tags_line,
                end_line: tags_line,
                snippet: tags_snippet,
                handler_file: Some("src/routes.rs".to_owned()),
                handler_start_line: Some(handler_line),
                handler_end_line: Some(handler_line),
                handler_snippet: Some(handler_snippet),
                transport: Some(TransportArg::Sse),
            },
        )
        .expect("register route with handler citation");
        assert_eq!(tags.transport.as_str(), "sse");
        assert!(tags.handler_citation.is_some());

        let duplicate = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "GET".to_owned(),
                path: "/api/notes".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: notes_line,
                end_line: notes_line,
                snippet: find_line(REGISTER_SOURCE, "\"/api/notes\"").1,
                handler_file: None,
                handler_start_line: None,
                handler_end_line: None,
                handler_snippet: None,
                transport: None,
            },
        )
        .expect_err("duplicate route");
        assert_eq!(duplicate.code, "register_route_error");
        assert!(
            duplicate.message.contains("already registered"),
            "{}",
            duplicate.message
        );

        let partial_handler = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "GET".to_owned(),
                path: "/api/other".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: notes_line,
                end_line: notes_line,
                snippet: REGISTER_SOURCE
                    .lines()
                    .nth(notes_line as usize - 1)
                    .unwrap()
                    .to_owned(),
                handler_file: Some("src/routes.rs".to_owned()),
                handler_start_line: None,
                handler_end_line: None,
                handler_snippet: None,
                transport: None,
            },
        )
        .expect_err("partial handler citation");
        assert_eq!(partial_handler.code, "invalid_arguments");
    }

    #[test]
    fn tools_register_route_rejects_non_positive_line_values() {
        let (_dir, repo) = write_repo(&[("src/routes.rs", REGISTER_SOURCE)]);
        run_init(&repo, &InitArgs::default()).expect("init");
        let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");

        let zero_operation_line = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "GET".to_owned(),
                path: "/api/notes".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: 0,
                end_line: notes_line,
                snippet: notes_snippet.clone(),
                handler_file: None,
                handler_start_line: None,
                handler_end_line: None,
                handler_snippet: None,
                transport: None,
            },
        )
        .expect_err("zero operation start_line");
        assert_eq!(zero_operation_line.code, "invalid_arguments");

        let zero_handler_line = run_register_route(
            &repo,
            &RegisterRouteArgs {
                method: "GET".to_owned(),
                path: "/api/notes".to_owned(),
                file: "src/routes.rs".to_owned(),
                start_line: notes_line,
                end_line: notes_line,
                snippet: notes_snippet,
                handler_file: Some("src/routes.rs".to_owned()),
                handler_start_line: Some(0),
                handler_end_line: Some(notes_line),
                handler_snippet: Some(REGISTER_SOURCE.lines().next().unwrap().to_owned()),
                transport: None,
            },
        )
        .expect_err("zero handler start_line");
        assert_eq!(zero_handler_line.code, "invalid_arguments");
    }

    #[test]
    fn tools_init_accepts_repo_argument_relative_to_configured_root() {
        let (_dir, parent) = write_repo(&[]);
        let nested = parent.join("nested");
        fs::create_dir_all(&nested).expect("nested dir");
        let init = run_init(
            &parent,
            &InitArgs {
                repo: Some("nested".to_owned()),
            },
        )
        .expect("nested init");
        assert_eq!(
            init.repo_root,
            fs::canonicalize(&nested).expect("canonicalize")
        );
        assert!(nested.join(".nasca/state.db").is_file());

        let err = run_report(&parent, &ReportArgs::default()).expect_err("parent uninitialized");
        assert_eq!(err.code, "workspace_not_initialized");

        let err = run_init(
            &parent,
            &InitArgs {
                repo: Some("   ".to_owned()),
            },
        )
        .expect_err("blank repo");
        assert_eq!(err.code, "invalid_arguments");
    }

    #[test]
    fn tools_check_degrades_cleanly_and_probe_requires_plan() {
        let (_dir, repo) = axum_repo();
        run_init(&repo, &InitArgs::default()).expect("init");
        let missing_binary = repo.join("missing-vimanam");
        let policy = ServerPolicy {
            vimanam_bin: Some(missing_binary.clone()),
            ..ServerPolicy::default()
        };
        let check = run_check(&repo, &policy, &CheckArgs::default())
            .expect("missing server-configured vimanam degrades cleanly");
        assert!(matches!(
            check.status,
            crate::app::CheckStatus::Degraded { .. }
        ));
        assert_eq!(check.requeues_enqueued, 0);
        assert!(check.findings.is_empty());
        let check = run_check(
            &repo,
            &policy,
            &CheckArgs {
                vimanam: Some(missing_binary.to_string_lossy().into_owned()),
                ..CheckArgs::default()
            },
        )
        .expect("the server-configured binary is accepted verbatim");
        assert!(matches!(
            check.status,
            crate::app::CheckStatus::Degraded { .. }
        ));

        let zero_timeout = run_check(
            &repo,
            &policy,
            &CheckArgs {
                timeout_secs: Some(0),
                ..CheckArgs::default()
            },
        )
        .expect_err("zero timeout");
        assert_eq!(zero_timeout.code, "invalid_arguments");

        // `spec` is confined to the configured repository root.
        for spec in ["../outside.yaml", "/etc/openapi.yaml"] {
            let err = run_check(
                &repo,
                &policy,
                &CheckArgs {
                    spec: Some(spec.to_owned()),
                    ..CheckArgs::default()
                },
            )
            .expect_err("escaping spec");
            assert_eq!(err.code, "invalid_arguments", "{spec}");
        }
        let missing = run_check(
            &repo,
            &policy,
            &CheckArgs {
                spec: Some("does-not-exist.yaml".to_owned()),
                ..CheckArgs::default()
            },
        )
        .expect_err("missing confined spec");
        assert_eq!(missing.code, "io_error", "{}", missing.message);

        assert_eq!(
            ProbeArgs::default().config.as_deref(),
            Some("nasca.probe.toml")
        );
        let err = run_probe(&repo, &policy, &ProbeArgs::default()).expect_err("missing plan");
        assert_eq!(err.code, "probe_error");
        assert!(err.message.contains("nasca.probe.toml"), "{}", err.message);
        let err = run_probe(
            &repo,
            &policy,
            &ProbeArgs {
                config: None,
                ..ProbeArgs::default()
            },
        )
        .expect_err("missing plan with explicit None config");
        assert_eq!(err.code, "probe_error");
        assert!(err.message.contains("nasca.probe.toml"), "{}", err.message);

        let zero = run_probe(
            &repo,
            &policy,
            &ProbeArgs {
                timeout_secs: Some(0),
                ..ProbeArgs::default()
            },
        )
        .expect_err("zero timeout");
        assert_eq!(zero.code, "invalid_arguments");
    }
    #[test]
    fn tools_init_rejects_repo_escaping_configured_root() {
        let (_dir, parent) = write_repo(&[]);
        let sibling = parent
            .parent()
            .expect("parent")
            .join("nasca-sibling-escape");
        let escape = run_init(
            &parent,
            &InitArgs {
                repo: Some("../nasca-sibling-escape".to_owned()),
            },
        )
        .expect_err("parent traversal must be rejected");
        assert_eq!(escape.code, "invalid_arguments");
        assert!(!sibling.join(".nasca").exists());

        let absolute = run_init(
            &parent,
            &InitArgs {
                repo: Some(sibling.to_string_lossy().into_owned()),
            },
        )
        .expect_err("absolute path must be rejected");
        assert_eq!(absolute.code, "invalid_arguments");
    }

    #[cfg(unix)]
    fn write_executable(dir: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, "#!/bin/sh\nexit 0\n").expect("write executable");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod");
        path
    }

    #[cfg(unix)]
    #[test]
    fn mcp_vimanam_policy_accepts_only_default_name_and_configured_binary() {
        let other_dir = tempdir().expect("other dir");
        let configured = write_executable(other_dir.path(), "configured-vimanam");
        let configured_list = vec![configured.clone()];

        // Omitted: the configured binary, else the default name.
        assert_eq!(
            select_mcp_vimanam(None, &configured_list).expect("default"),
            configured
        );
        assert_eq!(
            select_mcp_vimanam(None, &[]).expect("default"),
            PathBuf::from("vimanam")
        );
        // Exactly `vimanam`: accepted with or without a configured binary.
        assert_eq!(
            select_mcp_vimanam(Some("vimanam"), &configured_list).expect("vimanam"),
            PathBuf::from("vimanam")
        );
        assert_eq!(
            select_mcp_vimanam(Some("vimanam"), &[]).expect("vimanam"),
            PathBuf::from("vimanam")
        );
        // Exactly the server-configured binary: accepted verbatim.
        assert_eq!(
            select_mcp_vimanam(Some(configured.to_str().expect("utf-8")), &configured_list)
                .expect("configured binary"),
            configured
        );

        // Any other program name (interpreters and dispatchers included),
        // any path, drive-prefixed names and blanks are rejected.
        let absolute_other = other_dir
            .path()
            .join("vimanam")
            .to_string_lossy()
            .into_owned();
        for value in [
            absolute_other.as_str(),
            "python3",
            "sh",
            "bash",
            "git",
            "env",
            "node",
            "perl",
            "vimanam2",
            "VIMANAM",
            " vimanam",
            "vimanam ",
            "./vimanam",
            "bin/vimanam",
            "../vimanam",
            "..",
            "sub\\vimanam",
            "C:vimanam",
            "vimanam:stream",
            "",
            "   ",
        ] {
            let err = select_mcp_vimanam(Some(value), &configured_list).expect_err(value);
            assert_eq!(err.code, "invalid_arguments", "{value:?}");
        }
    }

    #[test]
    fn tools_check_rejects_vimanam_paths_over_mcp() {
        let (_dir, repo) = axum_repo();
        run_init(&repo, &InitArgs::default()).expect("init");
        let outside = tempdir().expect("outside");
        let arbitrary = outside.path().join("payload.sh");
        for value in [
            arbitrary.to_string_lossy().into_owned(),
            "./payload.sh".to_owned(),
            "python3".to_owned(),
            "sh".to_owned(),
            "git".to_owned(),
        ] {
            let err = run_check(
                &repo,
                &ServerPolicy::default(),
                &CheckArgs {
                    vimanam: Some(value.clone()),
                    ..CheckArgs::default()
                },
            )
            .expect_err("path vimanam must be rejected");
            assert_eq!(err.code, "invalid_arguments", "{value}");
        }
    }

    #[test]
    fn tools_probe_refuses_remote_flags_without_server_opt_in() {
        let (_dir, repo) = axum_repo();
        run_init(&repo, &InitArgs::default()).expect("init");
        // A plan pointing at a remote host: the refusal must come from the
        // server gate, before the plan is read or any request is sent.
        fs::write(
            repo.join("nasca.probe.toml"),
            "base_url = \"https://api.example.invalid\"\n\n[[steps]]\nname = \"runs\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
        )
        .expect("write plan");
        let locked = ServerPolicy::default();
        for (allow_remote, confirm_remote) in [(true, true), (true, false), (false, true)] {
            let err = run_probe(
                &repo,
                &locked,
                &ProbeArgs {
                    allow_remote,
                    confirm_remote,
                    ..ProbeArgs::default()
                },
            )
            .expect_err("remote flags refused without --allow-remote-probes");
            assert_eq!(err.code, "remote_not_permitted", "{}", err.message);
            assert!(
                err.message.contains("--allow-remote-probes"),
                "{}",
                err.message
            );
        }

        // With the server opt-in the flags pass the gate and reach the
        // ordinary plan handling (a missing plan here), proving the gate is
        // what refused above without needing a real remote host.
        let open = ServerPolicy {
            allow_remote_probes: true,
            ..ServerPolicy::default()
        };
        let err = run_probe(
            &repo,
            &open,
            &ProbeArgs {
                config: Some("missing.probe.toml".to_owned()),
                allow_remote: true,
                confirm_remote: true,
                ..ProbeArgs::default()
            },
        )
        .expect_err("missing plan after the gate");
        assert_eq!(err.code, "probe_error", "{}", err.message);
        assert!(
            err.message.contains("missing.probe.toml"),
            "{}",
            err.message
        );

        // Without the flags, the remote plan is still refused by the
        // existing base-URL lock, whatever the server policy.
        let err = run_probe(&repo, &open, &ProbeArgs::default()).expect_err("remote plan");
        assert_ne!(err.code, "remote_not_permitted");
    }
}
