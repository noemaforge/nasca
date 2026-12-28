//! Typed MCP tool wrappers over [`crate::app::App`].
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
    ProbeOptions, ProbePlanOptions, ProbePlanResult, RegisterRouteInput, RegisterRouteResult,
    RenewResult, Report, SubmitResult,
};
use crate::cli::commands::InitResult;
use crate::core::discovery::Transport;
use crate::core::fragment::Citation;
use crate::explain::{ExplainQuery, Explanation};
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::{DEFAULT_LEASE_TTL_SECS, MAX_LEASE_TTL_SECS, MIN_LEASE_TTL_SECS, TaskKind};
use crate::io::vimanam::{DEFAULT_VIMANAM_BIN, VimanamOptions};
use crate::query::{
    ChangesQueryResult, CitationsQuery, CitationsResult, EvidenceQuery, EvidenceResult,
    FindOperationQuery, FindSchemaQuery, ImpactQuery, ImpactResult, MAX_QUERY_LIMIT,
    OperationSearchResult, SchemaSearchResult, UnknownsQuery, UnknownsResult, UsagesQuery,
    UsagesResult,
};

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
    /// Accept a new git HEAD when the existing workspace was pinned at a
    /// different commit (otherwise drift is reported and the old pin kept).
    #[serde(default)]
    pub repin: bool,
}

/// Schema reachability mode accepted by `nasca_discover.schemas`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverSchemas {
    /// Keep only schemas reachable from route handlers; park unreachable
    /// schemas as `excluded` with reason `unreachable_schema`.
    #[default]
    Reachable,
    /// Keep every discovered schema.
    All,
}

impl From<DiscoverSchemas> for crate::adapters::SchemaSelection {
    fn from(value: DiscoverSchemas) -> Self {
        match value {
            DiscoverSchemas::Reachable => Self::Reachable,
            DiscoverSchemas::All => Self::All,
        }
    }
}

/// Arguments for `nasca_discover`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct DiscoverArgs {
    /// Optional include glob patterns restricting adapter scanning (same
    /// semantics as `nasca discover --include GLOB`).
    #[serde(default)]
    pub include: Vec<String>,
    /// Scan test code (`tests/`, `benches/`, `examples/`, `#[cfg(test)]`
    /// items, Python `test_*.py`/`*_test.py`/`conftest.py`) as API surface
    /// instead of excluding it with reason `test_code` (same as
    /// `nasca discover --include-tests`).
    #[serde(default)]
    pub include_tests: bool,
    /// Schema reachability mode (`reachable` default, or `all`); an invalid
    /// value is rejected as `invalid_arguments`.
    #[serde(default)]
    pub schemas: DiscoverSchemas,
}

/// Arguments for `nasca_refresh`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct RefreshArgs {
    /// Git ref to diff against (default: the workspace pin from `nasca_init`).
    #[serde(default)]
    pub since: Option<String>,
    /// Include glob patterns restricting re-discovery (same semantics as
    /// `nasca discover --include GLOB`).
    #[serde(default)]
    pub include: Vec<String>,
    /// Scan test code as API surface instead of excluding it.
    #[serde(default)]
    pub include_tests: bool,
    /// Schema reachability mode (`reachable` default, or `all`).
    #[serde(default)]
    pub schemas: DiscoverSchemas,
    /// Report the summary without mutating the workspace or moving the pin.
    #[serde(default)]
    pub dry_run: bool,
    /// Move the workspace pin (`meta.git_commit`) to HEAD after a successful
    /// refresh.
    #[serde(default)]
    pub repin: bool,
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
    /// Lease duration in seconds, between 1 and 86400 (default 300).
    #[serde(default = "default_lease_secs")]
    #[schemars(range(min = 1, max = 86400))]
    pub lease_secs: i64,
}

fn default_batch() -> usize {
    1
}

fn default_lease_secs() -> i64 {
    DEFAULT_LEASE_TTL_SECS
}

impl Default for NextArgs {
    fn default() -> Self {
        Self {
            kind: None,
            batch: default_batch(),
            lease_secs: default_lease_secs(),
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

/// Arguments for `nasca_renew`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenewArgs {
    /// Claim id returned by `nasca_next` (or the CLI `next --json`).
    pub claim_id: String,
    /// Optional replacement lease duration in seconds, between 1 and 86400;
    /// omitted keeps the lease TTL the tasks were claimed with.
    #[serde(default)]
    #[schemars(range(min = 1, max = 86400))]
    pub lease_secs: Option<i64>,
}

/// Arguments for `nasca_assemble`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct AssembleArgs {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[serde(default)]
    pub inline_evidence: bool,
    /// Fail with `stale_citations` when any stored citation no longer verifies
    /// (default: warn, drop stale elements, requeue their tasks, assemble the rest).
    #[serde(default)]
    pub strict: bool,
    /// Optional output directory confined to the configured repository root
    /// (relative path; absolute paths and `..` are rejected with
    /// `invalid_arguments`). Defaults to the repository root.
    #[serde(default)]
    pub out: Option<String>,
    /// Optional OpenAPI `info.title` override, persisted in workspace metadata
    /// and reused by later assemblies.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional OpenAPI `info.version` override (`--api-version` in the CLI),
    /// persisted in workspace metadata and reused by later assemblies.
    #[serde(default)]
    pub api_version: Option<String>,
    /// Optional OpenAPI `servers[].url` entries. Accepts either one URL string
    /// or an array of URL strings; each must be an absolute http/https URL and
    /// replaces the persisted server list when supplied.
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    #[schemars(schema_with = "string_or_vec_schema")]
    pub server: Vec<String>,
    /// Overwrite an existing `openapi.yaml` / `evidence.json` that Nasca did
    /// not write (no matching recorded output hash).
    #[serde(default)]
    pub force: bool,
    /// Show responses captured by `nasca_probe` with `capture_examples`:
    /// `redact` puts a placeholder in place of what the security review flags,
    /// `skip` leaves out every response with something flagged in it, and `drop`
    /// shows none and deletes them and the excerpts in requeue tasks. Persisted and reused by later assemblies.
    #[serde(default)]
    pub examples: Option<crate::examples::ExamplesMode>,
}

fn deserialize_string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrVec {
        One(String),
        Many(Vec<String>),
    }
    match Option::<StringOrVec>::deserialize(deserializer)? {
        None => Ok(Vec::new()),
        Some(StringOrVec::One(value)) => Ok(vec![value]),
        Some(StringOrVec::Many(values)) => Ok(values),
    }
}

fn string_or_vec_schema(_generator: &mut schemars::generate::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "oneOf": [
            { "type": "string" },
            { "type": "array", "items": { "type": "string" } }
        ]
    })
}

/// Arguments for `nasca_report`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReportArgs {}

/// Arguments for `nasca_explain`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExplainArgs {
    /// Target to explain: a canonical JSON Pointer, a `METHOD /path` route
    /// key, a schema name or property (`User`, `User.email`, `schema User`),
    /// or a task id (`route:...`, `schema:...`, `requeue:...`).
    pub target: String,
    /// Optional element-kind filter for evidence, drops, and semantic
    /// findings (`operation`, `param`, `requestField`, `responseField`,
    /// `statusCode`, `header`, `security`, `description`; kebab-case accepted).
    #[serde(default)]
    pub kind: Option<String>,
    /// When false, return the human-readable labelled lines as text content
    /// instead of the structured Explanation payload. Defaults to true.
    #[serde(default)]
    pub json: Option<bool>,
}

fn default_find_limit() -> usize {
    20
}

fn default_impact_limit() -> usize {
    20
}

fn default_unknowns_limit() -> usize {
    50
}

fn default_evidence_limit() -> usize {
    20
}

fn default_changes_limit() -> usize {
    50
}

/// Arguments for `nasca_find_operation`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindOperationArgs {
    /// Free-text query matched case-insensitively against method, path,
    /// handler citation, summary/description, derived tag/service, referenced
    /// schema names, and task id.
    #[serde(default)]
    pub query: Option<String>,
    /// Exact HTTP method filter (`GET`, `POST`, ...; case-insensitive).
    #[serde(default)]
    pub method: Option<String>,
    /// Path substring filter (case-insensitive).
    #[serde(default)]
    pub path: Option<String>,
    /// Glob pattern matched against the route path (`*`, `**`, `?`, `[...]`,
    /// `{a,b}`; same semantics as `nasca discover --include`).
    #[serde(default)]
    pub pattern: Option<String>,
    /// Handler filter: matches the handler citation file/snippet, the stored
    /// framework view name, and the operation citation text.
    #[serde(default)]
    pub handler: Option<String>,
    /// Summary/description substring filter (case-insensitive).
    #[serde(default)]
    pub summary: Option<String>,
    /// Tag filter. The tag is the stored framework view name when known,
    /// otherwise the nearest static resource segment of the path (for
    /// `/api/runs/{id}` that is `runs`).
    #[serde(default)]
    pub tag: Option<String>,
    /// Service filter. The service is the first path segment (for
    /// `/api/runs` that is `api`; `/` is `root`).
    #[serde(default)]
    pub service: Option<String>,
    /// Maximum matches to return (default 20; values above 200 are clamped).
    #[serde(default = "default_find_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Matches to skip before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

impl Default for FindOperationArgs {
    fn default() -> Self {
        Self {
            query: None,
            method: None,
            path: None,
            pattern: None,
            handler: None,
            summary: None,
            tag: None,
            service: None,
            limit: default_find_limit(),
            offset: 0,
        }
    }
}

/// Arguments for `nasca_impact`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImpactArgs {
    /// Target: a canonical JSON Pointer, a task id (`schema:User`,
    /// `route:GET /api/runs`, `requeue:...`), a schema name (`User`,
    /// `schema:User`), a `METHOD /path` route key, or a repo-relative file
    /// (`src/models.rs`, optionally with `:LINE`).
    pub target: String,
    /// Optional line restricting file targets to citations/dependencies whose
    /// span contains it (1-based).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub line: Option<u32>,
    /// Maximum items per result section (default 20; values above 200 are
    /// clamped).
    #[serde(default = "default_impact_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Items to skip in every result section before the returned page
    /// (default 0).
    #[serde(default)]
    pub offset: usize,
}

/// Arguments for `nasca_unknowns`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnknownsArgs {
    /// Optional exact capability filter (`operation`, `security`,
    /// `request_body`, `path_parameters`, `response_schema`,
    /// `handler_schema`, `live_verification`, `schema`, `fields`,
    /// `referenced_by_routes`, `adapter`; case-insensitive).
    #[serde(default)]
    pub capability: Option<String>,
    /// Optional subject substring filter (`route:GET`, `schema:User`,
    /// `exclude:`, `workspace`; case-insensitive).
    #[serde(default)]
    pub subject: Option<String>,
    /// Maximum completeness rows and secondary items to return (default 50;
    /// values above 200 are clamped).
    #[serde(default = "default_unknowns_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Rows to skip before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

impl Default for UnknownsArgs {
    fn default() -> Self {
        Self {
            capability: None,
            subject: None,
            limit: default_unknowns_limit(),
            offset: 0,
        }
    }
}

/// Arguments for `nasca_evidence`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct EvidenceArgs {
    /// Target: a canonical JSON Pointer, `METHOD /path` route key, schema
    /// name/property, or task id - the same spellings `nasca_explain` accepts.
    pub target: String,
    /// Optional element-kind filter (`operation`, `param`, `requestField`,
    /// `responseField`, `statusCode`, `header`, `security`, `description`;
    /// kebab-case accepted).
    #[serde(default)]
    pub kind: Option<String>,
    /// Maximum evidence entries, drops, and findings returned per section
    /// (default 20; values above 200 are clamped).
    #[serde(default = "default_evidence_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Items to skip in every section before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

/// Arguments for `nasca_changes`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ChangesArgs {
    /// Older git revision (commit, branch, tag, or remote ref). Defaults to
    /// the workspace git pin (`meta.git_commit`); a workspace with no pin and
    /// no `from` is `invalid_arguments`.
    #[serde(default)]
    pub from: Option<String>,
    /// Newer git revision (default `HEAD`).
    #[serde(default)]
    pub to: Option<String>,
    /// Optional committed spec path read at both revisions instead of
    /// assembling the workspace. Must be a relative path inside the
    /// configured repository root; its sibling `evidence.json` is read
    /// alongside it.
    #[serde(default)]
    pub spec: Option<String>,
    /// Maximum classified changes returned (default 50; values above 200 are
    /// clamped). The report summary still counts every change.
    #[serde(default = "default_changes_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Classified changes to skip before the returned page (default 0). The
    /// report summary still counts every change.
    #[serde(default)]
    pub offset: usize,
}

impl Default for ChangesArgs {
    fn default() -> Self {
        Self {
            from: None,
            to: None,
            spec: None,
            limit: default_changes_limit(),
            offset: 0,
        }
    }
}

/// Arguments for `nasca_find_schema`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindSchemaArgs {
    /// Schema name substring filter (case-insensitive; alias `name`).
    #[serde(default, alias = "name", alias = "schema_name")]
    pub schema: Option<String>,
    /// Property name/path substring filter (case-insensitive; alias
    /// `property_name`).
    #[serde(default, alias = "property_name")]
    pub property: Option<String>,
    /// Exact JSON schema type filter (`string`, `integer`, `number`,
    /// `boolean`, `array`, `object`, `null`; case-insensitive; alias
    /// `schema_type`).
    #[serde(default, rename = "type", alias = "schema_type")]
    pub schema_type: Option<String>,
    /// Exact property format filter (`uuid`, `date-time`, ...;
    /// case-insensitive).
    #[serde(default)]
    pub format: Option<String>,
    /// Evidence grade filter (`static`, `cited`, `inferred`, `observed`,
    /// `observed:<n>`, or `unknown`).
    #[serde(default)]
    pub grade: Option<String>,
    /// Observed-status filter: `true` requires `observed:<n>`, `false`
    /// requires a non-observed grade.
    #[serde(default)]
    pub observed: Option<bool>,
    /// Maximum schema matches to return (default 20; values above 200 are
    /// clamped).
    #[serde(default = "default_find_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Schema matches to skip before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

impl Default for FindSchemaArgs {
    fn default() -> Self {
        Self {
            schema: None,
            property: None,
            schema_type: None,
            format: None,
            grade: None,
            observed: None,
            limit: default_find_limit(),
            offset: 0,
        }
    }
}

/// Arguments for `nasca_usages`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct UsagesArgs {
    /// Schema name (`User`, `schema:User`) or schema pointer
    /// (`/components/schemas/User`).
    #[serde(default, alias = "name", alias = "schema_name")]
    pub schema: Option<String>,
    /// Canonical schema pointer (alias `schema_pointer`).
    #[serde(default, alias = "schema_pointer")]
    pub pointer: Option<String>,
    /// Generic schema name or pointer spelling.
    #[serde(default)]
    pub target: Option<String>,
    /// Maximum operation usages to return (default 20; values above 200 are
    /// clamped).
    #[serde(default = "default_find_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Operation usages to skip before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

impl Default for UsagesArgs {
    fn default() -> Self {
        Self {
            schema: None,
            pointer: None,
            target: None,
            limit: default_find_limit(),
            offset: 0,
        }
    }
}

/// Arguments for `nasca_citations`.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct CitationsArgs {
    /// Repo-relative file path to find citing evidence for.
    pub file: String,
    /// Optional inclusive line range `START-END` (or a single `LINE`).
    #[serde(default)]
    pub lines: Option<String>,
    /// Optional inclusive line range start (alias `start_line`); must be
    /// paired with `line_end`.
    #[serde(default, alias = "start_line")]
    #[schemars(range(min = 1))]
    pub line_start: Option<u32>,
    /// Optional inclusive line range end (alias `end_line`); must be paired
    /// with `line_start`.
    #[serde(default, alias = "end_line")]
    #[schemars(range(min = 1))]
    pub line_end: Option<u32>,
    /// Optional single line filter.
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub line: Option<u32>,
    /// Maximum evidence elements to return (default 20; values above 200 are
    /// clamped).
    #[serde(default = "default_find_limit")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: usize,
    /// Evidence elements to skip before the returned page (default 0).
    #[serde(default)]
    pub offset: usize,
}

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
    /// Keep the bodies of successful JSON responses in the workspace, unfiltered
    /// and with any personal data in them, for `nasca_assemble` with `examples`.
    #[serde(default)]
    pub capture_examples: bool,
    /// Optional per-exchange timeout override in seconds (must be >= 1).
    #[serde(default)]
    #[schemars(range(min = 1))]
    pub timeout_secs: Option<u64>,
    /// Generate a `nasca.probe.toml` skeleton from the assembled spec instead
    /// of executing a plan. Mutually exclusive with `config` (except its
    /// default), `allow_remote`, `confirm_remote`, `check_unauthenticated`,
    /// `capture_examples`, and `timeout_secs`.
    #[serde(default)]
    pub plan_from_spec: bool,
    /// Output path for `plan_from_spec`, relative to the configured repository
    /// root (default: `nasca.probe.toml`). Absolute paths and `..` are rejected.
    #[serde(default)]
    pub out: Option<String>,
    /// Overwrite an existing probe plan file with `plan_from_spec`.
    #[serde(default)]
    pub force: bool,
    /// With `plan_from_spec`, also write steps that send invalid input and
    /// expect the server to refuse it.
    #[serde(default)]
    pub negative: bool,
    /// Seed for the invalid values of `negative` (default: 0).
    #[serde(default)]
    #[schemars(range(max = 9_223_372_036_854_775_807_i64))]
    pub seed: Option<u64>,
}

impl Default for ProbeArgs {
    fn default() -> Self {
        Self {
            config: default_probe_config(),
            allow_remote: false,
            confirm_remote: false,
            check_unauthenticated: false,
            capture_examples: false,
            timeout_secs: None,
            plan_from_spec: false,
            out: None,
            force: false,
            negative: false,
            seed: None,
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
fn canonicalize_with_missing_suffix(path: &Path) -> PathBuf {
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

fn init_result_from_app(outcome: crate::app::InitOutcome) -> Result<InitResult, ToolError> {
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

/// `nasca_init`: initialize (or refresh) the workspace metadata.
pub fn run_init(configured_root: &Path, args: &InitArgs) -> Result<InitResult, ToolError> {
    let target = resolve_init_root(configured_root, args.repo.as_deref())?;
    let outcome = App::init_with_options(&target, args.repin).map_err(ToolError::from)?;
    init_result_from_app(outcome)
}

/// `nasca_discover`: run adapters and enqueue tasks.
pub fn run_discover(
    configured_root: &Path,
    args: &DiscoverArgs,
) -> Result<DiscoverSummary, ToolError> {
    let mut app = open_existing_workspace(configured_root)?;
    app.discover_with_options(
        &args.include,
        crate::app::DiscoverOptions::new()
            .with_include_tests(args.include_tests)
            .with_schemas(args.schemas.into()),
    )
    .map_err(ToolError::from)
}

/// `nasca_refresh`: reconcile the workspace with source changes since a ref.
pub fn run_refresh(
    configured_root: &Path,
    args: &RefreshArgs,
) -> Result<crate::app::RefreshSummary, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.refresh(&crate::app::RefreshOptions {
        since: args.since.clone(),
        includes: args.include.clone(),
        include_tests: args.include_tests,
        schemas: args.schemas.into(),
        dry_run: args.dry_run,
        repin: args.repin,
    })
    .map_err(ToolError::from)
}

/// Validate a lease TTL supplied as an MCP tool argument.
fn validate_lease_secs(lease_secs: i64) -> Result<(), ToolError> {
    if !(MIN_LEASE_TTL_SECS..=MAX_LEASE_TTL_SECS).contains(&lease_secs) {
        return Err(ToolError::new(
            "invalid_arguments",
            format!(
                "lease_secs must be between {MIN_LEASE_TTL_SECS} and \
                 {MAX_LEASE_TTL_SECS}, got {lease_secs}"
            ),
        ));
    }
    Ok(())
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
    validate_lease_secs(args.lease_secs)?;
    let mut app = open_existing_workspace(configured_root)?;
    app.next_with_lease(args.kind.map(TaskKind::from), batch, args.lease_secs)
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

/// `nasca_renew`: refresh the lease for tasks still claimed under a claim id.
pub fn run_renew(configured_root: &Path, args: &RenewArgs) -> Result<RenewResult, ToolError> {
    if let Some(lease_secs) = args.lease_secs {
        validate_lease_secs(lease_secs)?;
    }
    let mut app = open_existing_workspace(configured_root)?;
    app.renew(&args.claim_id, args.lease_secs)
        .map_err(ToolError::from)
}

/// `nasca_assemble`: emit `openapi.yaml` and `evidence.json`.
pub fn run_assemble(
    configured_root: &Path,
    args: &AssembleArgs,
) -> Result<AssembleResult, ToolError> {
    let out_dir = match args.out.as_deref() {
        Some(out) => {
            // Validate confinement against the configured root, then pass the
            // relative path through: `App::assemble_with_options` resolves it
            // against the canonical repository root.
            let _ = confine_relative_path(configured_root, out, "out")?;
            Some(PathBuf::from(out))
        }
        None => None,
    };
    let app = open_existing_workspace(configured_root)?;
    app.assemble_with_options(&crate::app::AssembleOptions {
        inline_evidence: args.inline_evidence,
        strict: args.strict,
        out_dir,
        title: args.title.clone(),
        api_version: args.api_version.clone(),
        servers: args.server.clone(),
        force: args.force,
        examples: args.examples,
    })
    .map_err(ToolError::from)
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

/// Result of `nasca_probe`: either a live probe run or a generated plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ProbeToolResult {
    /// Live probe execution result.
    Run(ProbeAppResult),
    /// Plan-from-spec generation result.
    Plan(ProbePlanResult),
}

/// `nasca_probe`: execute a probe plan, reconcile verdicts, and persist the
/// run, or generate a probe plan skeleton with `plan_from_spec: true`.
///
/// Remote probing over MCP needs the server-start flag
/// `nasca mcp --allow-remote-probes`; without it a call setting
/// `allow_remote` or `confirm_remote` is refused with `remote_not_permitted`
/// before the plan is read or any request is sent.
pub fn run_probe(
    configured_root: &Path,
    policy: &ServerPolicy,
    args: &ProbeArgs,
) -> Result<ProbeToolResult, ToolError> {
    if args.timeout_secs == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "timeout_secs must be at least 1",
        ));
    }
    if (args.negative && !args.plan_from_spec) || (args.seed.is_some() && !args.negative) {
        return Err(ToolError::new(
            "invalid_arguments",
            "negative needs plan_from_spec, and seed needs negative",
        ));
    }
    if args.plan_from_spec {
        if args.allow_remote
            || args.confirm_remote
            || args.check_unauthenticated
            || args.capture_examples
            || args.timeout_secs.is_some()
        {
            return Err(ToolError::new(
                "invalid_arguments",
                "plan_from_spec cannot be combined with allow_remote, confirm_remote, \
                 check_unauthenticated, capture_examples, or timeout_secs",
            ));
        }
        if let Some(config) = args.config.as_deref()
            && config != crate::cli::commands::DEFAULT_PROBE_CONFIG
        {
            return Err(ToolError::new(
                "invalid_arguments",
                "config cannot be combined with plan_from_spec; use out to choose the output path",
            ));
        }
        let out = match args.out.as_deref() {
            Some(out) => {
                let _ = confine_relative_path(configured_root, out, "out")?;
                Some(PathBuf::from(out))
            }
            None => None,
        };
        let app = open_existing_workspace(configured_root)?;
        let result = app
            .probe_plan_from_spec(&ProbePlanOptions {
                out,
                force: args.force,
                base_url: None,
                negative_seed: args.negative.then(|| args.seed.unwrap_or(0)),
            })
            .map_err(ToolError::from)?;
        return Ok(ProbeToolResult::Plan(result));
    }
    if (args.allow_remote || args.confirm_remote) && !policy.allow_remote_probes {
        return Err(ToolError::new(
            "remote_not_permitted",
            "remote probing over MCP is disabled: restart the server with \
             `nasca mcp --allow-remote-probes` to let allow_remote/confirm_remote take effect \
             (localhost probing needs neither)",
        ));
    }
    if args.out.is_some() || args.force {
        return Err(ToolError::new(
            "invalid_arguments",
            "out and force are only valid with plan_from_spec",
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
        capture_examples: args.capture_examples,
    };
    let mut app = open_existing_workspace(configured_root)?;
    app.probe(config, &options)
        .map(ProbeToolResult::Run)
        .map_err(ToolError::from)
}

/// `nasca_report`: read the workspace scorecard.
pub fn run_report(configured_root: &Path, _args: &ReportArgs) -> Result<Report, ToolError> {
    let app = open_existing_workspace(configured_root)?;
    app.report().map_err(ToolError::from)
}

/// `nasca_explain`: explain stored provenance for one target.
pub fn run_explain(configured_root: &Path, args: &ExplainArgs) -> Result<Explanation, ToolError> {
    let mut query = ExplainQuery::new(args.target.clone());
    if let Some(kind) = args.kind.as_deref() {
        let kind = crate::cli::commands::parse_element_kind(kind)
            .map_err(|message| ToolError::new("invalid_arguments", message))?;
        query = query.with_element_kind(kind);
    }
    let app = open_existing_workspace(configured_root)?;
    app.explain(&query).map_err(ToolError::from)
}

/// Validate a bounded query limit: zero is rejected, larger values are
/// clamped to [`MAX_QUERY_LIMIT`] so one call can never return unbounded output.
fn bounded_query_limit(limit: usize) -> Result<usize, ToolError> {
    if limit == 0 {
        return Err(ToolError::new(
            "invalid_arguments",
            "limit must be at least 1",
        ));
    }
    Ok(limit.min(MAX_QUERY_LIMIT))
}

/// Trim an optional filter, treating blank text as omitted.
fn filter_text(value: Option<&String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// `nasca_find_operation`: search stored route tasks and verified route
/// fragments (read-only).
pub fn run_find_operation(
    configured_root: &Path,
    args: &FindOperationArgs,
) -> Result<OperationSearchResult, ToolError> {
    let query = FindOperationQuery {
        text: filter_text(args.query.as_ref()),
        method: filter_text(args.method.as_ref()),
        path: filter_text(args.path.as_ref()),
        pattern: filter_text(args.pattern.as_ref()),
        handler: filter_text(args.handler.as_ref()),
        summary: filter_text(args.summary.as_ref()),
        tag: filter_text(args.tag.as_ref()),
        service: filter_text(args.service.as_ref()),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::find_operations(&app, &query).map_err(ToolError::from)
}

/// `nasca_impact`: find dependents of a pointer, task, schema, route, or file
/// (read-only over stored state).
pub fn run_impact(configured_root: &Path, args: &ImpactArgs) -> Result<ImpactResult, ToolError> {
    if args.target.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "target must not be empty",
        ));
    }
    if args.line == Some(0) {
        return Err(ToolError::new(
            "invalid_arguments",
            "line must be at least 1",
        ));
    }
    let query = ImpactQuery {
        target: args.target.clone(),
        line: args.line,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::impact(&app, &query).map_err(ToolError::from)
}

/// `nasca_unknowns`: list what stored state still cannot determine (read-only).
pub fn run_unknowns(
    configured_root: &Path,
    args: &UnknownsArgs,
) -> Result<UnknownsResult, ToolError> {
    let query = UnknownsQuery {
        capability: filter_text(args.capability.as_ref()),
        subject: filter_text(args.subject.as_ref()),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::unknowns(&app, &query).map_err(ToolError::from)
}

/// `nasca_evidence`: read stored evidence, drops, and findings for one target
/// (read-only, no source reads).
pub fn run_evidence(
    configured_root: &Path,
    args: &EvidenceArgs,
) -> Result<EvidenceResult, ToolError> {
    if args.target.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "target must not be empty",
        ));
    }
    let element_kind = match args.kind.as_deref() {
        Some(kind) => Some(
            crate::cli::commands::parse_element_kind(kind)
                .map_err(|message| ToolError::new("invalid_arguments", message))?,
        ),
        None => None,
    };
    let query = EvidenceQuery {
        target: args.target.clone(),
        element_kind,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::evidence(&app, &query).map_err(ToolError::from)
}

/// `nasca_changes`: bounded contract change report between two committed
/// revisions (issue #107), read-only for the workspace.
pub fn run_changes(
    configured_root: &Path,
    args: &ChangesArgs,
) -> Result<ChangesQueryResult, ToolError> {
    let limit = bounded_query_limit(args.limit)?;
    let app = open_existing_workspace(configured_root)?;
    let pin = match app.store() {
        Some(store) => store
            .get_meta()?
            .map(|meta| meta.git_commit)
            .unwrap_or_default(),
        None => String::new(),
    };
    let from = filter_text(args.from.as_ref()).unwrap_or_else(|| pin.clone());
    if from.trim().is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "from is required when the workspace has no git pin; pass from or run nasca_init \
             in a git repository",
        ));
    }
    let to =
        filter_text(args.to.as_ref()).unwrap_or_else(|| crate::changes::DEFAULT_TO_REF.to_owned());
    let mut options = crate::changes::ChangesOptions::new(from, to);
    if let Some(spec) = filter_text(args.spec.as_ref()) {
        let _ = confine_relative_path(configured_root, &spec, "spec")?;
        options = options.with_spec(PathBuf::from(spec));
    }
    let report = crate::changes::run(configured_root, &options)
        .map_err(|err| ToolError::new(err.code(), err.to_string()))?;
    Ok(ChangesQueryResult::new(report, args.offset, limit))
}

/// `nasca_find_schema`: search stored schema tasks and verified schema
/// fragments (read-only).
pub fn run_find_schema(
    configured_root: &Path,
    args: &FindSchemaArgs,
) -> Result<SchemaSearchResult, ToolError> {
    let query = FindSchemaQuery {
        schema: filter_text(args.schema.as_ref()),
        property: filter_text(args.property.as_ref()),
        schema_type: filter_text(args.schema_type.as_ref()),
        format: filter_text(args.format.as_ref()),
        grade: filter_text(args.grade.as_ref()),
        observed: args.observed,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::find_schemas(&app, &query).map_err(ToolError::from)
}

/// Resolve the single schema/pointer/target spelling accepted by
/// `nasca_usages`.
fn usage_target(args: &UsagesArgs) -> Result<String, ToolError> {
    let mut values = Vec::new();
    for value in [&args.schema, &args.pointer, &args.target] {
        if let Some(value) = filter_text(value.as_ref()) {
            values.push(value);
        }
    }
    values.sort();
    values.dedup();
    match values.len() {
        0 => Err(ToolError::new(
            "invalid_arguments",
            "one of schema, pointer, or target is required",
        )),
        1 => Ok(values.remove(0)),
        _ => Err(ToolError::new(
            "invalid_arguments",
            "pass only one of schema, pointer, or target",
        )),
    }
}

/// `nasca_usages`: find operations referencing a schema directly or
/// transitively through `$ref` chains (read-only).
pub fn run_usages(configured_root: &Path, args: &UsagesArgs) -> Result<UsagesResult, ToolError> {
    let target = usage_target(args)?;
    let query = UsagesQuery {
        target,
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::usages(&app, &query).map_err(ToolError::from)
}

/// Resolve an optional line-range spelling from MCP arguments.
fn citation_line_range(args: &CitationsArgs) -> Result<Option<(u32, u32)>, ToolError> {
    let mut range: Option<(u32, u32)> = None;
    if let Some(lines) = args.lines.as_deref() {
        let parsed = crate::query::parse_line_range(lines)
            .map_err(|message| ToolError::new("invalid_arguments", message))?;
        range = Some(parsed);
    }
    if args.line_start.is_some() || args.line_end.is_some() {
        if range.is_some() {
            return Err(ToolError::new(
                "invalid_arguments",
                "pass either lines or line_start/line_end, not both",
            ));
        }
        let (Some(start), Some(end)) = (args.line_start, args.line_end) else {
            return Err(ToolError::new(
                "invalid_arguments",
                "line_start and line_end must be provided together",
            ));
        };
        if start == 0 || end < start {
            return Err(ToolError::new(
                "invalid_arguments",
                "line range must start at 1 and end_line must be >= start_line",
            ));
        }
        range = Some((start, end));
    }
    if let Some(line) = args.line {
        if line == 0 {
            return Err(ToolError::new(
                "invalid_arguments",
                "line must be at least 1",
            ));
        }
        if range.is_some() {
            return Err(ToolError::new(
                "invalid_arguments",
                "pass either lines/line_start/line_end or line, not both",
            ));
        }
        range = Some((line, line));
    }
    Ok(range)
}

/// `nasca_citations`: find every kept evidence element citing a file and
/// optional line range (read-only; inverse of `nasca_evidence`).
pub fn run_citations(
    configured_root: &Path,
    args: &CitationsArgs,
) -> Result<CitationsResult, ToolError> {
    let file = args.file.trim();
    if file.is_empty() {
        return Err(ToolError::new(
            "invalid_arguments",
            "file must not be empty",
        ));
    }
    let range = citation_line_range(args)?;
    let query = CitationsQuery {
        file: file.to_owned(),
        line_start: range.map(|(start, _)| start),
        line_end: range.map(|(_, end)| end),
        limit: bounded_query_limit(args.limit)?,
        offset: args.offset,
    };
    let app = open_existing_workspace(configured_root)?;
    crate::query::citations(&app, &query).map_err(ToolError::from)
}

#[cfg(test)]
mod tests;
