//! Argument schemas for report, explain, query, check, and probe tools.

use super::*;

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

pub(super) fn default_find_limit() -> usize {
    20
}

pub(super) fn default_impact_limit() -> usize {
    20
}

pub(super) fn default_unknowns_limit() -> usize {
    50
}

pub(super) fn default_evidence_limit() -> usize {
    20
}

pub(super) fn default_changes_limit() -> usize {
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

pub(super) fn default_probe_config() -> Option<String> {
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
