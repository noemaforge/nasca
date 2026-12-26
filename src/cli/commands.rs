//! CLI subcommand definitions and handlers over [`crate::app::App`].
//!
//! # Command surface (T4.4 + T4.5)
//!
//! This module owns the commands backed by the [`crate::app::App`] service
//! layer:
//!
//! - `nasca init [REPO] [--repin]`
//! - `nasca discover [REPO] [--include GLOB]... [--include-tests]`
//! - `nasca refresh [--since REF] ...`
//! - `nasca changes --from REF [--to REF] [--spec PATH] [--vimanam PATH] [--profile standard|port]` or `nasca changes --spec-a PATH --spec-b PATH [--evidence-a PATH] [--evidence-b PATH]`; the port profile also takes `[--sarif [PATH]]`
//! - `nasca next [--kind schema|route|requeue] [--batch N] [--lease-secs N]`
//! - `nasca submit <FILE|-> --claim-id ID`
//! - `nasca renew --claim-id ID [--lease-secs N]`
//! - `nasca verify [--policy PATH [--baseline PATH]] [--sarif [PATH]]`
//! - `nasca verify --spec PATH [--evidence PATH] [--strict] [--sarif [PATH]]` (portable
//!   verification of an assembled pair without a workspace)
//! - `nasca verify-citations CLAIMS [--rev REF] [--max-span N] [--ignore-indent] [--per-claim-errors] [--relocate-across-files] [--from REV] [--relocation-limit N] [--max-file-bytes N]`
//!   (read-only verification of a citation list against git commits, without a
//!   workspace)
//! - `nasca find-schema [--schema TEXT] [--property TEXT] [--type TYPE] [--format FORMAT] [--grade GRADE] [--observed] [--limit N] [--offset N]`
//!   (schema-centric stored query; MCP `nasca_find_schema` counterpart)
//! - `nasca usages (--schema NAME | --pointer POINTER | --target NAME_OR_POINTER) [--limit N] [--offset N]`
//!   (direct/transitive `$ref` operation usage graph; MCP `nasca_usages` counterpart)
//! - `nasca citations [--file PATH] [--lines START-END] [--claims CLAIMS] [--changed A..B] [--context N] [--limit N] [--offset N]`
//!   (workspace contract citations when `--claims` is omitted; no-workspace
//!   claims-file file/line or changed/context query with `--claims`; MCP
//!   `nasca_citations` counterpart for workspace mode)
//! - `nasca assemble [--inline-evidence] [--strict] [--out DIR] [--title TITLE] [--api-version VERSION] [--server URL]... [--force]`
//! - `nasca check [--spec PATH] [--vimanam PATH] [--sarif [PATH]]`
//! - `nasca register-route --method M --path P --file F --start-line N --end-line N --snippet S ...`
//! - `nasca report [--write-baseline] [--policy PATH] [--baseline PATH] [--sarif [PATH]] [--html [PATH]]`
//! - `nasca policy check|show|baseline` (`check`/`baseline` take
//!   `[--policy PATH] [--baseline PATH]`; `check` also takes `[--sarif [PATH]]`;
//!   `show` takes `[--policy PATH]`)
//! - `nasca review-security [--spec PATH [--evidence PATH]] [--overrides PATH] [--out PATH] [--sarif [PATH]]`
//!   (advisory: names the elements that look sensitive)
//! - `nasca explain <TARGET> [--kind KIND]`
//! - `nasca demo [--keep]`
//! - `nasca doctor [--vimanam PATH]`
//! - `nasca probe --config nasca.probe.toml [--allow-remote] [--confirm-remote] [--check-unauthenticated] [--timeout-secs N]`
//! - `nasca probe --plan-from-spec [--out PATH] [--force]`
//! - `nasca mcp [--repo PATH] [--allow-remote-probes] [--vimanam-bin PATH]` (serves the stdio MCP tools + `nasca_spec_repo` prompt)
//! - `nasca completions <SHELL>` (prints a completion script for bash, zsh,
//!   fish, PowerShell, or Elvish)
//!
//! # Repository selection
//!
//! Every subcommand accepts the global `--repo PATH` option (default `.`).
//! `init` and `discover` additionally accept an optional positional `REPO`,
//! matching the blueprint's `nasca init [REPO]` spelling. When both are
//! supplied, the positional `REPO` wins; otherwise an explicit `--repo` is
//! used, and finally `.`.
//!
//! # `--json` and exit codes
//!
//! `--json` is a global flag accepted before or after the subcommand. On
//! success it prints the same structured payload as the [`crate::app`]
//! service layer (or [`InitResult`] for `init`, which has no service-layer
//! return type) as pretty JSON on stdout.
//!
//! - `0`: success.
//! - `2`: clap usage/validation error (unknown flag, missing argument,
//!   invalid `--kind`, `--batch` below 1, ...), or `verify-citations` bad
//!   input (malformed/empty claims JSON, non-array top level, empty claims
//!   array, invalid `--rev`/`--from`, or without `--per-claim-errors` invalid
//!   claim shape, duplicate id/JSON key, unsafe path, or missing/invalid
//!   per-claim `rev`), or claims-mode `nasca citations --claims` bad input
//!   (same claim shape/snippet-or-symbols/symbols/path/duplicate-id checks,
//!   `1 <= start_line <= end_line` sanity, invalid/unresolvable present
//!   `rev`, invalid `--lines`, or invalid `A..B`; errors use
//!   `invalid_input`, `invalid_git_ref`, or `usage_error`). With
//!   `--per-claim-errors`, claim shape, duplicate id/JSON key, unsafe path,
//!   and per-claim `rev` problems become exit `1` `invalidClaim` results
//!   instead, while malformed JSON, non-array/empty arrays, invalid `--rev`,
//!   and invalid `--from` remain exit `2`.
//! - `1`: runtime or [`crate::app::AppError`]. Human mode prints
//!   `nasca: <message>` to stderr. With `--json`, stderr receives one
//!   structured JSON object
//!   `{"error":{"code":"<kind>","message":"<message>"}}` and stdout stays
//!   empty. `doctor` hard failures and failed `verify-citations` reports also
//!   exit `1` after printing their full report (no error envelope), including
//!   `--per-claim-errors` `invalidClaim` results and failed claims with
//!   `--relocate-across-files` suggestions; error messages never echo
//!   submitted fragment payloads or environment secrets.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use serde::{Deserialize, Serialize};

use crate::adapters::SchemaSelection;
use crate::app::{
    App, AppError, AssembleOptions, CheckResult, CheckStatus, GitExcludeStatus, ProbeAppResult,
    ProbeOptions, ProbePlanOptions, ProbePlanResult, RegisterRouteInput, RegisterRouteResult,
    Report, VerifyResult,
};
use crate::completeness::CompletenessSummary;
use crate::core::discovery::Transport;
use crate::core::evidence::ElementKind;
use crate::core::fragment::Citation;
use crate::core::probe::NegativeVerdict;
use crate::doctor::{DoctorOptions, DoctorReport};
use crate::explain::{ExplainQuery, Explanation};
use crate::io::probe_runner::NegativeSummary;
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::{
    DEFAULT_LEASE_TTL_SECS, MAX_LEASE_TTL_SECS, MIN_LEASE_TTL_SECS, StoreError, TaskKind,
    format_timestamp, unix_now,
};
use crate::io::vimanam::VimanamOptions;
use crate::policy::{
    Baseline, BaselineState, PolicyConfig, PolicyError, PolicyMetrics, PolicyReport, git_head,
};
use crate::sarif::{SarifFinding, SarifLog};

/// Top-level `nasca` command line.
#[derive(Debug, Parser)]
#[command(
    name = "nasca",
    version,
    about = "Generate citation-backed OpenAPI 3.1.0 specifications from source code",
    long_about = None
)]
pub struct Cli {
    /// Repository root (default: current directory).
    #[arg(long = "repo", global = true, value_name = "PATH", id = "global_repo")]
    pub repo: Option<PathBuf>,

    /// Emit machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Subcommand to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Supported `nasca` subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Initialize `.nasca/state.db` and pin repo root + git SHA.
    Init(InitArgs),
    /// Run adapters and enqueue shared schema tasks, route tasks, and exclusions.
    Discover(DiscoverArgs),
    /// Reconcile the workspace with source changes since a git ref.
    Refresh(RefreshArgs),
    /// Report contract changes (with evidence) between two git revisions.
    Changes(ChangesArgs),
    /// Lease the next batch of tasks with source spans and verified `$ref` index.
    Next(NextArgs),
    /// Verify citations for a DraftFragment JSON payload and store kept elements.
    Submit(SubmitArgs),
    /// Verify a JSON list of citations against git commits without a workspace.
    VerifyCitations(VerifyCitationsArgs),
    /// Search stored schemas by schema/property name, type, format, or grade.
    FindSchema(FindSchemaArgs),
    /// Find operations referencing a schema directly or transitively.
    Usages(UsagesArgs),
    /// Find evidence or claims citing a file, line range, or changed lines.
    Citations(CitationsArgs),
    /// Refresh `claimed_at` for tasks still claimed under a claim id.
    Renew(RenewArgs),
    /// Re-verify stored citations, or an assembled spec/evidence pair, without writing.
    ///
    /// Workspace mode (default, or `--policy`) re-checks `.nasca/state.db`
    /// rows against the working tree. Portable mode (`--spec`, optionally
    /// `--evidence`/`--strict`) checks an emitted `openapi.yaml` +
    /// `evidence.json` pair against the checkout without opening a workspace.
    Verify(VerifyArgs),
    /// Pin the contract and its evidence in `nasca.lock`, which `verify` and
    /// `check` then enforce.
    Lock(LockArgs),
    /// Make an ed25519 key for signing bundles.
    Keygen(KeygenArgs),
    /// Emit OpenAPI 3.1 `openapi.yaml` + `evidence.json` from verified fragments.
    Assemble(AssembleArgs),
    /// Run `vimanam surface` hygiene checks and enqueue requeue tasks.
    Check(CheckArgs),
    /// Register a citation-gated fallback route missed by deterministic adapters.
    RegisterRoute(RegisterRouteArgs),
    /// Print route coverage, drop rate, evidence mix, hygiene, completeness, and probe stats.
    Report(ReportArgs),
    /// Evaluate policy thresholds and baselines, or record a baseline.
    Policy(PolicyArgs),
    /// Explain stored provenance for one operation, schema, property, task, or drop.
    Explain(ExplainArgs),
    /// Run a bundled end-to-end example offline with prerecorded drafts.
    Demo(DemoArgs),
    /// Diagnose repository, workspace, and integration readiness.
    Doctor(DoctorArgs),
    /// Write a self-contained contract bundle: spec, evidence, source map and
    /// operation index.
    Export(ExportArgs),
    /// Name the parameters, headers and fields that look sensitive. Advisory:
    /// findings are guesses from names and formats and never fail the command.
    ReviewSecurity(ReviewSecurityArgs),
    /// Generate per-operation artifacts for a cross-language port.
    Port(PortArgs),
    /// Execute a live probe plan, upgrade cited→observed, and enqueue mismatches.
    Probe(ProbeArgs),
    /// Serve the Nasca MCP tools and nasca_spec_repo prompt over stdio (newline-delimited JSON-RPC 2.0).
    Mcp(McpArgs),

    /// Let an agent call the API over MCP (stdio), by its contract. GET only and
    /// this machine only, unless you allow more.
    Serve(ServeArgs),
    /// Print a shell completion script to stdout.
    ///
    /// The script is always raw text: the global `--json` and `--repo` flags
    /// have no effect on this command.
    Completions(CompletionsArgs),
}

/// Arguments for `nasca init [REPO] [--repin]`.
#[derive(Debug, Args)]
pub struct InitArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "init_repo")]
    pub repo: Option<PathBuf>,

    /// Accept a new git HEAD when the existing workspace was pinned at a
    /// different commit (without this flag init reports drift and keeps the
    /// old pin).
    #[arg(long = "repin")]
    pub repin: bool,
}

/// Schema reachability mode accepted by `nasca discover --schemas`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SchemasArg {
    /// Keep only schemas reachable from discovered route handlers; park the
    /// rest as `excluded` with reason `unreachable_schema`.
    Reachable,
    /// Keep every discovered schema (pre-#90 behavior).
    All,
}

impl From<SchemasArg> for SchemaSelection {
    fn from(value: SchemasArg) -> Self {
        match value {
            SchemasArg::Reachable => Self::Reachable,
            SchemasArg::All => Self::All,
        }
    }
}

/// Arguments for `nasca discover [REPO] [--include GLOB]... [--include-tests] [--schemas MODE]`.
#[derive(Debug, Args)]
pub struct DiscoverArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "discover_repo")]
    pub repo: Option<PathBuf>,

    /// Restrict discovery to files matching GLOB (repeatable).
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,

    /// Include test code (`tests/`, `benches/`, `examples/`, `#[cfg(test)]`
    /// items, Python `test_*.py`/`*_test.py`/`conftest.py`) as API surface.
    #[arg(long = "include-tests")]
    pub include_tests: bool,

    /// Schema selection: `reachable` keeps schemas reachable from route
    /// handlers and parks unreachable ones as excluded; `all` keeps every
    /// discovered schema. Defaults to `reachable`.
    #[arg(
        long = "schemas",
        value_enum,
        default_value = "reachable",
        value_name = "MODE"
    )]
    pub schemas: SchemasArg,
}

/// Arguments for `nasca refresh [--since REF] [--include GLOB]...
/// [--include-tests] [--schemas MODE] [--dry-run] [--repin]`.
#[derive(Debug, Args)]
pub struct RefreshArgs {
    /// Git ref to diff against (commit, branch, tag, or remote ref). Defaults
    /// to the workspace pin recorded by `nasca init`.
    #[arg(long = "since", value_name = "REF")]
    pub since: Option<String>,

    /// Restrict re-discovery to files matching GLOB (repeatable). Should
    /// match the globs used for the original discovery.
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,

    /// Include test code (`tests/`, `benches/`, `examples/`, `#[cfg(test)]`
    /// items, Python `test_*.py`/`*_test.py`/`conftest.py`) as API surface.
    #[arg(long = "include-tests")]
    pub include_tests: bool,

    /// Schema selection used for re-discovery: `reachable` keeps schemas
    /// reachable from route handlers and parks unreachable ones as excluded;
    /// `all` keeps every discovered schema. Defaults to `reachable`.
    #[arg(
        long = "schemas",
        value_enum,
        default_value = "reachable",
        value_name = "MODE"
    )]
    pub schemas: SchemasArg,

    /// Report what would be requeued/enqueued/removed without mutating the
    /// workspace or moving the pin.
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// Move the workspace pin (`meta.git_commit`) to HEAD after a successful
    /// refresh (without it the pin is left unchanged, like `init` drift).
    #[arg(long = "repin")]
    pub repin: bool,
}

/// Profile selected by `nasca changes --profile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ProfileArg {
    /// Existing breaking/review/non-breaking change report.
    Standard,
    /// Strict port conformance gate over structural fingerprints.
    Port,
}

impl From<ProfileArg> for crate::changes::ChangeProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Standard => Self::Standard,
            ProfileArg::Port => Self::Port,
        }
    }
}

/// Parse `--accept-fingerprint-skew X:Y`.
fn parse_fingerprint_skew(value: &str) -> Result<crate::changes::FingerprintSkew, String> {
    crate::changes::FingerprintSkew::parse(value)
}

/// Arguments for `nasca changes` (git revisions or plain-files comparison,
/// standard report or port conformance gate).
#[derive(Debug, Args)]
pub struct ChangesArgs {
    /// Older git revision (commit, branch, tag, or remote ref). Required in
    /// git mode; mutually exclusive with --spec-a/--spec-b.
    #[arg(
        long = "from",
        value_name = "REF",
        required_unless_present_any = ["spec_a", "spec_b"],
        conflicts_with_all = ["spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub from: Option<String>,

    /// Newer git revision (default: HEAD). Only committed revisions are
    /// compared; uncommitted working-tree changes are ignored with a warning.
    #[arg(
        long = "to",
        value_name = "REF",
        conflicts_with_all = ["spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub to: Option<String>,

    /// Committed spec path read at both revisions (its sibling
    /// `evidence.json` is read alongside it) instead of assembling the
    /// workspace into throwaway worktrees.
    #[arg(
        long = "spec",
        value_name = "PATH",
        conflicts_with_all = ["spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub spec: Option<PathBuf>,

    /// Plain-files mode: older standalone spec path (read-only, no git).
    #[arg(
        long = "spec-a",
        value_name = "PATH",
        requires = "spec_b",
        conflicts_with_all = ["from", "to", "spec"]
    )]
    pub spec_a: Option<PathBuf>,

    /// Plain-files mode: newer standalone spec path (read-only, no git).
    #[arg(
        long = "spec-b",
        value_name = "PATH",
        requires = "spec_a",
        conflicts_with_all = ["from", "to", "spec"]
    )]
    pub spec_b: Option<PathBuf>,

    /// Plain-files mode: older evidence sidecar (default: sibling
    /// `evidence.json` next to --spec-a).
    #[arg(
        long = "evidence-a",
        value_name = "PATH",
        requires = "spec_a",
        conflicts_with_all = ["from", "to", "spec"]
    )]
    pub evidence_a: Option<PathBuf>,

    /// Plain-files mode: newer evidence sidecar (default: sibling
    /// `evidence.json` next to --spec-b).
    #[arg(
        long = "evidence-b",
        value_name = "PATH",
        requires = "spec_b",
        conflicts_with_all = ["from", "to", "spec"]
    )]
    pub evidence_b: Option<PathBuf>,

    /// Path or name of the `vimanam` CLI binary for the structural diff
    /// (default: `NASCA_VIMANAM_BIN`, then `vimanam` on `PATH`). Degrades to
    /// Nasca's own diff when the binary or its `diff` subcommand is missing.
    #[arg(long = "vimanam", value_name = "PATH")]
    pub vimanam: Option<PathBuf>,

    /// Diff profile: `standard` (default) reports breaking/review/non-breaking
    /// changes; `port` is the strict fingerprint conformance gate.
    #[arg(
        long = "profile",
        value_enum,
        default_value = "standard",
        value_name = "PROFILE"
    )]
    pub profile: ProfileArg,

    /// Port profile: permit added fingerprint deltas (PORT-ADDED).
    #[arg(long = "allow-added")]
    pub allow_added: bool,

    /// Port profile: permit missing fingerprint deltas (PORT-MISSING).
    #[arg(long = "allow-missing")]
    pub allow_missing: bool,

    /// Port profile: downgrade missing evidence (no evidence.json, or port
    /// elements it does not support) to a loud warning.
    #[arg(long = "skip-evidence")]
    pub skip_evidence: bool,

    /// Port profile: accept one exact fingerprint version pair (X:Y, for
    /// example 1:2); warns and diffs best-effort instead of failing on skew.
    #[arg(
        long = "accept-fingerprint-skew",
        value_name = "X:Y",
        value_parser = parse_fingerprint_skew
    )]
    pub accept_fingerprint_skew: Option<crate::changes::FingerprintSkew>,

    /// Port brief bundle whose manifest operation list scopes the gate.
    #[arg(long = "briefs", value_name = "DIR")]
    pub briefs: Option<PathBuf>,

    /// Port profile, plain-files mode: the port's source checkout. Verifies
    /// the port's citations there; without it citations are not checked.
    #[arg(long = "port-source", value_name = "DIR", requires = "spec_b")]
    pub port_source: Option<PathBuf>,

    /// Write port-gate records as SARIF 2.1.0 to PATH (`-` = stdout, which
    /// suppresses the ordinary report). Requires --profile port.
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,
}

/// Arguments for `nasca export`.
#[derive(Debug, Args)]
pub struct ExportArgs {
    /// What to write: a bundle directory, or one Markdown view for an agent on
    /// stdout.
    #[arg(long = "format", value_name = "FORMAT", value_enum, default_value_t = ExportFormat::Bundle)]
    pub format: ExportFormat,

    /// New or empty output directory for the bundle. Required for a bundle.
    #[arg(long = "out", value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// Longest agent view, in characters (about 4 per token). What does not fit
    /// is counted in the view. Without it the view is complete.
    #[arg(long = "budget", value_name = "CHARACTERS")]
    pub budget: Option<usize>,

    /// Export this OpenAPI document instead of the workspace. No workspace or
    /// source checkout is needed, and citations are not re-verified.
    #[arg(long = "spec", value_name = "PATH")]
    pub spec: Option<PathBuf>,

    /// Evidence sidecar of --spec (default: sibling `evidence.json`).
    #[arg(long = "evidence", value_name = "PATH", requires = "spec")]
    pub evidence: Option<PathBuf>,

    /// Sign the manifest with this secret key file (see `nasca keygen`).
    #[arg(long = "sign-key", value_name = "PATH")]
    pub sign_key: Option<PathBuf>,
}

/// Arguments for `nasca review-security`.
#[derive(Debug, Args)]
pub struct ReviewSecurityArgs {
    /// Review this OpenAPI document instead of the workspace. Citations are not
    /// re-verified.
    #[arg(long = "spec", value_name = "PATH")]
    pub spec: Option<PathBuf>,

    /// Evidence sidecar of --spec (default: sibling `evidence.json`).
    #[arg(long = "evidence", value_name = "PATH", requires = "spec")]
    pub evidence: Option<PathBuf>,

    /// Overrides and rules of your own (default: `security-overrides.toml` in
    /// the repository root, if it exists).
    #[arg(long = "overrides", value_name = "PATH")]
    pub overrides: Option<PathBuf>,

    /// Also write the JSON report to this file.
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,

    /// Write the findings as SARIF 2.1.0 to PATH (`-` = stdout, which
    /// suppresses the ordinary report). They are warnings or notes, never
    /// errors.
    #[arg(
        long = "sarif",
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "-"
    )]
    pub sarif: Option<PathBuf>,
}

/// What `nasca export` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ExportFormat {
    /// The contract bundle directory.
    Bundle,
    /// One Markdown view with inline citations, for an agent's context.
    Agent,
}

/// Arguments for `nasca port`.
#[derive(Debug, Args)]
pub struct PortArgs {
    /// Port artifact command.
    #[command(subcommand)]
    pub command: PortCommand,
}

/// Supported `nasca port` subcommands.
#[derive(Debug, Subcommand)]
pub enum PortCommand {
    /// Generate deterministic JSON + Markdown operation briefs.
    Brief(PortBriefArgs),
    /// Check that a port's contract covers a probe plan, without a server.
    CheckPlan(PortCheckPlanArgs),
    /// Compare the latest probe runs of two workspaces (advisory).
    CompareProbes(PortCompareProbesArgs),
}

/// Arguments for `nasca port check-plan`.
#[derive(Debug, Args)]
pub struct PortCheckPlanArgs {
    /// Probe plan TOML, usually generated from the original.
    #[arg(long = "config", value_name = "PATH", default_value = DEFAULT_PROBE_CONFIG)]
    pub config: PathBuf,

    /// The port's OpenAPI document.
    #[arg(long = "spec", value_name = "PATH", required = true)]
    pub spec: PathBuf,
}

/// Arguments for `nasca port compare-probes`.
#[derive(Debug, Args)]
pub struct PortCompareProbesArgs {
    /// Repository root of the original, with its Nasca workspace.
    #[arg(long = "original", value_name = "DIR", required = true)]
    pub original: PathBuf,

    /// Repository root of the port, with its Nasca workspace.
    #[arg(long = "port", value_name = "DIR", required = true)]
    pub port: PathBuf,
}

/// Arguments for `nasca port brief`.
#[derive(Debug, Args)]
pub struct PortBriefArgs {
    /// Select an operation by operationId, `METHOD /path`, canonical pointer,
    /// or slug. Repeatable; the default selects every operation.
    #[arg(long = "operation", value_name = "SELECTOR")]
    pub operations: Vec<String>,

    /// Embed the generated probe step for each selected operation.
    #[arg(long = "probe-steps")]
    pub probe_steps: bool,

    /// New or empty output directory for the port brief bundle.
    #[arg(long = "out", value_name = "DIR", required = true)]
    pub out: PathBuf,

    /// Sign the manifest with this secret key file (see `nasca keygen`).
    #[arg(long = "sign-key", value_name = "PATH")]
    pub sign_key: Option<PathBuf>,
}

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
    exit_code: i32,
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
fn parse_batch(value: &str) -> Result<usize, String> {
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
fn parse_query_limit(value: &str) -> Result<usize, String> {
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
fn parse_lease_secs(value: &str) -> Result<i64, String> {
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
fn parse_timeout_secs(value: &str) -> Result<u64, String> {
    let secs: u64 = value
        .parse()
        .map_err(|_| format!("invalid timeout {value:?}: expected an integer >= 1"))?;
    if secs == 0 {
        return Err("timeout must be at least 1 second".to_owned());
    }
    Ok(secs)
}

/// Resolve the repository root: positional first, then `--repo`, then `.`.
fn resolve_repo(global: Option<&Path>, positional: Option<&Path>) -> PathBuf {
    positional
        .or(global)
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Dispatch an already-parsed [`Cli`], returning the process exit code.
///
/// Most commands return `0` on success; `doctor` returns `1` when a check is a
/// hard failure and `verify-citations` returns `1` when any citation fails
/// (both print their full report without an error envelope). `verify-citations`
/// bad input returns `Err` with exit code `2`.
pub fn dispatch(cli: Cli) -> Result<i32, CliError> {
    let json = cli.json;
    let global_repo = cli.repo;
    match cli.command {
        Command::Init(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let result = run_init(&repo, args.repin)?;
            if json {
                print_json(&result)?;
            } else {
                print_init_human(&result)?;
            }
        }
        Command::Discover(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let summary = run_discover(&repo, &args.include, args.include_tests, args.schemas)?;
            if json {
                print_json(&summary)?;
            } else {
                print_discover_human(&summary)?;
            }
        }
        Command::Refresh(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let summary = run_refresh(&repo, &args)?;
            if json {
                print_json(&summary)?;
            } else {
                print_refresh_human(&summary)?;
            }
        }
        Command::Changes(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let profile: crate::changes::ChangeProfile = args.profile.into();
            if profile == crate::changes::ChangeProfile::Standard
                && (args.allow_added
                    || args.allow_missing
                    || args.skip_evidence
                    || args.accept_fingerprint_skew.is_some()
                    || args.briefs.is_some()
                    || args.port_source.is_some())
            {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--allow-added, --allow-missing, --skip-evidence, --accept-fingerprint-skew, --briefs, and --port-source require --profile port",
                    2,
                ));
            }
            if profile == crate::changes::ChangeProfile::Standard && args.sarif.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "changes --sarif requires --profile port; standard-profile findings have no SARIF mapping",
                    2,
                ));
            }
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            let from = args.from.unwrap_or_default();
            let to = args
                .to
                .unwrap_or_else(|| crate::changes::DEFAULT_TO_REF.to_owned());
            let mut options = crate::changes::ChangesOptions::new(from, to).with_profile(profile);
            if let Some(spec) = args.spec {
                options = options.with_spec(spec);
            }
            if let (Some(spec_a), Some(spec_b)) = (args.spec_a, args.spec_b) {
                options = options.with_plain_specs(spec_a, spec_b);
            }
            if let Some(evidence_a) = args.evidence_a {
                options = options.with_evidence_a(evidence_a);
            }
            if let Some(evidence_b) = args.evidence_b {
                options = options.with_evidence_b(evidence_b);
            }
            if let Some(vimanam) = args.vimanam {
                options = options.with_vimanam(vimanam);
            }
            options = options
                .with_allow_added(args.allow_added)
                .with_allow_missing(args.allow_missing)
                .with_skip_evidence(args.skip_evidence);
            if let Some(skew) = args.accept_fingerprint_skew {
                options = options.with_accept_fingerprint_skew(skew);
            }
            if let Some(briefs) = args.briefs {
                options = options.with_briefs(briefs);
            }
            if let Some(port_source) = args.port_source {
                options = options.with_port_source(port_source);
            }
            let report = crate::changes::run(&repo, &options)
                .map_err(|err| CliError::new(err.code(), err.to_string()))?;
            if let Some(path) = &args.sarif {
                write_sarif(
                    &SarifFinding::all_from_port_at(&report, &repo),
                    &repo,
                    path,
                    json,
                )?;
            }
            if !sarif_stdout {
                if json {
                    print_json(&report)?;
                } else {
                    write_stdout(&report.render_markdown())?;
                }
            }
            return Ok(report.exit_code());
        }
        Command::Next(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let kind = args.kind.map(TaskKind::from);
            let batch = run_next(&repo, kind, args.batch, args.lease_secs)?;
            if json {
                print_json(&batch)?;
            } else {
                print_next_human(&batch, kind)?;
            }
        }
        Command::Submit(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_submit(&repo, &args.file, &args.claim_id)?;
            if json {
                print_json(&result)?;
            } else {
                print_submit_human(&result)?;
            }
        }
        Command::Renew(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_renew(&repo, &args.claim_id, args.lease_secs)?;
            if json {
                print_json(&result)?;
            } else {
                print_renew_human(&result)?;
            }
        }
        Command::Verify(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            if let Some(bundle) = &args.bundle {
                let keys = args
                    .trusted_keys
                    .unwrap_or_else(|| repo.join(crate::signing::TRUSTED_KEYS_FILENAME));
                let report =
                    crate::signing::verify_bundle(bundle, &keys).map_err(signing_cli_error)?;
                if json {
                    print_json(&report)?;
                } else {
                    write_stdout(&report.render())?;
                }
                return Ok(report.exit_code);
            }
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            return with_lock(&repo, args.locked, json, sarif_stdout, |lock| {
                run_verify_command(&repo, &args, json, lock)
            });
        }
        Command::Lock(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let lock = crate::lock::write(&repo, args.spec.as_deref(), args.evidence.as_deref())
                .map_err(|err| CliError::new(err.code(), err.to_string()))?;
            if json {
                print_json(&lock)?;
            } else {
                write_stdout(&format!(
                    "wrote {}: {} and {}\n",
                    repo.join(crate::lock::LOCK_FILENAME).display(),
                    lock.spec.path,
                    lock.evidence.path
                ))?;
            }
        }
        Command::Keygen(args) => {
            let key = crate::signing::SecretKey::generate(&args.out).map_err(signing_cli_error)?;
            if json {
                print_json(&serde_json::json!({
                    "secret_key_file": args.out,
                    "key_id": key.id(),
                    "public_key": key.public_key(),
                }))?;
            } else {
                write_stdout(&format!(
                    "wrote the secret key {} to {}; keep it out of version control\n\n\
                     To trust it, add this to {} in the consuming repository:\n\n\
                     [[key]]\npublic_key = \"{}\"\n",
                    key.id(),
                    args.out.display(),
                    crate::signing::TRUSTED_KEYS_FILENAME,
                    key.public_key()
                ))?;
            }
        }
        Command::VerifyCitations(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let options =
                crate::verify_citations::VerifyCitationsOptions::new(args.claims, args.rev)
                    .with_max_span(args.max_span)
                    .with_ignore_indent(args.ignore_indent)
                    .with_per_claim_errors(args.per_claim_errors)
                    .with_relocate_across_files(args.relocate_across_files)
                    .with_from(args.from)
                    .with_relocation_limit(args.relocation_limit as usize)
                    .with_max_file_bytes(args.max_file_bytes);
            let report = crate::verify_citations::run(&repo, &options).map_err(|err| {
                CliError::with_exit_code(err.code(), err.to_string(), err.exit_code())
            })?;
            if json {
                print_json(&report)?;
            } else {
                print_verify_citations_human(&report)?;
            }
            return Ok(report.exit_code);
        }
        Command::FindSchema(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let query = crate::query::FindSchemaQuery {
                schema: args
                    .schema
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                property: args
                    .property
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                schema_type: args
                    .schema_type
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                format: args
                    .format
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                grade: args
                    .grade
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
                observed: args.observed.then_some(true),
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::find_schemas(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_find_schema_human(&result)?;
            }
        }
        Command::Usages(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut targets = Vec::new();
            for value in [args.schema, args.pointer, args.target] {
                if let Some(value) = value
                    && !value.trim().is_empty()
                {
                    targets.push(value.trim().to_owned());
                }
            }
            targets.sort();
            targets.dedup();
            let target = match targets.len() {
                0 => {
                    return Err(CliError::with_exit_code(
                        "usage_error",
                        "one of --schema, --pointer, or --target is required",
                        2,
                    ));
                }
                1 => targets.remove(0),
                _ => {
                    return Err(CliError::with_exit_code(
                        "usage_error",
                        "pass only one of --schema, --pointer, or --target",
                        2,
                    ));
                }
            };
            let query = crate::query::UsagesQuery {
                target,
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::usages(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_usages_human(&result)?;
            }
        }
        Command::Citations(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let lines = match args.lines.as_deref() {
                Some(raw) => Some(
                    crate::query::parse_line_range(raw)
                        .map_err(|message| CliError::with_exit_code("usage_error", message, 2))?,
                ),
                None => None,
            };
            if let Some(claims) = args.claims {
                let mut options = crate::citations::ClaimsCitationsOptions::new(claims);
                options.file = args
                    .file
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
                options.lines = lines;
                options.changed = args
                    .changed
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty());
                options.context = args.context;
                options.limit = args.limit;
                options.offset = args.offset;
                let report = crate::citations::run_claims(&repo, &options).map_err(|err| {
                    CliError::with_exit_code(err.code(), err.to_string(), err.exit_code())
                })?;
                if json {
                    print_json(&report)?;
                } else {
                    print_claims_citations_human(&report)?;
                }
                return Ok(0);
            }
            if args.changed.is_some() || args.context.is_some() {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--changed and --context require --claims",
                    2,
                ));
            }
            let Some(file) = args
                .file
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
            else {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--file is required for workspace citations (or pass --claims PATH)",
                    2,
                ));
            };
            let query = crate::query::CitationsQuery {
                file,
                line_start: lines.map(|(start, _)| start),
                line_end: lines.map(|(_, end)| end),
                limit: args.limit.min(crate::query::MAX_QUERY_LIMIT),
                offset: args.offset,
            };
            let app = App::open(&repo)?;
            let result = crate::query::citations(&app, &query)?;
            if json {
                print_json(&result)?;
            } else {
                print_citations_human(&result)?;
            }
        }
        Command::Assemble(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_assemble(&repo, &args)?;
            if json {
                print_json(&result)?;
            } else {
                print_assemble_human(&result)?;
            }
        }
        Command::Check(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            return with_lock(&repo, args.locked, json, sarif_stdout, |lock| {
                run_check_command(&repo, &args, json, lock)
            });
        }
        Command::RegisterRoute(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let input = register_route_input(args)?;
            let result = run_register_route(&repo, &input)?;
            if json {
                print_json(&result)?;
            } else {
                print_register_route_human(&result)?;
            }
        }
        Command::Report(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            validate_html_stdout(args.html.as_deref(), args.sarif.as_deref(), json)?;
            let app = App::open(&repo)?;
            let report = app.report()?;
            let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
            let html_stdout = html_writes_stdout(args.html.as_deref());
            if !sarif_stdout && !html_stdout {
                if json {
                    print_json(&report)?;
                } else {
                    print_report_human(&report)?;
                }
            }
            let verify = if args.sarif.is_some() || args.write_baseline {
                Some(app.verify()?)
            } else {
                None
            };
            if let Some(sarif) = &args.sarif {
                let verify = verify
                    .as_ref()
                    .ok_or_else(|| CliError::new("internal_error", "verify result missing"))?;
                let mut findings = app.sarif_findings()?;
                findings.extend(
                    verify
                        .stale
                        .iter()
                        .map(|stale| SarifFinding::from_stale(stale, false)),
                );
                findings.extend(
                    verify
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                // The default policy is empty when nasca.toml is absent, so
                // this is read-only in every workspace and adds violations
                // only when a policy is configured (issue #111).
                let (policy, _) = PolicyConfig::load_optional(&repo, args.policy.as_deref())
                    .map_err(policy_cli_error)?;
                let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
                let policy_report =
                    evaluate_policy(&repo, &policy, args.baseline.as_deref(), metrics)?;
                findings.extend(
                    policy_report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation),
                );
                write_sarif(&findings, &repo, sarif, json)?;
            }
            if let Some(html) = &args.html {
                let explorer = app.evidence_explorer(&report)?;
                let rendered = crate::explorer::render_html(&explorer, &report).map_err(|err| {
                    CliError::new(
                        "internal_error",
                        format!("failed to render HTML report: {err}"),
                    )
                })?;
                write_output(&rendered, &repo, html)?;
            }
            if args.write_baseline {
                let (policy, _) = PolicyConfig::load_optional(&repo, args.policy.as_deref())
                    .map_err(policy_cli_error)?;
                let metrics = PolicyMetrics::from_report(
                    &report,
                    verify.as_ref().map_or(0, |verify| verify.stale.len()),
                );
                let location = policy.baseline_location(&repo, args.baseline.as_deref());
                let baseline = Baseline::new(
                    git_head(app.repo_root().unwrap_or(&repo)),
                    format_timestamp(unix_now()),
                    env!("CARGO_PKG_VERSION"),
                    metrics,
                );
                baseline.write(&location.path).map_err(policy_cli_error)?;
                if !json && !sarif_stdout && !html_stdout {
                    write_stdout(&format!("baseline written: {}\n", location.path.display()))?;
                }
            }
        }
        Command::Policy(args) => match args.command {
            PolicyCommand::Check(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                validate_sarif_stdout(args.sarif.as_deref(), json)?;
                let (report, path) =
                    run_policy_check(&repo, args.policy.as_deref(), args.baseline.as_deref())?;
                let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
                if !sarif_stdout {
                    if json {
                        print_json(&report)?;
                    } else {
                        print_policy_human(&report, &path)?;
                    }
                }
                if let Some(sarif) = &args.sarif {
                    let findings: Vec<SarifFinding> = report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation)
                        .collect();
                    write_sarif(&findings, &repo, sarif, json)?;
                }
                if !report.passed {
                    return Ok(1);
                }
            }
            PolicyCommand::Show(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                let (policy, path) =
                    PolicyConfig::load(&repo, args.policy.as_deref()).map_err(policy_cli_error)?;
                if json {
                    print_json(&policy)?;
                } else {
                    print_policy_show_human(&policy, &path)?;
                }
            }
            PolicyCommand::Baseline(args) => {
                let repo = resolve_repo(global_repo.as_deref(), None);
                let (baseline, path) =
                    run_policy_baseline(&repo, args.policy.as_deref(), args.baseline.as_deref())?;
                if json {
                    print_json(&baseline)?;
                } else {
                    print_policy_baseline_human(&baseline, &path)?;
                }
            }
        },
        Command::Explain(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut query = ExplainQuery::new(args.target.join(" "));
            if let Some(kind) = args.kind {
                query = query.with_element_kind(kind);
            }
            let explanation = run_explain(&repo, &query)?;
            if json {
                print_json(&explanation)?;
            } else {
                write_stdout(&crate::explain::render_human(&explanation))?;
            }
        }
        Command::Demo(args) => {
            let report = crate::demo::run(crate::demo::DemoOptions {
                keep: args.keep,
                json,
            })
            .map_err(|err| CliError::new("demo_error", err.to_string()))?;
            if json {
                print_json(&report)?;
            } else {
                write_stdout(&report.render_human())?;
            }
        }
        Command::Doctor(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let options = DoctorOptions {
                vimanam: args.vimanam,
            };
            let report = crate::doctor::diagnose(&repo, &options);
            if json {
                print_json(&report)?;
            } else {
                print_doctor_human(&report)?;
            }
            if report.has_failures() {
                return Ok(1);
            }
        }
        Command::ReviewSecurity(args) => {
            use crate::security_review::{Rules, SecurityReviewError};
            validate_sarif_stdout(args.sarif.as_deref(), json)?;
            if args.out.as_deref() == Some(Path::new("-")) {
                return Err(CliError::with_exit_code(
                    "usage_error",
                    "--out takes a file; --json prints the report",
                    2,
                ));
            }
            let repo = resolve_repo(global_repo.as_deref(), None);
            let failed = |err: SecurityReviewError| match err {
                SecurityReviewError::Export(crate::export::ExportError::App(err)) => {
                    CliError::from(err)
                }
                other => CliError::new(other.code(), other.to_string()),
            };
            let rules = Rules::load(&repo, args.overrides.as_deref()).map_err(failed)?;
            let source = export_source(args.spec, args.evidence, &repo);
            let report = crate::security_review::run(&source, &rules).map_err(failed)?;
            if let Some(out) = &args.out {
                let rendered = serde_json::to_string_pretty(&report)? + "\n";
                write_output(&rendered, &repo, out)?;
            }
            if let Some(path) = &args.sarif {
                write_sarif(&report.sarif(), &repo, path, json)?;
            }
            if json {
                print_json(&report)?;
            } else if !sarif_writes_stdout(args.sarif.as_deref()) {
                write_stdout(&report.human())?;
            }
        }
        Command::Export(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let out = args.out.map(|out| match args.spec {
                Some(_) => out,
                None => repo.join(out),
            });
            let source = export_source(args.spec, args.evidence, &repo);
            let usage = |message: &str| CliError::with_exit_code("usage_error", message, 2);
            if args.format == ExportFormat::Agent {
                if out.is_some() || args.sign_key.is_some() {
                    return Err(usage(
                        "--format agent writes to stdout; --out and --sign-key are for a bundle",
                    ));
                }
                let view = crate::context::run(&source, args.budget).map_err(|err| match err {
                    crate::context::ContextError::Export(crate::export::ExportError::App(err)) => {
                        CliError::from(err)
                    }
                    other => CliError::new(other.code(), other.to_string()),
                })?;
                if json {
                    print_json(&view)?;
                } else {
                    write_stdout(&view.markdown)?;
                }
                return Ok(0);
            }
            if args.budget.is_some() {
                return Err(usage("--budget is for --format agent"));
            }
            let out = out.ok_or_else(|| {
                usage("the following required argument was not provided: --out <DIR>")
            })?;
            let key = args
                .sign_key
                .as_deref()
                .map(crate::signing::SecretKey::read)
                .transpose()
                .map_err(signing_cli_error)?;
            let result =
                crate::export::run(&source, &out, key.as_ref()).map_err(|err| match err {
                    crate::export::ExportError::App(err) => CliError::from(err),
                    other => CliError::new(other.code(), other.to_string()),
                })?;
            if json {
                print_json(&result)?;
            } else {
                write_stdout(&format!(
                    "wrote {} files for {} operation(s) and {} element(s) to {}\n",
                    result.files.len(),
                    result.operations,
                    result.elements,
                    result.out_dir.display()
                ))?;
            }
        }
        Command::Port(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let probe_error =
                |err: crate::port_probe::PortProbeError| CliError::new(err.code(), err.to_string());
            match args.command {
                PortCommand::CheckPlan(args) => {
                    let check = crate::port_probe::check_plan(&args.config, &args.spec)
                        .map_err(probe_error)?;
                    if json {
                        print_json(&check)?;
                    } else {
                        write_stdout(&check.render())?;
                    }
                    return Ok(i32::from(!check.compatible));
                }
                PortCommand::CompareProbes(args) => {
                    let comparison = crate::port_probe::compare_probes(&args.original, &args.port)
                        .map_err(probe_error)?;
                    if json {
                        print_json(&comparison)?;
                    } else {
                        write_stdout(&comparison.render())?;
                    }
                }
                PortCommand::Brief(args) => {
                    let out = if args.out.is_absolute() {
                        args.out
                    } else {
                        repo.join(args.out)
                    };
                    let options = crate::brief::BriefOptions {
                        out,
                        operations: args.operations,
                        probe_steps: args.probe_steps,
                        sign_key: args.sign_key,
                    };
                    let result = crate::brief::run(&repo, &options).map_err(|err| match err {
                        crate::brief::BriefError::App(err) => CliError::from(err),
                        other => CliError::new(other.code(), other.to_string()),
                    })?;
                    if json {
                        print_json(&result)?;
                    } else {
                        write_stdout(&format!(
                            "wrote {} files for {} operation(s) to {}\nshared schemas: {}\n",
                            result.files,
                            result.manifest.operations.len(),
                            result.out_dir.display(),
                            result.shared_schemas
                        ))?;
                    }
                }
            }
        }
        Command::Probe(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            if args.plan_from_spec {
                let options = ProbePlanOptions {
                    out: args.out,
                    force: args.force,
                    base_url: None,
                    negative_seed: args.negative.then(|| args.seed.unwrap_or(0)),
                };
                let result = run_probe_plan_from_spec(&repo, &options)?;
                if json {
                    print_json(&result)?;
                } else {
                    print_probe_plan_human(&result)?;
                }
            } else {
                let mut run = RunOptions::default();
                if let Some(secs) = args.timeout_secs {
                    run.timeout = Duration::from_secs(secs);
                }
                run.check_unauthenticated = args.check_unauthenticated;
                let options = ProbeOptions {
                    run,
                    policy: BaseUrlPolicy::new(args.allow_remote, args.confirm_remote),
                    capture_examples: args.capture_examples,
                };
                let result = run_probe(&repo, &args.config, &options)?;
                if json {
                    print_json(&result)?;
                } else {
                    print_probe_human(&result)?;
                }
            }
        }
        Command::Mcp(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let policy = crate::mcp::tools::ServerPolicy {
                allow_remote_probes: args.allow_remote_probes,
                vimanam_bin: args.vimanam_bin,
            };
            run_mcp(&repo, policy)?;
        }
        Command::Serve(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            run_serve(&repo, args)?;
        }
        Command::Completions(args) => {
            run_completions(args.shell)?;
        }
    }
    Ok(0)
}

fn register_route_input(args: RegisterRouteArgs) -> Result<RegisterRouteInput, CliError> {
    let operation_citation = Citation {
        file: args.file,
        start_line: args.start_line,
        end_line: args.end_line,
        snippet: args.snippet,
    };
    let handler_citation = match (
        args.handler_file,
        args.handler_start_line,
        args.handler_end_line,
        args.handler_snippet,
    ) {
        (Some(file), Some(start_line), Some(end_line), Some(snippet)) => Some(Citation {
            file,
            start_line,
            end_line,
            snippet,
        }),
        (None, None, None, None) => None,
        _ => {
            return Err(CliError::new(
                "missing_handler_citation",
                "handler citation requires --handler-file, --handler-start-line, \
                 --handler-end-line, and --handler-snippet together",
            ));
        }
    };
    Ok(RegisterRouteInput {
        method: args.method,
        path: args.path,
        transport: Some(args.transport.into()),
        operation_citation,
        handler_citation,
    })
}

fn run_init(repo: &Path, repin: bool) -> Result<InitResult, CliError> {
    let outcome = App::init_with_options(repo, repin)?;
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
        .ok_or_else(|| CliError::new("missing_meta", "workspace metadata row was not written"))?;
    let adapters: Vec<String> = serde_json::from_str(&meta.adapters_json)?;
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

fn run_discover(
    repo: &Path,
    includes: &[String],
    include_tests: bool,
    schemas: SchemasArg,
) -> Result<crate::app::DiscoverSummary, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.discover_with_options(
        includes,
        crate::app::DiscoverOptions::new()
            .with_include_tests(include_tests)
            .with_schemas(schemas.into()),
    )?)
}

fn run_refresh(repo: &Path, args: &RefreshArgs) -> Result<crate::app::RefreshSummary, CliError> {
    let app = App::open(repo)?;
    Ok(app.refresh(&crate::app::RefreshOptions {
        since: args.since.clone(),
        includes: args.include.clone(),
        include_tests: args.include_tests,
        schemas: args.schemas.into(),
        dry_run: args.dry_run,
        repin: args.repin,
    })?)
}

fn run_next(
    repo: &Path,
    kind: Option<TaskKind>,
    batch: usize,
    lease_secs: i64,
) -> Result<crate::app::NextBatch, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.next_with_lease(kind, batch, lease_secs)?)
}

fn run_submit(
    repo: &Path,
    file: &Path,
    claim_id: &str,
) -> Result<crate::app::SubmitResult, CliError> {
    let payload = read_fragment_input(file)?;
    let mut app = App::open(repo)?;
    Ok(app.submit(claim_id, &payload)?)
}

fn run_renew(
    repo: &Path,
    claim_id: &str,
    lease_secs: Option<i64>,
) -> Result<crate::app::RenewResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.renew(claim_id, lease_secs)?)
}

fn run_verify(repo: &Path) -> Result<VerifyResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.verify()?)
}

fn run_assemble(repo: &Path, args: &AssembleArgs) -> Result<crate::app::AssembleResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.assemble_with_options(&AssembleOptions {
        inline_evidence: args.inline_evidence,
        strict: args.strict,
        out_dir: args.out.clone(),
        title: args.title.clone(),
        api_version: args.api_version.clone(),
        servers: args.server.clone(),
        force: args.force,
        examples: args.examples,
    })?)
}

fn run_register_route(
    repo: &Path,
    input: &RegisterRouteInput,
) -> Result<RegisterRouteResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.register_route(input)?)
}

fn run_explain(repo: &Path, query: &ExplainQuery) -> Result<Explanation, CliError> {
    let app = App::open(repo)?;
    Ok(app.explain(query)?)
}

fn policy_cli_error(err: PolicyError) -> CliError {
    CliError::new(err.code(), err.to_string())
}

/// Evaluate a policy against `metrics`, reading the baseline when one exists.
fn evaluate_policy(
    repo: &Path,
    policy: &PolicyConfig,
    baseline_override: Option<&Path>,
    metrics: PolicyMetrics,
) -> Result<PolicyReport, CliError> {
    let location = policy.baseline_location(repo, baseline_override);
    let baseline = match Baseline::read(&location.path) {
        Ok(baseline) => Some(baseline),
        Err(PolicyError::NotFound { .. }) => None,
        Err(err) => return Err(policy_cli_error(err)),
    };
    let state = match &baseline {
        Some(baseline) => BaselineState::Loaded(baseline),
        None if location.required => BaselineState::Missing {
            path: &location.path,
        },
        None => BaselineState::NotConfigured,
    };
    Ok(policy.evaluate(&metrics, state))
}

fn run_policy_check(
    repo: &Path,
    policy_path: Option<&Path>,
    baseline: Option<&Path>,
) -> Result<(PolicyReport, PathBuf), CliError> {
    let (policy, path) = PolicyConfig::load(repo, policy_path).map_err(policy_cli_error)?;
    let app = App::open(repo)?;
    let report = app.report()?;
    let verify = app.verify()?;
    let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
    let policy_report = evaluate_policy(repo, &policy, baseline, metrics)?;
    Ok((policy_report, path))
}

fn run_policy_baseline(
    repo: &Path,
    policy_path: Option<&Path>,
    baseline: Option<&Path>,
) -> Result<(Baseline, PathBuf), CliError> {
    let (policy, _) = PolicyConfig::load_optional(repo, policy_path).map_err(policy_cli_error)?;
    let app = App::open(repo)?;
    let report = app.report()?;
    let verify = app.verify()?;
    let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
    let location = policy.baseline_location(repo, baseline);
    let baseline = Baseline::new(
        git_head(app.repo_root().unwrap_or(repo)),
        format_timestamp(unix_now()),
        env!("CARGO_PKG_VERSION"),
        metrics,
    );
    baseline.write(&location.path).map_err(policy_cli_error)?;
    Ok((baseline, location.path))
}

fn run_probe(
    repo: &Path,
    config: &Path,
    options: &ProbeOptions,
) -> Result<ProbeAppResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.probe(config, options)?)
}

fn run_probe_plan_from_spec(
    repo: &Path,
    options: &ProbePlanOptions,
) -> Result<ProbePlanResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.probe_plan_from_spec(options)?)
}

fn run_mcp(repo: &Path, policy: crate::mcp::tools::ServerPolicy) -> Result<(), CliError> {
    crate::mcp::server::run_stdio(repo, policy)
        .map_err(|err| CliError::new("mcp_error", err.to_string()))
}

fn run_serve(repo: &Path, args: ServeArgs) -> Result<(), CliError> {
    use crate::serve::{Api, ServeOptions, ServeSource, TOKEN_VARIABLE};
    let source = match args.bundle {
        Some(dir) => ServeSource::Bundle {
            dir,
            trusted_keys: args.trusted_keys.or_else(|| {
                let keys = repo.join(crate::signing::TRUSTED_KEYS_FILENAME);
                // Also a link that leads nowhere: then reading it fails.
                keys.symlink_metadata().is_ok().then_some(keys)
            }),
        },
        None => ServeSource::Workspace(repo.to_path_buf()),
    };
    let mut options = ServeOptions {
        base_url: args.base_url,
        grant: crate::core::fence::Grant {
            allow_remote: args.allow_remote,
            confirm_remote: args.confirm_remote,
            mutations: args.allow_mutations,
        },
        threshold: args.tool_threshold,
        ..ServeOptions::default()
    };
    if let Some(seconds) = args.timeout_secs {
        options.timeout = std::time::Duration::from_secs(seconds);
    }
    let token = match std::env::var(TOKEN_VARIABLE) {
        Ok(token) => Some(token),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            let err = crate::serve::ServeError::Token;
            return Err(CliError::new(err.code(), err.to_string()));
        }
    };
    let api = Api::open(&source, &options, token).map_err(|err| match err {
        crate::serve::ServeError::Contract(crate::export::ExportError::App(err)) => {
            CliError::from(err)
        }
        err => CliError::new(err.code(), err.to_string()),
    })?;
    eprintln!("nasca serve: {}", api.summary());
    crate::mcp::serve::run_stdio(api).map_err(|err| CliError::new("mcp_error", err.to_string()))
}

/// Print the completion script for `shell`, generated from the live clap
/// command definition so it always covers every subcommand and flag.
fn run_completions(shell: Shell) -> Result<(), CliError> {
    let mut command = Cli::command();
    // Generate fully in memory first: clap_complete writes through `unwrap`
    // internally, so handing it a real stdout pipe would panic when the
    // reader has gone away (for example `nasca completions bash | head`).
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, "nasca", &mut script);
    let mut out = std::io::stdout().lock();
    match out.write_all(&script).and_then(|()| out.flush()) {
        // A closed consumer is normal for a filtered pipeline, not an error.
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        other => other.map_err(CliError::from),
    }
}

/// The contract that `--spec` and `--evidence` name, or that of the workspace.
fn export_source(
    spec: Option<PathBuf>,
    evidence: Option<PathBuf>,
    repo: &Path,
) -> crate::export::ExportSource {
    match spec {
        Some(spec) => {
            let evidence =
                evidence.unwrap_or_else(|| spec.with_file_name(crate::app::EVIDENCE_FILENAME));
            crate::export::ExportSource::Files { spec, evidence }
        }
        None => crate::export::ExportSource::Workspace(repo.to_path_buf()),
    }
}

/// Whether `--sarif` writes to stdout (`--sarif` or `--sarif -`).
fn sarif_writes_stdout(path: Option<&Path>) -> bool {
    path == Some(Path::new("-"))
}

fn html_writes_stdout(path: Option<&Path>) -> bool {
    path == Some(Path::new("-"))
}

/// Reject `--html -` combined with another stdout owner.
fn validate_html_stdout(
    html: Option<&Path>,
    sarif: Option<&Path>,
    json: bool,
) -> Result<(), CliError> {
    if !html_writes_stdout(html) {
        return Ok(());
    }
    if json {
        return Err(CliError::new(
            "invalid_arguments",
            "--json and --html - both write to stdout; pass an HTML file path instead",
        ));
    }
    if sarif_writes_stdout(sarif) {
        return Err(CliError::new(
            "invalid_arguments",
            "--sarif - and --html - both write to stdout; pass one of them a file path",
        ));
    }
    Ok(())
}

/// Reject `--sarif -` combined with `--json`: both would own stdout.
fn validate_sarif_stdout(path: Option<&Path>, json: bool) -> Result<(), CliError> {
    if sarif_writes_stdout(path) && json {
        return Err(CliError::new(
            "invalid_arguments",
            "--json and --sarif - both write to stdout; pass a SARIF file path instead",
        ));
    }
    Ok(())
}

/// Serialize findings as SARIF 2.1.0 and write them to `path` (`-` = stdout).
///
/// Relative paths resolve against the repository root.
fn write_sarif(
    findings: &[SarifFinding],
    repo: &Path,
    path: &Path,
    json: bool,
) -> Result<(), CliError> {
    validate_sarif_stdout(Some(path), json)?;
    let log = SarifLog::from_findings(findings, env!("CARGO_PKG_VERSION"));
    let rendered = log.to_json_pretty()?;
    if path == Path::new("-") {
        return write_stdout(&rendered);
    }
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    };
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&resolved, rendered).map_err(|err| {
        CliError::new(
            "io_error",
            format!("failed to write {}: {err}", resolved.display()),
        )
    })
}

/// Write rendered text to `path` (`-` = stdout).
///
/// Relative paths resolve against the repository root, matching `--sarif`.
fn write_output(rendered: &str, repo: &Path, path: &Path) -> Result<(), CliError> {
    if html_writes_stdout(Some(path)) {
        return write_stdout(rendered);
    }
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        repo.join(path)
    };
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&resolved, rendered).map_err(|err| {
        CliError::new(
            "io_error",
            format!("failed to write {}: {err}", resolved.display()),
        )
    })
}

/// Read the submitted fragment JSON from `file`, or stdin when `file` is `-`.
fn read_fragment_input(file: &Path) -> Result<String, CliError> {
    let mut payload = String::new();
    if file == Path::new("-") {
        std::io::stdin().read_to_string(&mut payload)?;
    } else {
        payload = std::fs::read_to_string(file).map_err(|err| {
            CliError::new(
                "io_error",
                format!("failed to read {}: {err}", file.display()),
            )
        })?;
    }
    Ok(payload)
}

fn signing_cli_error(err: crate::signing::SigningError) -> CliError {
    CliError::new(err.code(), err.to_string())
}

/// Compare `nasca.lock` before running a command, since `check` can assemble a
/// missing contract, and combine the two results. JSON reports carry the lock
/// report as `lock`.
fn with_lock(
    repo: &Path,
    required: bool,
    json: bool,
    sarif_stdout: bool,
    command: impl FnOnce(Option<&crate::lock::LockReport>) -> Result<i32, CliError>,
) -> Result<i32, CliError> {
    let Some(lock) = crate::lock::check(repo, required) else {
        return command(None);
    };
    match command(Some(&lock)) {
        Ok(own) => {
            if sarif_stdout {
                if lock.exit_code != 0 {
                    eprint!("{}", lock.render());
                }
            } else if !json {
                write_stdout(&lock.render())?;
            }
            Ok(lock.combined_exit(own))
        }
        Err(mut err) => {
            if lock.exit_code != 0 {
                err.message = format!("{}\n{}", err.message, lock.render().trim_end());
                err.exit_code = lock.combined_exit(err.exit_code);
            }
            Err(err)
        }
    }
}

/// A report, with the lock report beside it when there is one.
fn print_json_with_lock<T: Serialize>(
    value: &T,
    lock: Option<&crate::lock::LockReport>,
) -> Result<(), CliError> {
    #[derive(Serialize)]
    struct Locked<'a, T> {
        #[serde(flatten)]
        report: &'a T,
        lock: &'a crate::lock::LockReport,
    }
    match lock {
        Some(lock) => print_json(&Locked {
            report: value,
            lock,
        }),
        None => print_json(value),
    }
}

fn run_verify_command(
    repo: &Path,
    args: &VerifyArgs,
    json: bool,
    lock: Option<&crate::lock::LockReport>,
) -> Result<i32, CliError> {
    validate_sarif_stdout(args.sarif.as_deref(), json)?;
    let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
    if let Some(spec) = &args.spec {
        let evidence = args
            .evidence
            .clone()
            .unwrap_or_else(|| spec.with_file_name(crate::app::EVIDENCE_FILENAME));
        let report = crate::standalone::run(&crate::standalone::StandaloneOptions {
            spec: spec.clone(),
            evidence,
            repo: repo.to_path_buf(),
            strict: args.strict,
        })
        .map_err(|err| CliError::new("standalone_verify_error", err.to_string()))?;
        if !sarif_stdout {
            if json {
                print_json_with_lock(&report, lock)?;
            } else {
                print_standalone_human(&report)?;
            }
        }
        if let Some(path) = &args.sarif {
            let findings = SarifFinding::all_from_standalone(&report);
            write_sarif(&findings, repo, path, json)?;
        }
        return Ok(report.exit_code);
    }
    match &args.policy {
        Some(policy_path) => {
            let (policy, path) =
                PolicyConfig::load(repo, Some(policy_path)).map_err(policy_cli_error)?;
            let app = App::open(repo)?;
            let verify = app.verify()?;
            let report = app.report()?;
            let metrics = PolicyMetrics::from_report(&report, verify.stale.len());
            let policy_report = evaluate_policy(repo, &policy, args.baseline.as_deref(), metrics)?;
            if !sarif_stdout {
                if json {
                    print_json_with_lock(&policy_report, lock)?;
                } else {
                    print_policy_human(&policy_report, &path)?;
                }
            }
            if let Some(sarif) = &args.sarif {
                let mut findings: Vec<SarifFinding> = verify
                    .stale
                    .iter()
                    .map(|stale| SarifFinding::from_stale(stale, false))
                    .collect();
                findings.extend(
                    verify
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                findings.extend(
                    policy_report
                        .violations
                        .iter()
                        .map(SarifFinding::from_policy_violation),
                );
                write_sarif(&findings, repo, sarif, json)?;
            }
            if !policy_report.passed {
                return Ok(1);
            }
        }
        None => {
            let result = run_verify(repo)?;
            if !sarif_stdout {
                if json {
                    print_json_with_lock(&result, lock)?;
                } else {
                    print_verify_human(&result)?;
                }
            }
            if let Some(sarif) = &args.sarif {
                let mut findings: Vec<SarifFinding> = result
                    .stale
                    .iter()
                    .map(|stale| SarifFinding::from_stale(stale, false))
                    .collect();
                findings.extend(
                    result
                        .observed_resets
                        .iter()
                        .map(SarifFinding::from_observed_reset),
                );
                write_sarif(&findings, repo, sarif, json)?;
            }
        }
    }
    Ok(0)
}

fn run_check_command(
    repo: &Path,
    args: &CheckArgs,
    json: bool,
    lock: Option<&crate::lock::LockReport>,
) -> Result<i32, CliError> {
    validate_sarif_stdout(args.sarif.as_deref(), json)?;
    let mut options = VimanamOptions::default();
    if let Some(spec) = args.spec.clone() {
        options = options.with_spec(spec);
    }
    if let Some(vimanam) = args.vimanam.clone() {
        options = options.with_binary(vimanam);
    }
    let app = App::open(repo)?;
    let result = app.check(&options)?;
    let sarif_stdout = sarif_writes_stdout(args.sarif.as_deref());
    if !sarif_stdout {
        if json {
            print_json_with_lock(&result, lock)?;
        } else {
            print_check_human(&result)?;
        }
    }
    if let Some(sarif) = &args.sarif {
        let findings: Vec<SarifFinding> = result
            .findings
            .iter()
            .map(|finding| SarifFinding::from_hygiene_finding(finding, None))
            .collect();
        write_sarif(&findings, repo, sarif, json)?;
    }
    Ok(0)
}

/// Write pretty JSON plus a newline to stdout.
fn print_json<T: Serialize>(value: &T) -> Result<(), CliError> {
    let rendered = serde_json::to_string_pretty(value)?;
    write_stdout(&format!("{rendered}\n"))
}

fn write_stdout(text: &str) -> Result<(), CliError> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()?;
    Ok(())
}

fn print_init_human(result: &InitResult) -> Result<(), CliError> {
    let adapters = if result.adapters.is_empty() {
        "(none)".to_owned()
    } else {
        result.adapters.join(", ")
    };
    let commit = if result.git_commit.is_empty() {
        "(none)"
    } else {
        result.git_commit.as_str()
    };
    let git_exclude = match &result.git_exclude {
        GitExcludeStatus::Added { path } => format!("added .nasca/ to {}", path.display()),
        GitExcludeStatus::AlreadyIgnored => ".nasca/ already ignored".to_owned(),
        GitExcludeStatus::NotGitRepo => "(not a git repository)".to_owned(),
        GitExcludeStatus::GitNotFound => {
            "(git not found in an absolute PATH directory; nothing written)".to_owned()
        }
        GitExcludeStatus::Failed { reason } => {
            eprintln!(
                "nasca: warning: could not add .nasca/ to the git exclude file ({reason}); \
                 add `.nasca/` to .gitignore so the state database is not committed"
            );
            "(failed; see warning)".to_owned()
        }
    };
    let mut out = format!(
        "initialized workspace at {}\n  database: {}\n  git commit: {commit}\n",
        result.repo_root.display(),
        result.workspace_path.display(),
    );
    match &result.git_location {
        crate::io::git_repo::GitLocation::Subdirectory { top_level, prefix } => {
            out.push_str(&format!(
                "  git repository: {} (tracked subdirectory {prefix})\n",
                top_level.display()
            ));
        }
        location => {
            if let Some(warning) = location.untracked_warning(&result.repo_root) {
                eprintln!("nasca: warning: {warning}");
                out.push_str(
                    "  git repository: (the enclosing repository does not track this root; no commit pinned)\n",
                );
            }
        }
    }
    if result.drifted {
        let previous = result.previous_commit.as_deref().unwrap_or("(none)");
        if result.repinned {
            out.push_str(&format!(
                "  drift: pinned {previous}, HEAD {} (re-pinned)\n",
                result.current_commit
            ));
        } else {
            out.push_str(&format!(
                "  drift: pinned {previous}, HEAD {} (keeping pinned commit; pass --repin to accept)\n",
                result.current_commit
            ));
            eprintln!(
                "nasca: warning: workspace is pinned at {previous} but HEAD is {}; \
                 keeping the old pin (run nasca init --repin to accept the new commit)",
                result.current_commit
            );
        }
    }
    out.push_str(&format!(
        "  adapters: {adapters}\n  created at: {}\n  git exclude: {git_exclude}\n",
        result.created_at,
    ));
    out.push_str("\nnext: nasca discover\n");
    write_stdout(&out)
}

fn print_discover_human(summary: &crate::app::DiscoverSummary) -> Result<(), CliError> {
    let adapters = if summary.adapters_used.is_empty() {
        "(none)".to_owned()
    } else {
        summary.adapters_used.join(", ")
    };
    let mut out = format!(
        "adapters: {adapters}\nschemas enqueued: {}\nroutes enqueued: {}\nexclusions: {}\n",
        summary.schemas_enqueued, summary.routes_enqueued, summary.exclusions,
    );
    if !summary.exclusions_by_reason.is_empty() {
        let reasons: Vec<String> = summary
            .exclusions_by_reason
            .iter()
            .map(|(reason, count)| format!("{reason}={count}"))
            .collect();
        out.push_str(&format!("exclusions by reason: {}\n", reasons.join(", ")));
    }
    if summary.title.is_some() || summary.version.is_some() {
        out.push_str(&format!(
            "app metadata seed: title={} version={}\n",
            summary.title.as_deref().unwrap_or("(none)"),
            summary.version.as_deref().unwrap_or("(none)"),
        ));
    }
    out.push_str(&format!(
        "schemas: discovered={} reachable={} parked={} (mode {})\n",
        summary.schemas_discovered,
        summary.schemas_reachable,
        summary.schemas_parked,
        summary.schema_selection.as_str(),
    ));
    if summary.schema_fallback_all {
        out.push_str(
            "warning: unknown handler schema seeds; keeping all discovered schemas reachable\n",
        );
    }
    if !summary.unknown_seed_routes.is_empty() {
        out.push_str(&format!(
            "unknown seed routes: {}\n",
            summary.unknown_seed_routes.join(", ")
        ));
    }
    out.push_str(&format!("tasks total: {}\n", summary.tasks_total));
    if summary.schemas_enqueued > 0 {
        out.push_str("\nnext: nasca next --kind schema --batch 1\n");
    } else if summary.routes_enqueued > 0 {
        out.push_str("\nnext: nasca next --kind route --batch 1\n");
    } else {
        out.push_str(
            "\nnext: no tasks enqueued; if routes are missing, register them with \
             `nasca register-route` (https://vimanam.dev/nasca/adapters/)\n",
        );
    }
    out.push_str(
        "connect your agent: nasca mcp --repo . \
         (https://vimanam.dev/nasca/setup-guides/)\n",
    );
    write_stdout(&out)
}

fn print_refresh_human(summary: &crate::app::RefreshSummary) -> Result<(), CliError> {
    let mut out = String::new();
    if summary.dry_run {
        out.push_str("(dry run: no workspace changes)\n");
    }
    let rows = [
        ("Files changed", summary.changed_files.len()),
        ("New routes", summary.new_routes.len()),
        ("Removed routes", summary.removed_routes.len()),
        ("New schemas", summary.new_schemas.len()),
        ("Removed schemas", summary.removed_schemas.len()),
        ("Changed schemas", summary.changed_schemas.len()),
        ("Invalidated citations", summary.invalidated_citations),
        ("Relocated citations", summary.relocated_citations),
        (
            "Unaffected operations reused",
            summary.unaffected_operations,
        ),
        ("Tasks requiring agent review", summary.tasks_requeued.len()),
    ];
    for (label, count) in rows {
        out.push_str(&format!("{label:<30}{count:>6}\n"));
    }
    if !summary.tasks_skipped_claimed.is_empty() {
        out.push_str(&format!(
            "skipped (active lease): {}\n",
            summary.tasks_skipped_claimed.join(", ")
        ));
    }
    if summary.repinned {
        out.push_str(&format!("pin moved to: {}\n", summary.head));
    } else if !summary.pinned_commit.is_empty() && summary.pinned_commit != summary.head {
        out.push_str(&format!(
            "pin unchanged at {} (HEAD {})",
            summary.pinned_commit, summary.head
        ));
        if summary.tasks_skipped_claimed.is_empty() {
            out.push_str("; pass --repin to accept HEAD\n");
        } else {
            out.push_str(
                "; --repin deferred while tasks are under an active lease (retry after they finish)\n",
            );
        }
    }
    if !summary.tasks_requeued.is_empty() {
        out.push_str(&format!(
            "\nnext: nasca next --kind requeue --batch {}\n",
            summary.tasks_requeued.len()
        ));
    }
    write_stdout(&out)
}

/// `N <kind> task(s)` with correct singular/plural for the next-step hint.
fn task_count_phrase(kind: TaskKind, count: usize) -> String {
    let noun = if count == 1 { "task" } else { "tasks" };
    format!("{count} {} {noun}", kind.as_str())
}

fn print_next_human(batch: &crate::app::NextBatch, kind: Option<TaskKind>) -> Result<(), CliError> {
    let mut out = format!(
        "claim id: {}\nclaimed tasks: {}\n",
        batch.claim_id,
        batch.tasks.len()
    );
    if let Some(expires) = &batch.lease_expires_at {
        out.push_str(&format!("lease expires: {expires}\n"));
    }
    for task in &batch.tasks {
        out.push_str(&format!(
            "  - {} {} ({})\n",
            task.kind.as_str(),
            task.target_key,
            task.task_id
        ));
    }
    out.push_str(&format!(
        "remaining: schema={} route={} requeue={} total={}\n",
        batch.remaining_counts.schema,
        batch.remaining_counts.route,
        batch.remaining_counts.requeue,
        batch.remaining_counts.total,
    ));
    if batch.tasks.is_empty() && batch.remaining_counts.total == 0 {
        out.push_str(
            "no pending tasks: run `nasca init` and `nasca discover` if this is a \
             fresh repository, or `nasca report` for current coverage\n",
        );
    } else if batch.tasks.is_empty()
        && let Some(kind) = kind
    {
        let remaining: Vec<(TaskKind, usize)> = [
            (TaskKind::Schema, batch.remaining_counts.schema),
            (TaskKind::Route, batch.remaining_counts.route),
            (TaskKind::Requeue, batch.remaining_counts.requeue),
        ]
        .into_iter()
        .filter(|(candidate, count)| *candidate != kind && *count > 0)
        .collect();
        if !remaining.is_empty() {
            let detail = remaining
                .iter()
                .map(|(kind, count)| task_count_phrase(*kind, *count))
                .collect::<Vec<_>>()
                .join(", ");
            let verb = if remaining.iter().map(|(_, count)| count).sum::<usize>() == 1 {
                "remains"
            } else {
                "remain"
            };
            out.push_str(&format!(
                "no {} tasks pending; {detail} {verb}: ",
                kind.as_str()
            ));
            if remaining.len() == 1 {
                out.push_str(&format!(
                    "run `nasca next --kind {}`\n",
                    remaining[0].0.as_str()
                ));
            } else {
                out.push_str("run `nasca next` without --kind\n");
            }
        }
    }
    write_stdout(&out)
}

fn print_submit_human(result: &crate::app::SubmitResult) -> Result<(), CliError> {
    let mut out = format!(
        "task: {}\nclaim id: {}\nkind: {}\ntarget: {}\nproposed: {}\nkept: {}\ndropped: {}\ntask status: {}\nlease expires: {}\n",
        result.task_id,
        result.claim_id,
        result.kind.as_str(),
        result.target_key,
        result.proposed,
        result.kept,
        result.dropped,
        result.task_status,
        result.lease_expires_at,
    );
    if result.task_status == "claimed" {
        // Drop-heavy submissions keep the lease so the corrected fragment is
        // resubmitted under the same claim id (see App::submit_fragment).
        out.push_str(
            "  the task is still claimed under this claim id; fix the dropped \
             citations and resubmit with the same --claim-id\n",
        );
    }
    for drop in &result.drops {
        out.push_str(&format!(
            "  dropped {} {}: {}\n",
            drop.element_kind, drop.pointer, drop.drop_reason
        ));
    }
    for mismatch in &result.type_mismatches {
        out.push_str(&format!(
            "  type mismatch {} {}: source {} (required: {}) vs drafted {} (required: {})\n",
            mismatch.schema,
            mismatch.pointer,
            mismatch.expected(),
            mismatch.source_required,
            mismatch.observed(),
            mismatch.drafted_required,
        ));
    }
    for finding in &result.semantic_findings {
        out.push_str(&format!(
            "  semantic finding [{}] {} {}: {}\n",
            finding.kind.as_str(),
            finding.task_id,
            finding.pointer,
            finding.detail,
        ));
    }
    write_stdout(&out)
}

fn print_renew_human(result: &crate::app::RenewResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "claim id: {}\nrenewed tasks: {}\n  {}\nlease secs: {}\nclaimed at: {}\nlease expires: {}\n",
        result.claim_id,
        result.task_ids.len(),
        result.task_ids.join(", "),
        result.lease_ttl_secs,
        result.claimed_at,
        result.lease_expires_at,
    ))
}

/// The last lines of `assemble` and `verify`: what the contract leaves open.
fn completeness_lines(summary: &CompletenessSummary) -> String {
    let documented = &summary.documented;
    let probed = &summary.live_verification;
    if documented.denominator + probed.denominator == 0 {
        return "completeness: nothing discovered yet\n".to_owned();
    }
    let mut out = format!(
        "documented: {}/{} ({}.{:02}%), unknown: {}\n",
        documented.known,
        documented.denominator,
        documented.documented_basis_points / 100,
        documented.documented_basis_points % 100,
        documented.unknown
    );
    for gap in &summary.gaps {
        out.push_str(&format!("  {}: {} unknown\n", gap.capability, gap.unknown));
    }
    if probed.denominator > 0 {
        out.push_str(&format!(
            "confirmed by a live probe: {}/{} operations\n",
            probed.known, probed.denominator
        ));
    }
    if documented.unknown + probed.unknown > 0 {
        out.push_str("run `nasca report` for details\n");
    }
    out
}

fn print_assemble_human(result: &crate::app::AssembleResult) -> Result<(), CliError> {
    let mut out = format!(
        "openapi: {}\nevidence: {}\npaths: {}\nroutes: {}\nschemas: {}\nevidence elements: {}\n",
        result.openapi_path.display(),
        result.evidence_path.display(),
        result.counts.paths,
        result.counts.operations,
        result.counts.schemas,
        result.counts.evidence_elements,
    );
    if !result.stale.is_empty() {
        out.push_str(&format!(
            "stale citations dropped: {}\n",
            result.stale.len()
        ));
        for stale in &result.stale {
            out.push_str(&format!(
                "  {} {} {}: {}\n",
                stale.task_id, stale.element_kind, stale.pointer, stale.drop_reason
            ));
        }
    }
    if !result.observed_resets.is_empty() {
        out.push_str(&format!(
            "observed resets: {}\n",
            result.observed_resets.len()
        ));
        for reset in &result.observed_resets {
            out.push_str(&format!(
                "  {} {}: {} -> {}\n",
                reset.task_id, reset.pointer, reset.previous_evidence, reset.new_evidence
            ));
        }
    }
    if !result.requeued_tasks.is_empty() {
        out.push_str(&format!(
            "requeued tasks: {}\n",
            result.requeued_tasks.join(", ")
        ));
    }
    if !result.stale.is_empty() {
        eprintln!(
            "nasca: warning: {} stale citation(s) dropped; requeued: {}",
            result.stale.len(),
            result.requeued_tasks.join(", ")
        );
    }
    if let Some(examples) = &result.examples {
        out.push_str(&example_lines(examples));
    }
    out.push_str(&completeness_lines(&result.completeness));
    write_stdout(&out)
}

/// What an assembly did with captured responses. That real data is in the
/// contract is said on stderr too.
fn example_lines(report: &crate::examples::ExamplesReport) -> String {
    use crate::core::evidence::ExampleSkip;
    use crate::examples::{ExamplesMode, HiddenAction};

    match report.mode {
        None => {
            return format!(
                "captured examples: {} not shown (use --examples redact, skip or drop)\n",
                report.captured
            );
        }
        Some(ExamplesMode::Drop) => {
            let mut out = format!(
                "captured examples: {} deleted; response excerpts in requeue tasks: {} deleted\n",
                report.captured,
                report.excerpts.unwrap_or_default()
            );
            if report.uncleared {
                out.push_str(
                    "warning: deleted text may remain in .nasca/, which could not be cleaned; \
                     run this again when nothing else uses the workspace\n",
                );
            }
            return out;
        }
        Some(ExamplesMode::Redact | ExamplesMode::Skip) => {}
    }
    let mut out = format!(
        "captured examples: {} merged, {} skipped\n",
        report.merged, report.skipped
    );
    for example in &report.decisions {
        let outcome = match example.skipped {
            None => "merged",
            Some(ExampleSkip::Unfit) => {
                "skipped, does not fit a JSON response of the contract or is too large"
            }
            Some(ExampleSkip::Undocumented) => "skipped, the response has no schema",
            Some(ExampleSkip::Sensitive) => "skipped, sensitive",
        };
        out.push_str(&format!(
            "  {} {:?}: {outcome}\n",
            example.origin.pointer, example.origin.step
        ));
        for hidden in &example.hidden {
            let action = match hidden.action {
                HiddenAction::Redacted => "sensitive",
                HiddenAction::LeftOut => "not in the contract, in",
            };
            let category = hidden
                .category
                .map(|category| format!(" ({})", category.as_str()))
                .unwrap_or_default();
            out.push_str(&format!("    {action} {:?}{category}\n", hidden.path));
        }
    }
    if report.merged > 0 {
        eprintln!(
            "nasca: warning: {} example(s) in the contract are captured data; the filter goes by \
             names and formats, so read them before you publish the contract",
            report.merged
        );
    }
    out
}

fn print_standalone_human(report: &crate::standalone::StandaloneReport) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str("standalone verification (no workspace; completeness not checked)\n");
    out.push_str(&format!(
        "  spec: {} (sha256 {})\n",
        report.spec.display(),
        report.spec_sha256
    ));
    out.push_str(&format!(
        "  evidence: {} (sha256 {})\n",
        report.evidence.display(),
        report.evidence_sha256
    ));
    out.push_str(&format!("  repo: {}\n", report.repo.display()));
    match (
        &report.provenance.recorded_commit,
        &report.provenance.head,
        report.provenance.matches_head,
    ) {
        (Some(recorded), Some(_), Some(true)) => {
            out.push_str(&format!("  provenance: {recorded} (matches HEAD)\n"));
        }
        (Some(recorded), Some(head), _) => {
            out.push_str(&format!(
                "  provenance: {recorded} (HEAD is {head}; claims may be stale)\n"
            ));
        }
        (Some(recorded), None, _) => {
            out.push_str(&format!(
                "  provenance: {recorded} (checkout is not a git repository)\n"
            ));
        }
        _ => out.push_str("  provenance: not recorded\n"),
    }
    out.push_str(&format!("  checked: {}\n", report.checked));
    out.push_str(&format!("  valid: {}\n", report.valid));
    out.push_str(&format!("  stale: {}\n", report.stale.len()));
    for stale in &report.stale {
        out.push_str(&format!(
            "    {} [{}] {}: {}\n",
            stale.pointer, stale.element_kind, stale.evidence, stale.reason
        ));
        if let Some(detail) = &stale.detail {
            out.push_str(&format!("      {detail}\n"));
        }
    }
    out.push_str(&format!(
        "  missing evidence: {}\n",
        report.missing_evidence.len()
    ));
    for pointer in &report.missing_evidence {
        out.push_str(&format!("    {pointer}\n"));
    }
    out.push_str(&format!(
        "  orphan evidence: {}\n",
        report.orphan_evidence.len()
    ));
    for pointer in &report.orphan_evidence {
        out.push_str(&format!("    {pointer}\n"));
    }
    out.push_str(&format!(
        "  observed resets: {}\n",
        report.observed_resets.len()
    ));
    for reset in &report.observed_resets {
        match &reset.new_evidence {
            Some(retained) => out.push_str(&format!(
                "    {} [{}] {} -> {} ({})\n",
                reset.pointer, reset.element_kind, reset.previous_evidence, retained, reset.reason
            )),
            None => out.push_str(&format!(
                "    {} [{}] {} ({})\n",
                reset.pointer, reset.element_kind, reset.previous_evidence, reset.reason
            )),
        }
    }
    out.push_str(&format!(
        "  evidence errors: {}\n",
        report.evidence_errors.len()
    ));
    for error in &report.evidence_errors {
        out.push_str(&format!("    {error}\n"));
    }
    let result = if report.exit_code != 0 {
        "fail"
    } else if report.has_findings() || report.provenance.matches_head == Some(false) {
        "findings (pass --strict to fail)"
    } else {
        "pass"
    };
    out.push_str(&format!("result: {result} (exit {})\n", report.exit_code));
    write_stdout(&out)
}

fn print_find_schema_human(result: &crate::query::SchemaSearchResult) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "schemas: {} matched, {} returned (offset {}{})\n",
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for schema in &result.matches {
        out.push_str(&format!(
            "  {} [{}] {} ({})\n",
            schema.schema, schema.status, schema.pointer, schema.task_id
        ));
        for property in &schema.matched_properties {
            out.push_str(&format!(
                "    {} {} {}",
                property.pointer, property.schema_type, property.name
            ));
            if let Some(format) = &property.format {
                out.push_str(&format!(" format={format}"));
            }
            if let Some(grade) = &property.grade {
                out.push_str(&format!(" grade={grade}"));
            }
            out.push('\n');
        }
    }
    write_stdout(&out)
}

fn print_usages_human(result: &crate::query::UsagesResult) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "usages of schema {} (resolved: {}): {} matched, {} returned (offset {}{})\n",
        result.schema,
        result.resolved,
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for usage in &result.operations {
        out.push_str(&format!(
            "  {} ({}) chain={} path={}\n",
            usage.operation,
            usage.task_id,
            usage.schema_chain.join(" -> "),
            usage.reference_path.join(" -> ")
        ));
    }
    for note in &result.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    write_stdout(&out)
}

fn print_citations_human(result: &crate::query::CitationsResult) -> Result<(), CliError> {
    let mut out = String::new();
    let range = match (result.line_start, result.line_end) {
        (Some(start), Some(end)) => format!(":{start}-{end}"),
        _ => String::new(),
    };
    out.push_str(&format!(
        "citations for {}{}: {} matched, {} returned (offset {}{})\n",
        result.file,
        range,
        result.total,
        result.returned,
        result.offset,
        if result.truncated { ", truncated" } else { "" }
    ));
    for entry in &result.matches {
        let location = entry
            .citation
            .as_ref()
            .map(|citation| {
                format!(
                    "{}:{}-{}",
                    citation.file, citation.start_line, citation.end_line
                )
            })
            .unwrap_or_else(|| "?".to_owned());
        out.push_str(&format!(
            "  {} [{}] {} ({}) {}\n",
            entry.pointer,
            entry.element_kind.as_deref().unwrap_or("?"),
            entry.grade,
            entry.task_id,
            location
        ));
    }
    write_stdout(&out)
}

fn print_claims_citations_human(
    report: &crate::citations::ClaimsCitationsReport,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str(&format!(
        "citations --claims (no workspace): {} checked, {} direct, {} nearby, {} not comparable, {} not found, {} unchanged, {} filtered\n",
        report.summary.checked,
        report.summary.direct,
        report.summary.nearby,
        report.summary.not_comparable,
        report.summary.not_found,
        report.summary.unchanged,
        report.summary.filtered
    ));
    for result in &report.results {
        let id = escape_human_id(&result.id);
        out.push_str(&format!(
            "  {id} {}:{}-{}: {}",
            escape_human_id(&result.file),
            result.start_line,
            result.end_line,
            result.status
        ));
        if let Some(reason) = &result.reason {
            out.push_str(&format!(" ({reason})"));
        }
        if let Some(renamed_to) = &result.renamed_to {
            out.push_str(&format!(" -> {}", escape_human_id(renamed_to)));
        }
        if !result.changed_lines.is_empty() {
            let lines: Vec<String> = result.changed_lines.iter().map(u32::to_string).collect();
            out.push_str(&format!(" changed lines: {}", lines.join(",")));
        }
        if let Some(detail) = &result.detail {
            out.push_str(&format!(" - {}", escape_human_id(detail)));
        }
        out.push('\n');
    }
    for note in &report.notes {
        out.push_str(&format!("note: {note}\n"));
    }
    write_stdout(&out)
}

fn print_verify_citations_human(
    report: &crate::verify_citations::VerifyCitationsReport,
) -> Result<(), CliError> {
    let mut out = String::new();
    out.push_str("verify-citations (no workspace)\n");
    out.push_str(&format!(
        "checked citations: {}\nvalid: {}\nfailed: {}\n",
        report.summary.checked, report.summary.valid, report.summary.failed
    ));
    for result in &report.results {
        let index_prefix = result
            .index
            .map(|index| format!("[{index}] "))
            .unwrap_or_default();
        if result.reason.as_deref() == Some("invalidClaim") {
            let label = match (&result.id, result.index) {
                (Some(id), _) => format!("{index_prefix}{}", escape_human_id(id)),
                (None, Some(index)) => format!("[{index}]"),
                (None, None) => "claim".to_owned(),
            };
            out.push_str(&format!("  {label}: invalidClaim"));
            if let Some(detail) = &result.detail {
                out.push_str(&format!(" - {}", escape_human_id(detail)));
            }
            out.push('\n');
            continue;
        }
        let range = match (result.start_line, result.end_line) {
            (Some(start), Some(end)) => format_line_range(start, end),
            _ => "?".to_owned(),
        };
        let commit = result
            .commit
            .as_deref()
            .map(|commit| commit.get(..commit.len().min(7)).unwrap_or(commit))
            .unwrap_or("?");
        let id = result
            .id
            .as_deref()
            .map(escape_human_id)
            .unwrap_or_else(|| "?".to_owned());
        let file = result
            .file
            .as_deref()
            .map(escape_human_id)
            .unwrap_or_else(|| "?".to_owned());
        let rev = result.rev.as_deref().unwrap_or("?");
        if result.valid {
            out.push_str(&format!(
                "  {index_prefix}{id} {file}:{range} @ {rev} ({commit}): valid"
            ));
            if let Some(matched_with) = &result.matched_with {
                out.push_str(&format!(" (matched_with {matched_with})"));
            }
            out.push('\n');
            print_symbol_results(&mut out, &result.symbols);
            continue;
        }
        out.push_str(&format!(
            "  {index_prefix}{id} {file}:{range} @ {rev} ({commit}): {}",
            result.reason.as_deref().unwrap_or("failed")
        ));
        if let Some(detail) = &result.detail {
            out.push_str(&format!(" - {detail}"));
        }
        out.push('\n');
        if let Some(relocation) = &result.relocation {
            let has_cross = relocation
                .candidates
                .iter()
                .any(|span| span.file.is_some() || span.found_by.is_some());
            if !has_cross && relocation.total.is_none() {
                let spans: Vec<String> = relocation
                    .candidates
                    .iter()
                    .map(|span| format_line_range(span.start_line, span.end_line))
                    .collect();
                let status = if relocation.ambiguous {
                    "ambiguous"
                } else {
                    "unique"
                };
                out.push_str(&format!(
                    "    relocation candidates ({status}, nearest first): {}\n",
                    spans.join(", ")
                ));
            } else {
                let spans: Vec<String> = relocation
                    .candidates
                    .iter()
                    .map(format_relocation_candidate)
                    .collect();
                let status = if relocation.ambiguous {
                    "ambiguous"
                } else {
                    "unique"
                };
                let total = match relocation.total {
                    Some(total) if total > relocation.candidates.len() => {
                        format!(", showing {} of {total}", relocation.candidates.len())
                    }
                    Some(total) => format!(", total {total}"),
                    None => String::new(),
                };
                out.push_str(&format!(
                    "    relocation candidates ({status}{total}): {}\n",
                    spans.join(", ")
                ));
            }
            if let Some(suggested) = &relocation.suggested {
                out.push_str(&format!(
                    "    suggested: {}\n",
                    format_relocation_candidate(suggested)
                ));
            }
        }
        if result.snippet_over_max_span {
            out.push_str(
                "    snippet not searched for: it is longer than --max-span allows (0 removes the cap)\n",
            );
        }
        if let Some(skipped) = result.search_skipped {
            out.push_str(&format!(
                "    snippet {}\n",
                crate::verify_citations::describe_skipped(skipped)
            ));
        }
        print_symbol_results(&mut out, &result.symbols);
    }
    for search in &report.searches {
        if search.skipped.total() == 0 {
            continue;
        }
        let limit = match search.max_file_bytes {
            0 => "no size limit".to_owned(),
            limit => format!("limit {limit} bytes"),
        };
        out.push_str(&format!(
            "search at {} skipped {} file(s) ({limit}): {} too large, {} binary\n",
            crate::verify_citations::short_commit(&search.commit),
            search.skipped.total(),
            search.skipped.too_large,
            search.skipped.binary
        ));
        for file in &search.skipped_files {
            out.push_str(&format!(
                "  {}: {}",
                escape_human_id(&file.file),
                file.reason.as_str()
            ));
            if let Some(bytes) = file.bytes {
                out.push_str(&format!(" ({bytes} bytes)"));
            }
            out.push('\n');
        }
        if search.skipped_files_truncated {
            out.push_str(&format!(
                "  ... and {} more\n",
                search.skipped.total() - search.skipped_files.len()
            ));
        }
    }
    let label = if report.exit_code == 0 {
        "pass"
    } else {
        "fail"
    };
    out.push_str(&format!("result: {label} (exit {})\n", report.exit_code));
    write_stdout(&out)
}

fn format_relocation_candidate(span: &crate::verify_citations::RelocatedSpan) -> String {
    let range = format_line_range(span.start_line, span.end_line);
    match (&span.file, &span.found_by) {
        (Some(file), Some(found_by)) => {
            format!("{}:{range} ({found_by})", escape_human_id(file))
        }
        (Some(file), None) => format!("{}:{range}", escape_human_id(file)),
        (None, Some(found_by)) => format!("{range} ({found_by})"),
        (None, None) => range,
    }
}

fn print_symbol_results(
    out: &mut String,
    symbols: &Option<Vec<crate::verify_citations::SymbolResult>>,
) {
    for symbol in symbols.iter().flatten() {
        out.push_str(&format!(
            "    symbol {}: {}",
            escape_human_id(&symbol.symbol),
            symbol.outcome
        ));
        match (&symbol.file, symbol.line) {
            (Some(file), Some(line)) => {
                out.push_str(&format!(" at {}:{line}", escape_human_id(file)));
            }
            (None, Some(line)) => out.push_str(&format!(" at line {line}")),
            _ => {}
        }
        if let Some(skipped) = symbol.search_skipped {
            out.push_str(&format!(
                " ({})",
                crate::verify_citations::describe_skipped(skipped)
            ));
        }
        out.push('\n');
    }
}

fn format_line_range(start: u32, end: u32) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

/// Escape control characters in opaque claim ids for human output so a
/// newline or escape sequence cannot break or spoof report lines. JSON output
/// keeps the original id byte-for-byte.
fn escape_human_id(id: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') => {
                let _ = write!(out, "\\u{{{:x}}}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out
}

fn print_verify_human(result: &VerifyResult) -> Result<(), CliError> {
    let mut out = format!(
        "checked elements: {}\nvalid elements: {}\nstale citations: {}\n",
        result.checked_elements,
        result.valid_elements,
        result.stale.len()
    );
    for stale in &result.stale {
        out.push_str(&format!(
            "  {} {} {}: {}\n",
            stale.task_id, stale.element_kind, stale.pointer, stale.drop_reason
        ));
    }
    out.push_str(&format!(
        "observed resets: {}\n",
        result.observed_resets.len()
    ));
    for reset in &result.observed_resets {
        out.push_str(&format!(
            "  {} {}: {} -> {}\n",
            reset.task_id, reset.pointer, reset.previous_evidence, reset.new_evidence
        ));
    }
    out.push_str(&format!(
        "requeued tasks: {}\nrequeue tasks: {}\n",
        result.requeued_tasks.join(", "),
        result.requeue_task_ids.join(", ")
    ));
    out.push_str(&completeness_lines(&result.completeness));
    write_stdout(&out)
}

fn print_check_human(result: &CheckResult) -> Result<(), CliError> {
    let mut out = String::new();
    if let Some(version) = &result.version {
        out.push_str(&format!("vimanam: {version}\n"));
    }
    match &result.status {
        CheckStatus::Ready => out.push_str("status: ready\n"),
        CheckStatus::Degraded { reason } => {
            out.push_str(&format!("status: degraded\nwarning: {reason}\n"));
        }
    }
    out.push_str(&format!("spec: {}\n", result.spec_path.display()));
    if let Some(file_sha256) = &result.file_sha256 {
        out.push_str(&format!("file sha256: {file_sha256}\n"));
    }
    out.push_str(&format!("findings: {}\n", result.findings.len()));
    let mut by_kind: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for finding in &result.findings {
        *by_kind.entry(finding.kind.as_str()).or_default() += 1;
    }
    for (kind, count) in &by_kind {
        out.push_str(&format!("  {kind}: {count}\n"));
    }
    out.push_str(&format!(
        "requeues enqueued: {}\n",
        result.requeues_enqueued
    ));
    write_stdout(&out)
}

fn print_register_route_human(result: &RegisterRouteResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "registered route: {} {}\n  task: {}\n  transport: {}\n  discovery source: {}\n  status: {}\n  citation: {}:{}-{}\n",
        result.method.as_str(),
        result.path,
        result.task_id,
        result.transport.as_str(),
        result.discovery_source.as_str(),
        result.status.as_str(),
        result.operation_citation.file,
        result.operation_citation.start_line,
        result.operation_citation.end_line,
    ))
}

fn print_probe_plan_human(result: &ProbePlanResult) -> Result<(), CliError> {
    let mut out = format!(
        "probe plan: {}\nbase url: {}\nsteps: {} (ready: {}, commented: {})\nauth: {}\n",
        result.path.display(),
        result.base_url,
        result.steps,
        result.ready_steps,
        result.commented_steps,
        if result.auth_configured { "yes" } else { "no" },
    );
    if result.negative_steps > 0 {
        out.push_str(&format!("negative steps: {}\n", result.negative_steps));
    }
    if result.overwritten {
        out.push_str("overwritten: yes\n");
    }
    write_stdout(&out)
}

fn print_probe_human(result: &ProbeAppResult) -> Result<(), CliError> {
    let mut out = format!(
        "probe run: {}\nbase url: {}\nsteps: {}\n",
        result.probe_run_id,
        result.base_url,
        result.steps.len(),
    );
    for step in &result.steps {
        let status = match (step.status, &step.error) {
            (_, Some(error)) => format!("error: {error}"),
            (Some(status), None) => format!("status {status}"),
            (None, None) => "no response".to_owned(),
        };
        let matched = match &step.negative {
            Some(negative) => negative_result(negative),
            None if step.status_matched => "matched".to_owned(),
            None => "unmatched".to_owned(),
        };
        out.push_str(&format!(
            "  - {}: {} {} -> {} ({matched})\n",
            step.name, step.method, step.path_template, status,
        ));
    }
    out.push_str(&format!(
        "confirmed: {}\nmismatched: {}\nskipped: {}\nupdates: applied={} skipped={}\nrequeues enqueued: {}\n",
        result.confirmed,
        result.mismatched,
        result.skipped,
        result.updates_applied,
        result.updates_skipped,
        result.requeues_enqueued,
    ));
    if !result.ambiguous_steps.is_empty() {
        out.push_str(&format!(
            "several stored routes have the path of a step, so none was confirmed: {}\n",
            result.ambiguous_steps.join(", ")
        ));
    }
    if let Some(counts) = &result.negative {
        out.push_str(&format!(
            "negative steps: passed={} failed={} blocked={} unanswered={}\n",
            counts.passed, counts.failed, counts.blocked, counts.unanswered
        ));
    }
    if let Some(captured) = result.captured_examples {
        out.push_str(&format!(
            "captured examples: {captured}, unfiltered, in .nasca/state.db\n"
        ));
    }
    write_stdout(&out)
}

/// What a negative step showed, with the broken rule.
fn negative_result(negative: &NegativeSummary) -> String {
    let spec = &negative.spec;
    match negative.verdict {
        Some(NegativeVerdict::Rejected) => format!("refused, breaks {spec}"),
        Some(NegativeVerdict::Accepted) => format!("FAILED: accepted input that breaks {spec}"),
        Some(NegativeVerdict::ServerError) => {
            format!("FAILED: server error on input that breaks {spec}")
        }
        Some(NegativeVerdict::Unexpected) => {
            format!("FAILED: not an expected refusal of input that breaks {spec}")
        }
        Some(NegativeVerdict::Blocked) => {
            format!("blocked before the input was judged, breaks {spec}")
        }
        None => format!("unanswered, breaks {spec}"),
    }
}

fn format_breakdown(breakdown: &std::collections::BTreeMap<String, usize>) -> String {
    if breakdown.is_empty() {
        return "(none)".to_owned();
    }
    breakdown
        .iter()
        .map(|(key, count)| format!("{key}={count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn print_policy_human(report: &PolicyReport, policy_path: &Path) -> Result<(), CliError> {
    let mut out = format!("policy: {}\n", policy_path.display());
    match &report.baseline {
        Some(baseline) => {
            let commit = if baseline.commit.is_empty() {
                "(none)"
            } else {
                baseline.commit.as_str()
            };
            out.push_str(&format!(
                "baseline: commit {commit} at {}\n",
                baseline.generated_at
            ));
        }
        None => out.push_str("baseline: (none)\n"),
    }
    out.push_str(&format!(
        "status: {}\nviolations: {}\n",
        if report.passed { "pass" } else { "fail" },
        report.violations.len(),
    ));
    for violation in &report.violations {
        out.push_str(&format!(
            "  - {} [{}]: {}\n",
            violation.rule, violation.source, violation.message
        ));
    }
    out.push_str(&format!("current: {}\n", report.current.summary_line()));
    write_stdout(&out)
}

fn print_policy_show_human(policy: &PolicyConfig, policy_path: &Path) -> Result<(), CliError> {
    let rendered = policy.to_toml().map_err(policy_cli_error)?;
    write_stdout(&format!("policy: {}\n{rendered}", policy_path.display()))
}

fn print_policy_baseline_human(baseline: &Baseline, path: &Path) -> Result<(), CliError> {
    let commit = if baseline.commit.is_empty() {
        "(none)"
    } else {
        baseline.commit.as_str()
    };
    write_stdout(&format!(
        "baseline written: {}\ncommit: {commit}\ngenerated at: {}\nnasca version: {}\nmetrics: {}\n",
        path.display(),
        baseline.generated_at,
        baseline.nasca_version,
        baseline.metrics.summary_line(),
    ))
}

fn print_report_human(report: &Report) -> Result<(), CliError> {
    let schemas = &report.schema_coverage;
    let coverage = &report.route_coverage;
    let drops = &report.drop_rate;
    let evidence = &report.evidence_mix;
    let hygiene = &report.hygiene;
    let probes = &report.probes;
    let mut out = format!(
        "schemas: total={} done={} pending={} claimed={} excluded={} reachable={} parked={}\n",
        schemas.total,
        schemas.done,
        schemas.pending,
        schemas.claimed,
        schemas.excluded,
        schemas.reachable,
        schemas.parked,
    );
    out.push_str(&format!(
        "  excluded reasons: {}\n",
        format_breakdown(&schemas.excluded_reasons)
    ));
    out.push_str(&format!(
        "route coverage: total={} done={} pending={} claimed={} excluded={} unaccounted={}\n",
        coverage.total,
        coverage.done,
        coverage.pending,
        coverage.claimed,
        coverage.excluded,
        coverage.unaccounted,
    ));
    out.push_str(&format!(
        "  excluded reasons: {}\n",
        format_breakdown(&coverage.excluded_reasons)
    ));
    out.push_str(&format!(
        "drop rate: dropped={} kept={} proposed={} ({} bp)\n",
        drops.dropped, drops.kept, drops.proposed, drops.rate.basis_points,
    ));
    out.push_str(&format!(
        "  by element kind: {}\n",
        format_breakdown(&drops.by_element_kind)
    ));
    out.push_str(&format!(
        "  by drop reason: {}\n",
        format_breakdown(&drops.by_drop_reason)
    ));
    out.push_str(&format!(
        "evidence mix: total={} static={} cited={} inferred={} observed={}\n",
        evidence.total, evidence.static_count, evidence.cited, evidence.inferred, evidence.observed,
    ));
    let dependencies = &report.dependencies;
    out.push_str(&format!(
        "dependencies: elements={} with={} none={} unknown={} partial={} total={}\n",
        dependencies.elements,
        dependencies.with_dependencies,
        dependencies.without_dependencies,
        dependencies.unknown,
        dependencies.partial,
        dependencies.total,
    ));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&dependencies.by_kind)
    ));
    out.push_str(&format!(
        "hygiene: requeue={} pending={} claimed={} done={} excluded={} findings={}\n",
        hygiene.requeue_tasks,
        hygiene.pending,
        hygiene.claimed,
        hygiene.done,
        hygiene.excluded,
        hygiene.hygiene_findings,
    ));
    out.push_str(&format!(
        "  by reason: {}\n",
        format_breakdown(&hygiene.by_reason)
    ));
    out.push_str(&format!(
        "  by hygiene finding: {}\n",
        format_breakdown(&hygiene.by_hygiene_finding)
    ));
    let mismatches = &report.type_mismatches;
    out.push_str(&format!("type mismatches: total={}\n", mismatches.total,));
    out.push_str(&format!(
        "  by schema: {}\n",
        format_breakdown(&mismatches.by_schema)
    ));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&mismatches.by_kind)
    ));
    let semantic = &report.semantic_findings;
    out.push_str(&format!("semantic findings: total={}\n", semantic.total));
    out.push_str(&format!(
        "  by kind: {}\n",
        format_breakdown(&semantic.by_kind)
    ));
    out.push_str(&format!(
        "  by task: {}\n",
        format_breakdown(&semantic.by_task)
    ));
    let completeness = &report.completeness;
    out.push_str(&format!(
        "completeness: rows={} known={} absent={} unknown={} not_applicable={} documented={}/{} ({} bp)\n",
        completeness.rows.len(),
        completeness.totals.known,
        completeness.totals.absent,
        completeness.totals.unknown,
        completeness.totals.not_applicable,
        completeness.totals.known,
        completeness.totals.denominator,
        completeness.totals.documented_basis_points,
    ));
    out.push_str(&format!(
        "  by status: {}\n",
        format_breakdown(&completeness.by_status)
    ));
    out.push_str(&format!(
        "  by grade: {}\n",
        format_breakdown(&completeness.totals.by_grade)
    ));
    out.push_str(&format!(
        "  by reason: {}\n",
        format_breakdown(&completeness.totals.by_reason)
    ));
    out.push_str("  by capability:\n");
    for (capability, tally) in &completeness.by_capability {
        out.push_str(&format!(
            "    {capability}: known={} absent={} unknown={} n/a={} ({} bp) grades: {}\n",
            tally.known,
            tally.absent,
            tally.unknown,
            tally.not_applicable,
            tally.documented_basis_points,
            format_breakdown(&tally.by_grade),
        ));
    }
    out.push_str(&format!(
        "probes: runs={} finished={} unfinished={}\n",
        probes.runs, probes.finished, probes.unfinished,
    ));
    for entry in &probes.entries {
        if let Some(summary) = &entry.summary {
            let id = entry.id.map_or_else(|| "-".to_owned(), |id| id.to_string());
            out.push_str(&format!("  probe {id} {}: {summary}\n", entry.base_url));
        }
    }
    write_stdout(&out)
}

fn print_doctor_human(report: &DoctorReport) -> Result<(), CliError> {
    let mut out = String::new();
    for check in &report.checks {
        out.push_str(&format!(
            "[{:<4}] {}: {}\n",
            check.status.as_str(),
            check.id,
            check.message
        ));
        if let Some(hint) = &check.hint {
            out.push_str(&format!("       hint: {hint}\n"));
        }
    }
    out.push_str(&format!(
        "summary: {} ok, {} warn, {} fail\n",
        report.summary.ok, report.summary.warn, report.summary.fail
    ));
    write_stdout(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_batch_accepts_positive_integers_only() {
        assert_eq!(parse_batch("1"), Ok(1));
        assert_eq!(parse_batch("25"), Ok(25));
        assert!(parse_batch("0").is_err());
        assert!(parse_batch("-1").is_err());
        assert!(parse_batch("many").is_err());
    }

    #[test]
    fn parse_lease_accepts_bounded_integers_only() {
        assert_eq!(parse_lease_secs("1"), Ok(1));
        assert_eq!(parse_lease_secs("60"), Ok(60));
        assert_eq!(
            parse_lease_secs(&MAX_LEASE_TTL_SECS.to_string()),
            Ok(MAX_LEASE_TTL_SECS)
        );
        assert!(parse_lease_secs("0").is_err());
        assert!(parse_lease_secs("-1").is_err());
        assert!(parse_lease_secs("86401").is_err());
        assert!(parse_lease_secs("many").is_err());
    }

    #[test]
    fn parse_timeout_accepts_positive_integers_only() {
        assert_eq!(parse_timeout_secs("1"), Ok(1));
        assert_eq!(parse_timeout_secs("30"), Ok(30));
        assert!(parse_timeout_secs("0").is_err());
        assert!(parse_timeout_secs("-1").is_err());
        assert!(parse_timeout_secs("many").is_err());
    }

    #[test]
    fn resolve_repo_prefers_positional_then_global_then_dot() {
        assert_eq!(
            resolve_repo(Some(Path::new("/global")), Some(Path::new("/positional"))),
            PathBuf::from("/positional")
        );
        assert_eq!(
            resolve_repo(Some(Path::new("/global")), None),
            PathBuf::from("/global")
        );
        assert_eq!(resolve_repo(None, None), PathBuf::from("."));
    }
}
