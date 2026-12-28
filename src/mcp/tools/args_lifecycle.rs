//! Argument schemas for workspace lifecycle and task tools.

use super::*;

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

pub(super) fn default_batch() -> usize {
    1
}

pub(super) fn default_lease_secs() -> i64 {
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

pub(super) fn submit_fragment_schema(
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

pub(super) fn deserialize_string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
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

pub(super) fn string_or_vec_schema(
    _generator: &mut schemars::generate::SchemaGenerator,
) -> schemars::Schema {
    schemars::json_schema!({
        "oneOf": [
            { "type": "string" },
            { "type": "array", "items": { "type": "string" } }
        ]
    })
}
