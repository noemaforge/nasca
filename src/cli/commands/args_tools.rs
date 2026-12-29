use super::error::{parse_batch, parse_lease_secs, parse_query_limit, parse_timeout_secs};
use crate::core::discovery::Transport;
use crate::core::evidence::ElementKind;
use crate::io::store::{DEFAULT_LEASE_TTL_SECS, TaskKind};
use clap::{Args, Subcommand, ValueEnum};
use clap_complete::Shell;
use std::path::PathBuf;

/// Task-kind filter accepted by `nasca next --kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    /// Shared schema tasks.
    Schema,
    /// Route tasks.
    Route,
    /// Requeue tasks from probe mismatches or hygiene findings.
    Requeue,
}

impl From<KindArg> for TaskKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Schema => Self::Schema,
            KindArg::Route => Self::Route,
            KindArg::Requeue => Self::Requeue,
        }
    }
}

/// Arguments for `nasca next [--kind ...] [--batch N] [--lease-secs N]`.
#[derive(Debug, Args)]
pub struct NextArgs {
    /// Restrict the claim to one task kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<KindArg>,

    /// Maximum number of tasks to claim (must be at least 1).
    #[arg(long, default_value_t = 1, value_parser = parse_batch)]
    pub batch: usize,

    /// Lease duration in seconds, between 1 and 86400 (default 300).
    #[arg(
        long = "lease-secs",
        default_value_t = DEFAULT_LEASE_TTL_SECS,
        allow_hyphen_values = true,
        value_parser = parse_lease_secs
    )]
    pub lease_secs: i64,
}

/// Arguments for `nasca submit <FILE|-> --claim-id ID`.
#[derive(Debug, Args)]
pub struct SubmitArgs {
    /// DraftFragment JSON file, or `-` to read from stdin.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// Claim id returned by `nasca next`.
    #[arg(long = "claim-id", value_name = "ID")]
    pub claim_id: String,
}

/// Arguments for `nasca renew --claim-id ID [--lease-secs N]`.
#[derive(Debug, Args)]
pub struct RenewArgs {
    /// Claim id returned by `nasca next` whose lease should be renewed.
    #[arg(long = "claim-id", value_name = "ID")]
    pub claim_id: String,

    /// Optional replacement lease duration in seconds, between 1 and 86400;
    /// omitted keeps the lease TTL the task was claimed with.
    #[arg(
        long = "lease-secs",
        allow_hyphen_values = true,
        value_parser = parse_lease_secs
    )]
    pub lease_secs: Option<i64>,
}

/// Arguments for `nasca verify [--policy PATH [--baseline PATH]]` or
/// `nasca verify --spec PATH [--evidence PATH] [--strict]`.
#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Evaluate a policy (and optionally a baseline) against the verification
    /// plan and the workspace report; prints a PolicyReport and exits 1 on
    /// violations. Without it, verify only reports the plan.
    #[arg(long = "policy", value_name = "PATH", conflicts_with = "spec")]
    pub policy: Option<PathBuf>,

    /// Override the baseline path from the policy (requires --policy).
    #[arg(long = "baseline", value_name = "PATH", requires = "policy")]
    pub baseline: Option<PathBuf>,

    /// Verify an assembled OpenAPI document and its evidence sidecar against
    /// this checkout without opening `.nasca/state.db` (portable mode).
    #[arg(long = "spec", value_name = "PATH")]
    pub spec: Option<PathBuf>,

    /// Evidence sidecar for `--spec` (default: `evidence.json` next to the
    /// spec).
    #[arg(long = "evidence", value_name = "PATH", requires = "spec")]
    pub evidence: Option<PathBuf>,

    /// In portable mode, exit `1` when a claim is stale, an evidence pointer
    /// is missing or orphaned, or the recorded commit differs from HEAD
    /// (without it these are only reported).
    #[arg(long = "strict", requires = "spec")]
    pub strict: bool,

    /// Fail when the repository has no `nasca.lock`. An existing lockfile is
    /// always enforced.
    #[arg(long = "locked")]
    pub locked: bool,

    /// Verify a bundle directory written by `nasca export` or
    /// `nasca port brief`: its signature and every file. Needs no workspace.
    #[arg(
        long = "bundle",
        value_name = "DIR",
        conflicts_with_all = ["policy", "baseline", "spec", "evidence", "strict", "locked", "sarif"]
    )]
    pub bundle: Option<PathBuf>,

    /// Public keys to trust for --bundle (default: `nasca-keys.toml` in the
    /// repository).
    #[arg(long = "trusted-keys", value_name = "PATH", requires = "bundle")]
    pub trusted_keys: Option<PathBuf>,

    /// Write the findings as SARIF 2.1.0 to PATH (`-` = stdout, which
    /// suppresses the ordinary report on stdout). Stale citations become
    /// `nasca/stale/*` results, portable coverage problems
    /// `nasca/standalone/*`, and `--policy` violations `nasca/policy/*`.
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,
}

/// Arguments for `nasca lock`.
#[derive(Debug, Args)]
pub struct LockArgs {
    /// OpenAPI document to pin (default: `openapi.yaml` in the repository).
    #[arg(long = "spec", value_name = "PATH")]
    pub spec: Option<PathBuf>,

    /// Evidence sidecar to pin (default: `evidence.json` next to the spec).
    #[arg(long = "evidence", value_name = "PATH")]
    pub evidence: Option<PathBuf>,
}

/// Arguments for `nasca keygen`.
#[derive(Debug, Args)]
pub struct KeygenArgs {
    /// New file for the secret key. An existing file is never replaced.
    #[arg(long = "out", value_name = "PATH", required = true)]
    pub out: PathBuf,
}

/// Arguments for `nasca verify-citations CLAIMS [--rev REF] [--max-span N] [--ignore-indent] [--per-claim-errors] [--relocate-across-files] [--from REV] [--relocation-limit N] [--max-file-bytes N]`.
#[derive(Debug, Args)]
pub struct VerifyCitationsArgs {
    /// JSON array of citations (`id`, `file`, `start_line`, `end_line`,
    /// `snippet` and/or `symbols`, and optional per-entry `rev`).
    #[arg(value_name = "CLAIMS")]
    pub claims: PathBuf,

    /// Default git revision (commit, branch, tag, or remote ref) for claims
    /// without their own `rev`. Each claim needs an effective revision from
    /// this flag or its own `rev`; content is read from git, never the
    /// working tree.
    #[arg(long = "rev", value_name = "REF")]
    pub rev: Option<String>,

    /// Maximum end_line - start_line (default 15, matching the citation gate;
    /// 0 disables the cap for this command only).
    #[arg(long = "max-span", value_name = "N", default_value_t = crate::io::citation_reader::MAX_SPAN_LINE_DIFF)]
    pub max_span: u32,

    /// Also strip leading ASCII whitespace when matching and relocating snippets.
    #[arg(long = "ignore-indent")]
    pub ignore_indent: bool,

    /// Report malformed claims as per-claim `invalidClaim` results instead of
    /// rejecting the whole claims list. Invalid JSON, a non-array top level,
    /// an empty array, an invalid `--rev`, and an invalid `--from` still exit 2.
    #[arg(long = "per-claim-errors")]
    pub per_claim_errors: bool,

    /// Suggest relocation candidates in other files for failed snippet claims.
    /// The citation still fails; rename matches are checked first, then all
    /// other regular files at the target commit share one search. The search
    /// skips files larger than `--max-file-bytes` and files with a NUL byte;
    /// a claim whose search skipped files has `search_skipped`, and `searches`
    /// lists those files. A snippet longer than `--max-span` allows is not
    /// searched for and has `snippet_over_max_span`.
    #[arg(long = "relocate-across-files")]
    pub relocate_across_files: bool,

    /// Base revision where cited files were last valid, used with
    /// `--relocate-across-files` for git rename detection (`git diff
    /// --find-renames`). Ignored for targets where it is not an ancestor.
    #[arg(long = "from", value_name = "REV", requires = "relocate_across_files")]
    pub from: Option<String>,

    /// Maximum cross-file relocation candidates returned per claim (default
    /// 20); the total match count is still reported. Limits only cross-file
    /// candidates and has no effect without `--relocate-across-files`.
    #[arg(
        long = "relocation-limit",
        value_name = "N",
        default_value_t = crate::verify_citations::DEFAULT_RELOCATION_CANDIDATE_LIMIT as u32,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    pub relocation_limit: u32,

    /// Largest file, in bytes, read when searching the repository for a
    /// symbol that is not in its cited file, or for a snippet with
    /// `--relocate-across-files` (default 1048576, 1 MiB; 0 removes the
    /// limit). Files with a NUL byte are always skipped. The cited files
    /// themselves are read whatever their size.
    #[arg(
        long = "max-file-bytes",
        value_name = "N",
        default_value_t = crate::verify_citations::DEFAULT_MAX_FILE_BYTES
    )]
    pub max_file_bytes: u64,
}

/// Arguments for `nasca find-schema`.
#[derive(Debug, Args)]
pub struct FindSchemaArgs {
    /// Schema name substring filter (case-insensitive).
    #[arg(long = "schema", alias = "name", value_name = "TEXT")]
    pub schema: Option<String>,

    /// Property name/path substring filter (case-insensitive).
    #[arg(long = "property", value_name = "TEXT")]
    pub property: Option<String>,

    /// Exact JSON schema type filter.
    #[arg(long = "type", value_name = "TYPE")]
    pub schema_type: Option<String>,

    /// Exact property format filter (for example uuid).
    #[arg(long = "format", value_name = "FORMAT")]
    pub format: Option<String>,

    /// Evidence grade filter (`static`, `cited`, `inferred`, `observed`,
    /// `observed:<n>`, or `unknown`).
    #[arg(long = "grade", value_name = "GRADE")]
    pub grade: Option<String>,

    /// Require an observed (`observed:<n>`) evidence grade.
    #[arg(long = "observed")]
    pub observed: bool,

    /// Maximum schema matches returned (default 20; values above 200 are
    /// clamped).
    #[arg(long = "limit", default_value_t = 20, value_parser = parse_query_limit)]
    pub limit: usize,

    /// Schema matches to skip before the returned page.
    #[arg(long = "offset", default_value_t = 0)]
    pub offset: usize,
}

/// Arguments for `nasca usages`.
#[derive(Debug, Args)]
pub struct UsagesArgs {
    /// Schema name (`User`, `schema:User`) or schema pointer.
    #[arg(long = "schema", alias = "name", value_name = "SCHEMA")]
    pub schema: Option<String>,

    /// Canonical schema pointer (`/components/schemas/User`).
    #[arg(long = "pointer", value_name = "POINTER")]
    pub pointer: Option<String>,

    /// Generic schema name or pointer spelling.
    #[arg(long = "target", value_name = "TARGET")]
    pub target: Option<String>,

    /// Maximum operation usages returned (default 20; values above 200 are
    /// clamped).
    #[arg(long = "limit", default_value_t = 20, value_parser = parse_query_limit)]
    pub limit: usize,

    /// Operation usages to skip before the returned page.
    #[arg(long = "offset", default_value_t = 0)]
    pub offset: usize,
}

/// Arguments for `nasca citations`.
///
/// Without `--claims`, queries stored workspace contract evidence (same result
/// as the `nasca_citations` MCP tool). With `--claims`, reads a
/// `verify-citations` claims file without requiring a spec, workspace, or
/// `.nasca/`.
#[derive(Debug, Args)]
pub struct CitationsArgs {
    /// JSON claims file (same format as `verify-citations`). When omitted,
    /// queries stored workspace contract evidence.
    #[arg(long = "claims", value_name = "CLAIMS")]
    pub claims: Option<PathBuf>,

    /// Repo-relative file to find claims/evidence citing.
    #[arg(long = "file", value_name = "PATH")]
    pub file: Option<String>,

    /// Optional inclusive line range `START-END` (or a single `LINE`).
    #[arg(long = "lines", value_name = "START-END")]
    pub lines: Option<String>,

    /// Git range `A..B`; returns claims citing lines changed, removed, or
    /// moved to a renamed file between A and B. Requires `--claims`.
    ///
    /// Claims are read as citing A. A claim whose file or lines do not exist
    /// at A is returned as `not_found`. For claims that cite the newer commit,
    /// reverse the range: `--changed NEW..OLD`. Reasons then describe going
    /// from NEW back to OLD, so a line added since OLD reads `removed`, and a
    /// line in a file renamed since OLD reads `renamed`.
    #[arg(long = "changed", value_name = "A..B")]
    pub changed: Option<String>,

    /// Also report claims when a change lands within N lines of the cited
    /// range, marked nearby (not direct). Requires `--changed`; an explicit
    /// `--context 0` is still validated against `--changed`.
    #[arg(long = "context", value_name = "N")]
    pub context: Option<u32>,

    /// Maximum results returned (default 20; values above 200 are clamped).
    #[arg(long = "limit", default_value_t = 20, value_parser = parse_query_limit)]
    pub limit: usize,

    /// Results to skip before the returned page.
    #[arg(long = "offset", default_value_t = 0)]
    pub offset: usize,
}

/// Arguments for `nasca assemble`.
#[derive(Debug, Args)]
pub struct AssembleArgs {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[arg(long = "inline-evidence")]
    pub inline_evidence: bool,

    /// Fail when any stored citation no longer verifies (default: warn, drop
    /// stale elements, requeue their tasks, and assemble the rest).
    #[arg(long = "strict")]
    pub strict: bool,

    /// Output directory for `openapi.yaml` and `evidence.json` (created if
    /// missing). Relative paths resolve against the repository root; defaults
    /// to the repository root itself.
    #[arg(long = "out", value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// OpenAPI `info.title` (persisted in workspace metadata and reused by
    /// later assemblies; defaults to the Cargo package name or repository
    /// directory name).
    #[arg(long = "title", value_name = "TITLE")]
    pub title: Option<String>,

    /// OpenAPI `info.version` (persisted in workspace metadata and reused by
    /// later assemblies; defaults to `0.1.0`).
    #[arg(long = "api-version", value_name = "VERSION")]
    pub api_version: Option<String>,

    /// OpenAPI `servers[].url` entry; repeatable. Must be an absolute
    /// http/https URL. When supplied, replaces the persisted server list.
    #[arg(long = "server", value_name = "URL")]
    pub server: Vec<String>,

    /// Overwrite an existing `openapi.yaml` / `evidence.json` that Nasca did
    /// not write (no matching recorded output hash).
    #[arg(long = "force")]
    pub force: bool,

    /// Show responses captured by `nasca probe --capture-examples`: `redact`
    /// puts a placeholder in place of what the security review flags, `skip`
    /// leaves out every response with something flagged in it, and `drop` shows
    /// none and deletes them and the excerpts in requeue tasks. Persisted and reused by later assemblies.
    #[arg(long = "examples", value_name = "MODE")]
    pub examples: Option<crate::examples::ExamplesMode>,
}

/// Arguments for `nasca check [--spec PATH] [--vimanam PATH]`.
#[derive(Debug, Args)]
pub struct CheckArgs {
    /// Fail when the repository has no `nasca.lock`. An existing lockfile is
    /// always enforced.
    #[arg(long = "locked")]
    pub locked: bool,

    /// Spec file to check (relative to the repository root unless absolute).
    /// Defaults to `<repo>/openapi.yaml`, assembled on demand when missing.
    #[arg(long = "spec", value_name = "PATH")]
    pub spec: Option<PathBuf>,

    /// Path or name of the `vimanam` CLI binary (default:
    /// `NASCA_VIMANAM_BIN`, then `vimanam` on `PATH`). The human-invoked CLI
    /// accepts any path; the MCP `nasca_check.vimanam` argument is restricted
    /// (see `nasca mcp --vimanam-bin`).
    #[arg(long = "vimanam", value_name = "PATH")]
    pub vimanam: Option<PathBuf>,

    /// Write the hygiene findings as SARIF 2.1.0 to PATH (`-` = stdout,
    /// which suppresses the ordinary report on stdout).
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,
}

/// Route transport accepted by `nasca register-route --transport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TransportArg {
    /// Ordinary request/response HTTP.
    Http,
    /// Server-sent events.
    Sse,
    /// WebSocket upgrade.
    Websocket,
    /// SPA/asset static fallback (`static-fallback`, alias `static_fallback`).
    #[value(name = "static-fallback", alias = "static_fallback")]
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

/// Arguments for `nasca register-route ...`.
#[derive(Debug, Args)]
pub struct RegisterRouteArgs {
    /// HTTP method (case-insensitive; canonicalized uppercase).
    #[arg(long = "method", value_name = "METHOD")]
    pub method: String,

    /// Raw route path (must start with `/`).
    #[arg(long = "path", value_name = "PATH")]
    pub path: String,

    /// Repo-relative file containing the route registration citation.
    #[arg(long = "file", value_name = "FILE")]
    pub file: String,

    /// First cited line (1-based) of the operation citation.
    #[arg(long = "start-line", value_name = "N")]
    pub start_line: u32,

    /// Last cited line (1-based, inclusive) of the operation citation.
    #[arg(long = "end-line", value_name = "N")]
    pub end_line: u32,

    /// Verbatim source snippet at [start-line..=end-line].
    #[arg(long = "snippet", value_name = "SNIPPET")]
    pub snippet: String,

    /// Optional handler citation file (requires all other handler flags).
    #[arg(
        long = "handler-file",
        value_name = "FILE",
        requires_all = ["handler_start_line", "handler_end_line", "handler_snippet"]
    )]
    pub handler_file: Option<String>,

    /// Optional handler citation first line (1-based).
    #[arg(
        long = "handler-start-line",
        value_name = "N",
        requires_all = ["handler_file", "handler_end_line", "handler_snippet"]
    )]
    pub handler_start_line: Option<u32>,

    /// Optional handler citation last line (1-based, inclusive).
    #[arg(
        long = "handler-end-line",
        value_name = "N",
        requires_all = ["handler_file", "handler_start_line", "handler_snippet"]
    )]
    pub handler_end_line: Option<u32>,

    /// Optional handler citation verbatim source snippet.
    #[arg(
        long = "handler-snippet",
        value_name = "SNIPPET",
        requires_all = ["handler_file", "handler_start_line", "handler_end_line"]
    )]
    pub handler_snippet: Option<String>,

    /// Route transport (default: http).
    #[arg(
        long = "transport",
        value_enum,
        default_value = "http",
        value_name = "TRANSPORT"
    )]
    pub transport: TransportArg,
}

/// Arguments for `nasca register-command --input <PATH|-> [--contract PATH] [--out PATH]`.
#[derive(Debug, Args)]
pub struct RegisterCommandArgs {
    /// JSON file containing a `RegisterCommandInput` payload, or `-` for stdin.
    #[arg(long = "input", value_name = "PATH")]
    pub input: PathBuf,

    /// Optional existing `cli-contract.json` whose deterministically discovered
    /// commands cannot be overridden.
    #[arg(long = "contract", value_name = "PATH")]
    pub contract: Option<PathBuf>,

    /// Optional output path for the merged `cli-contract.json`.
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,
}

/// Arguments for `nasca report [--write-baseline] [--policy PATH] [--baseline PATH] [--sarif [PATH]] [--html [PATH]]`.
#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Record the current metrics as the policy baseline after printing the
    /// report (the baseline path comes from --baseline, the policy, or
    /// `.nasca/baseline.json`).
    #[arg(long = "write-baseline")]
    pub write_baseline: bool,

    /// Policy file used to locate the baseline path (requires --write-baseline).
    #[arg(long = "policy", value_name = "PATH", requires = "write_baseline")]
    pub policy: Option<PathBuf>,

    /// Baseline output path override (requires --write-baseline).
    #[arg(long = "baseline", value_name = "PATH", requires = "write_baseline")]
    pub baseline: Option<PathBuf>,

    /// Write all findings as SARIF 2.1.0 to PATH (`-` = stdout, which
    /// suppresses the ordinary report on stdout). The export is read-only and
    /// additionally re-verifies citations and evaluates the effective policy
    /// (`nasca.toml`, or `--policy` with `--write-baseline`). With
    /// `--write-baseline`, policy results use the baseline as it was before
    /// this run: the baseline is written after the export.
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,

    /// Write the self-contained HTML evidence explorer to PATH (default:
    /// `nasca-report.html`; `-` = stdout, which suppresses the ordinary
    /// report on stdout). The file inlines all CSS and JavaScript, embeds its
    /// data as JSON, and makes no network requests. `-` cannot be combined
    /// with `--json` or `--sarif -`.
    #[arg(
        long = "html",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "nasca-report.html"
    )]
    pub html: Option<PathBuf>,
}

/// Arguments for `nasca policy <check|show|baseline>`.
#[derive(Debug, Args)]
pub struct PolicyArgs {
    /// Policy subcommand.
    #[command(subcommand)]
    pub command: PolicyCommand,
}

/// `nasca policy` subcommands.
#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    /// Evaluate the policy (and baseline) against the current workspace.
    Check(PolicyCheckArgs),
    /// Print the effective policy configuration.
    Show(PolicyShowArgs),
    /// Record the current metrics as the baseline.
    Baseline(PolicyBaselineArgs),
}

/// Arguments for `nasca policy check`.
#[derive(Debug, Args)]
pub struct PolicyCheckArgs {
    /// Policy file (default: `nasca.toml` at the repository root).
    #[arg(long = "policy", value_name = "PATH")]
    pub policy: Option<PathBuf>,

    /// Override the baseline path from the policy.
    #[arg(long = "baseline", value_name = "PATH")]
    pub baseline: Option<PathBuf>,

    /// Write the policy violations as SARIF 2.1.0 to PATH (`-` = stdout,
    /// which suppresses the ordinary report on stdout).
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,
}

/// Arguments for `nasca policy show`.
#[derive(Debug, Args)]
pub struct PolicyShowArgs {
    /// Policy file (default: `nasca.toml` at the repository root).
    #[arg(long = "policy", value_name = "PATH")]
    pub policy: Option<PathBuf>,
}

/// Arguments for `nasca policy baseline`.
#[derive(Debug, Args)]
pub struct PolicyBaselineArgs {
    /// Policy file used for thresholds and the baseline path (optional;
    /// defaults to the empty policy + `.nasca/baseline.json`).
    #[arg(long = "policy", value_name = "PATH")]
    pub policy: Option<PathBuf>,

    /// Baseline output path override.
    #[arg(long = "baseline", value_name = "PATH")]
    pub baseline: Option<PathBuf>,
}

/// Arguments for `nasca explain <TARGET> [--kind KIND]`.
#[derive(Debug, Args)]
pub struct ExplainArgs {
    /// Target to explain: a canonical JSON Pointer, a `METHOD /path` route
    /// key, a schema name or property (`User`, `User.email`, `schema User`),
    /// or a task id (`route:...`, `schema:...`, `requeue:...`).
    #[arg(value_name = "TARGET", num_args = 1.., required = true)]
    pub target: Vec<String>,

    /// Restrict evidence, drops, and semantic findings to one element kind
    /// (`operation`, `param`, `requestField`, `responseField`, `statusCode`,
    /// `header`, `security`, `description`; kebab-case accepted).
    #[arg(long = "kind", value_name = "KIND", value_parser = parse_element_kind)]
    pub kind: Option<ElementKind>,
}

/// Parse an element-kind filter spelling (canonical camelCase or kebab-case).
///
/// Shared by the CLI `--kind` flag and the MCP `nasca_explain.kind` argument.
pub fn parse_element_kind(value: &str) -> Result<ElementKind, String> {
    let canonical = match value {
        "request-field" => Some(ElementKind::RequestField),
        "response-field" => Some(ElementKind::ResponseField),
        "status-code" => Some(ElementKind::StatusCode),
        _ => None,
    };
    canonical
        .or_else(|| ElementKind::parse(value))
        .ok_or_else(|| {
            format!(
                "invalid element kind {value:?}: expected one of operation, param, \
             requestField, responseField, statusCode, header, security, description"
            )
        })
}

/// Arguments for `nasca demo [--keep]`.
///
/// The demo always runs in its own temporary workspace, so the global
/// `--repo` flag has no effect on it.
#[derive(Debug, Args)]
#[command(
    after_help = "The global --repo flag has no effect: the demo always runs in its own temporary workspace."
)]
pub struct DemoArgs {
    /// Keep the temporary demo workspace instead of deleting it on exit.
    #[arg(long)]
    pub keep: bool,
}

/// Arguments for `nasca doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// Path or name of the `vimanam` CLI binary (default:
    /// `NASCA_VIMANAM_BIN`, then `vimanam` on `PATH`), as for `nasca check`.
    #[arg(long = "vimanam", value_name = "PATH")]
    pub vimanam: Option<PathBuf>,
}

/// Default repo-relative probe plan filename.
pub const DEFAULT_PROBE_CONFIG: &str = crate::io::probe_runner::DEFAULT_PROBE_PLAN_FILE;

/// Arguments for `nasca probe`.
#[derive(Debug, Args)]
pub struct ProbeArgs {
    /// Probe plan TOML path, relative to the repository root unless absolute.
    #[arg(long = "config", value_name = "PATH", default_value = DEFAULT_PROBE_CONFIG)]
    pub config: PathBuf,

    /// Permit a remote base_url host (must be paired with --confirm-remote).
    #[arg(long = "allow-remote")]
    pub allow_remote: bool,

    /// Explicitly confirm remote probing (paired with --allow-remote).
    #[arg(long = "confirm-remote")]
    pub confirm_remote: bool,

    /// Also send an unauthenticated copy of each step to verify security guards.
    #[arg(long = "check-unauthenticated")]
    pub check_unauthenticated: bool,

    /// Keep the bodies of successful JSON responses in the workspace, unfiltered
    /// and with any personal data in them. `nasca assemble --examples` shows
    /// them, filtered, as examples in the contract.
    #[arg(long = "capture-examples")]
    pub capture_examples: bool,

    /// Per-exchange timeout in seconds (default: 10).
    #[arg(long = "timeout-secs", value_name = "N", value_parser = parse_timeout_secs)]
    pub timeout_secs: Option<u64>,

    /// Generate a probe-plan skeleton from the assembled spec instead of
    /// executing a plan. Mutually exclusive with --config and the execution
    /// flags above.
    #[arg(
        long = "plan-from-spec",
        conflicts_with_all = [
            "config",
            "allow_remote",
            "confirm_remote",
            "check_unauthenticated",
            "capture_examples",
            "timeout_secs"
        ]
    )]
    pub plan_from_spec: bool,

    /// Output path for --plan-from-spec (relative to the repository root
    /// unless absolute; default: nasca.probe.toml).
    #[arg(long = "out", value_name = "PATH", requires = "plan_from_spec")]
    pub out: Option<PathBuf>,

    /// Overwrite an existing probe plan file with --plan-from-spec.
    #[arg(long = "force", requires = "plan_from_spec")]
    pub force: bool,

    /// With --plan-from-spec, also write steps that send invalid input and
    /// expect the server to refuse it.
    #[arg(long = "negative", requires = "plan_from_spec")]
    pub negative: bool,

    /// Seed for the invalid values of --negative (default: 0). The same
    /// contract and seed give the same plan.
    #[arg(
        long = "seed",
        value_name = "N",
        requires = "negative",
        value_parser = clap::value_parser!(u64).range(..=i64::MAX as u64)
    )]
    pub seed: Option<u64>,
}

/// Arguments for `nasca completions <SHELL>`.
#[derive(Debug, Args)]
pub struct CompletionsArgs {
    /// Shell to generate completions for.
    #[arg(value_enum, value_name = "SHELL")]
    pub shell: Shell,
}

/// Arguments for `nasca mcp [--repo PATH] [--allow-remote-probes] [--vimanam-bin PATH]`.
///
/// The repository root comes from the global `--repo PATH` flag (default `.`).
/// Stdout is reserved for MCP protocol frames; diagnostics go to stderr only.
#[derive(Debug, Args)]
pub struct McpArgs {
    /// Let `nasca_probe` honour `allow_remote` + `confirm_remote` (otherwise
    /// remote probe requests are refused with `remote_not_permitted`).
    #[arg(long = "allow-remote-probes")]
    pub allow_remote_probes: bool,

    /// `vimanam` binary for `nasca_check` (default: `NASCA_VIMANAM_BIN`, then
    /// `vimanam` on `PATH`). The MCP `vimanam` argument may name exactly this
    /// value, `NASCA_VIMANAM_BIN`, or the bare name `vimanam`, nothing else.
    #[arg(long = "vimanam-bin", value_name = "PATH")]
    pub vimanam_bin: Option<PathBuf>,
}

/// Arguments for `nasca serve`.
///
/// The contract is that of the workspace in `--repo PATH` (default `.`), or a
/// bundle. Stdout is reserved for MCP protocol frames.
#[derive(Debug, Args)]
#[command(
    after_help = "Operations that need a credential get the value of NASCA_PROBE_TOKEN. The agent does not see it."
)]
pub struct ServeArgs {
    /// Serve a bundle directory written by `nasca export`. Needs no workspace.
    #[arg(long = "bundle", value_name = "DIR")]
    pub bundle: Option<PathBuf>,

    /// Public keys to trust for --bundle (default: `nasca-keys.toml` in the
    /// repository, when there is one). With keys the bundle must be signed.
    #[arg(long = "trusted-keys", value_name = "PATH", requires = "bundle")]
    pub trusted_keys: Option<PathBuf>,

    /// Origin of the API.
    #[arg(long = "base-url", value_name = "URL", default_value = crate::serve::DEFAULT_BASE_URL)]
    pub base_url: String,

    /// Also offer operations that are not GET. They can change or delete data.
    #[arg(long = "allow-mutations")]
    pub allow_mutations: bool,

    /// Permit a --base-url that is not this machine (must be paired with
    /// --confirm-remote).
    #[arg(long = "allow-remote")]
    pub allow_remote: bool,

    /// Explicitly confirm sending requests to another machine (paired with
    /// --allow-remote).
    #[arg(long = "confirm-remote")]
    pub confirm_remote: bool,

    /// Most operations that get a tool each. When more are offered there is one
    /// tool, `call_api`, for all of them.
    #[arg(long = "tool-threshold", value_name = "N", default_value_t = crate::serve::DEFAULT_TOOL_THRESHOLD)]
    pub tool_threshold: usize,

    /// Timeout of each request in seconds (default: 10).
    #[arg(long = "timeout-secs", value_name = "N", value_parser = parse_timeout_secs)]
    pub timeout_secs: Option<u64>,
}
