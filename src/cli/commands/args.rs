use super::args_tools::{
    AssembleArgs, CheckArgs, CitationsArgs, CompletionsArgs, DEFAULT_PROBE_CONFIG, DemoArgs,
    DoctorArgs, ExplainArgs, FindSchemaArgs, KeygenArgs, LockArgs, McpArgs, NextArgs, PolicyArgs,
    ProbeArgs, RegisterCommandArgs, RegisterRouteArgs, RenewArgs, ReportArgs, ServeArgs,
    SubmitArgs, UsagesArgs, VerifyArgs, VerifyCitationsArgs,
};
use crate::adapters::SchemaSelection;
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// Top-level `nasca` command line.
#[derive(Debug, Parser)]
#[command(
    name = "nasca",
    version,
    about = "Verify source citations, generate OpenAPI 3.1 contracts, and gate cross-language API ports",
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
    Changes(Box<ChangesArgs>),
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
    /// Register a citation-gated fallback CLI command missed by deterministic adapters.
    RegisterCommand(RegisterCommandArgs),
    /// Validate and verify citations for a file-format contract JSON document.
    RegisterFile(RegisterFileArgs),
    /// Extract or register a citation-gated SQLite schema and migration contract.
    RegisterSqlite(RegisterSqliteArgs),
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

/// Discovery profile accepted by `nasca discover --profile`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum DiscoverProfileArg {
    /// Discover HTTP routes and schemas into `.nasca/state.db` (default).
    #[default]
    Http,
    /// Discover CLI commands, flags, positionals, env vars, and exit codes
    /// into `cli-contract.json` and `cli-evidence.json`.
    Cli,
}

/// Arguments for `nasca discover [REPO] [--profile http|cli] [--include GLOB]... [--include-tests] [--schemas MODE] [--out DIR]`.
#[derive(Debug, Args)]
pub struct DiscoverArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "discover_repo")]
    pub repo: Option<PathBuf>,

    /// Discovery profile: `http` (default) populates `.nasca/state.db`; `cli`
    /// writes `cli-contract.json` and `cli-evidence.json`.
    #[arg(
        long = "profile",
        value_enum,
        default_value = "http",
        value_name = "PROFILE"
    )]
    pub profile: DiscoverProfileArg,

    /// Restrict discovery to files matching GLOB (repeatable; HTTP profile).
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,

    /// Include test code (`tests/`, `benches/`, `examples/`, `#[cfg(test)]`
    /// items, Python `test_*.py`/`*_test.py`/`conftest.py`) as API surface.
    #[arg(long = "include-tests")]
    pub include_tests: bool,

    /// Schema selection (HTTP profile): `reachable` keeps schemas reachable
    /// from route handlers and parks unreachable ones as excluded; `all` keeps
    /// every discovered schema. Defaults to `reachable`.
    #[arg(
        long = "schemas",
        value_enum,
        default_value = "reachable",
        value_name = "MODE"
    )]
    pub schemas: SchemasArg,

    /// Output directory for `--profile cli` (`cli-contract.json` and
    /// `cli-evidence.json`; relative paths resolve against the repository root;
    /// defaults to `.nasca`).
    #[arg(long = "out", alias = "out-dir", value_name = "DIR")]
    pub out: Option<PathBuf>,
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
    /// Strict HTTP port conformance gate over structural fingerprints.
    Port,
    /// Strict CLI port conformance gate over `CliContractDoc` documents.
    CliPort,
    /// Strict file-format port conformance gate over `FileContractDoc` documents.
    FilePort,
    /// Strict SQLite port conformance gate over `SqliteContractDoc` documents.
    SqlitePort,
}

impl ProfileArg {
    /// Convert HTTP-backed profiles into [`crate::changes::ChangeProfile`].
    #[must_use]
    pub const fn to_http_profile(self) -> Option<crate::changes::ChangeProfile> {
        match self {
            Self::Standard => Some(crate::changes::ChangeProfile::Standard),
            Self::Port => Some(crate::changes::ChangeProfile::Port),
            Self::CliPort | Self::FilePort | Self::SqlitePort => None,
        }
    }
}

/// Parse `--accept-fingerprint-skew X:Y`.
fn parse_fingerprint_skew(value: &str) -> Result<crate::changes::FingerprintSkew, String> {
    crate::changes::FingerprintSkew::parse(value)
}

const FROM_REQUIRED_UNLESS: &[&str] = &[
    "spec_a",
    "spec_b",
    "from_contract",
    "to_contract",
    "contract_a",
    "contract_b",
];

const FROM_CONFLICTS: &[&str] = &[
    "spec_a",
    "spec_b",
    "evidence_a",
    "evidence_b",
    "from_contract",
    "to_contract",
    "from_evidence",
    "to_evidence",
    "contract_a",
    "contract_b",
];

const FILE_CONTRACT_CONFLICTS: &[&str] = &[
    "from",
    "to",
    "spec",
    "spec_a",
    "spec_b",
    "evidence_a",
    "evidence_b",
    "from_contract",
    "to_contract",
    "from_evidence",
    "to_evidence",
];

/// Arguments for `nasca changes` (git revisions or plain-files comparison,
/// standard report or port conformance gate).
#[derive(Debug, Args)]
pub struct ChangesArgs {
    /// Older git revision (commit, branch, tag, or remote ref). Required in
    /// git mode; mutually exclusive with --spec-a/--spec-b and --from-contract/--to-contract.
    #[arg(
        long = "from",
        value_name = "REF",
        required_unless_present_any = FROM_REQUIRED_UNLESS,
        conflicts_with_all = FROM_CONFLICTS
    )]
    pub from: Option<String>,

    /// Newer git revision (default: HEAD). Only committed revisions are
    /// compared; uncommitted working-tree changes are ignored with a warning.
    #[arg(
        long = "to",
        value_name = "REF",
        conflicts_with_all = [
            "spec_a",
            "spec_b",
            "evidence_a",
            "evidence_b",
            "from_contract",
            "to_contract",
            "from_evidence",
            "to_evidence",
            "contract_a",
            "contract_b"
        ]
    )]
    pub to: Option<String>,

    /// Committed spec path read at both revisions (its sibling
    /// `evidence.json` is read alongside it) instead of assembling the
    /// workspace into throwaway worktrees.
    #[arg(
        long = "spec",
        value_name = "PATH",
        conflicts_with_all = [
            "spec_a",
            "spec_b",
            "evidence_a",
            "evidence_b",
            "from_contract",
            "to_contract",
            "from_evidence",
            "to_evidence",
            "contract_a",
            "contract_b"
        ]
    )]
    pub spec: Option<PathBuf>,

    /// Plain-files mode: older standalone spec path (read-only, no git).
    #[arg(
        long = "spec-a",
        value_name = "PATH",
        requires = "spec_b",
        conflicts_with_all = ["from", "to", "spec", "from_contract", "to_contract", "from_evidence", "to_evidence"]
    )]
    pub spec_a: Option<PathBuf>,

    /// Plain-files mode: newer standalone spec path (read-only, no git).
    #[arg(
        long = "spec-b",
        value_name = "PATH",
        requires = "spec_a",
        conflicts_with_all = ["from", "to", "spec", "from_contract", "to_contract", "from_evidence", "to_evidence"]
    )]
    pub spec_b: Option<PathBuf>,

    /// Plain-files mode: older evidence sidecar (default: sibling
    /// `evidence.json` next to --spec-a).
    #[arg(
        long = "evidence-a",
        value_name = "PATH",
        requires = "spec_a",
        conflicts_with_all = ["from", "to", "spec", "from_contract", "to_contract", "from_evidence", "to_evidence"]
    )]
    pub evidence_a: Option<PathBuf>,

    /// Plain-files mode: newer evidence sidecar (default: sibling
    /// `evidence.json` next to --spec-b).
    #[arg(
        long = "evidence-b",
        value_name = "PATH",
        requires = "spec_b",
        conflicts_with_all = ["from", "to", "spec", "from_contract", "to_contract", "from_evidence", "to_evidence"]
    )]
    pub evidence_b: Option<PathBuf>,

    /// File-port / SQLite-port profile: older contract JSON path.
    #[arg(
        long = "contract-a",
        value_name = "PATH",
        conflicts_with_all = FILE_CONTRACT_CONFLICTS
    )]
    pub contract_a: Option<PathBuf>,

    /// File-port / SQLite-port profile: newer contract JSON path.
    #[arg(
        long = "contract-b",
        value_name = "PATH",
        conflicts_with_all = FILE_CONTRACT_CONFLICTS
    )]
    pub contract_b: Option<PathBuf>,

    /// SQLite-port profile: migration ledger comparison mode (`exact` or `prefix`).
    #[arg(long = "ledger-mode", value_name = "MODE")]
    pub ledger_mode: Option<String>,

    /// CLI-port profile: older `cli-contract.json` path.
    #[arg(
        long = "from-contract",
        value_name = "PATH",
        conflicts_with_all = ["from", "to", "spec", "spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub from_contract: Option<PathBuf>,

    /// CLI-port profile: newer `cli-contract.json` path.
    #[arg(
        long = "to-contract",
        value_name = "PATH",
        conflicts_with_all = ["from", "to", "spec", "spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub to_contract: Option<PathBuf>,

    /// CLI-port profile: optional older evidence sidecar (`cli-evidence.json`
    /// or `CliDocPortEvidence` JSON).
    #[arg(
        long = "from-evidence",
        value_name = "PATH",
        conflicts_with_all = ["from", "to", "spec", "spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub from_evidence: Option<PathBuf>,

    /// CLI-port profile: optional newer evidence sidecar (`cli-evidence.json`
    /// or `CliDocPortEvidence` JSON).
    #[arg(
        long = "to-evidence",
        value_name = "PATH",
        conflicts_with_all = ["from", "to", "spec", "spec_a", "spec_b", "evidence_a", "evidence_b"]
    )]
    pub to_evidence: Option<PathBuf>,

    /// File-port profile: older `FileContractDoc` JSON path.
    #[arg(
        long = "contract-a",
        value_name = "PATH",
        conflicts_with_all = FILE_CONTRACT_CONFLICTS
    )]
    pub contract_a: Option<PathBuf>,

    /// File-port profile: newer `FileContractDoc` JSON path.
    #[arg(
        long = "contract-b",
        value_name = "PATH",
        conflicts_with_all = FILE_CONTRACT_CONFLICTS
    )]
    pub contract_b: Option<PathBuf>,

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

    /// Port profile (plain-files mode) or file-port profile: the port's source
    /// checkout. Verifies the port's citations there; without it citations are
    /// not checked.
    #[arg(long = "port-source", value_name = "DIR")]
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
    /// Differentially run a TOML probe plan against original and ported CLI binaries.
    CompareCli(PortCompareCliArgs),
    /// Differentially probe a TOML SSE plan against original and ported servers.
    CompareSse(PortCompareSseArgs),
    /// Verify emitted files in a directory against a `FileContractDoc` contract.
    VerifyFiles(PortVerifyFilesArgs),
    /// Differentially compare emitted file artifacts across dirs or a TOML probe plan.
    CompareFiles(PortCompareFilesArgs),
    /// Compare two SQLite databases or execute a cross-runtime SQLite probe plan.
    CompareSqlite(PortCompareSqliteArgs),
}

/// Arguments for `nasca register-file`.
#[derive(Debug, Args)]
pub struct RegisterFileArgs {
    /// Path to a concrete `FileContractDoc` JSON document.
    #[arg(long = "contract", value_name = "PATH", required = true)]
    pub contract: PathBuf,

    /// Optional destination path to write the verified contract JSON atomically.
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,
}

/// Arguments for `nasca port verify-files`.
#[derive(Debug, Args)]
pub struct PortVerifyFilesArgs {
    /// Path to a concrete `FileContractDoc` JSON document.
    #[arg(long = "contract", value_name = "PATH", required = true)]
    pub contract: PathBuf,

    /// Directory containing emitted file artifacts to verify.
    #[arg(long = "dir", value_name = "DIR", required = true)]
    pub dir: PathBuf,

    /// Optional base directory for resolving declared `golden_path` fixtures.
    #[arg(long = "golden-root", value_name = "DIR")]
    pub golden_root: Option<PathBuf>,

    /// Optional repository checkout to verify artifact `citations` against.
    #[arg(long = "port-source", value_name = "REPO")]
    pub port_source: Option<PathBuf>,
}

/// Arguments for `nasca port compare-files`.
#[derive(Debug, Args)]
pub struct PortCompareFilesArgs {
    /// Path to a concrete `FileContractDoc` JSON document.
    #[arg(long = "contract", value_name = "PATH", required = true)]
    pub contract: PathBuf,

    /// Original output directory (requires `--ported`; conflicts with `--plan`).
    #[arg(
        long = "original",
        alias = "orig",
        value_name = "DIR",
        requires = "ported",
        conflicts_with = "plan"
    )]
    pub original: Option<PathBuf>,

    /// Ported output directory (requires `--original`; conflicts with `--plan`).
    #[arg(
        long = "ported",
        alias = "port",
        value_name = "DIR",
        requires = "original",
        conflicts_with = "plan"
    )]
    pub ported: Option<PathBuf>,

    /// TOML file probe plan executing original/ported argv directly into temp dirs.
    #[arg(
        long = "plan",
        value_name = "PATH",
        conflicts_with_all = ["original", "ported"]
    )]
    pub plan: Option<PathBuf>,

    /// Allow extra files present only on the ported side.
    #[arg(long = "allow-added")]
    pub allow_added: bool,

    /// Allow files present on the original side but missing on the ported side.
    #[arg(long = "allow-missing")]
    pub allow_missing: bool,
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

/// Arguments for `nasca port compare-cli`.
#[derive(Debug, Args)]
pub struct PortCompareCliArgs {
    /// TOML differential CLI probe plan.
    #[arg(long = "plan", value_name = "PATH", required = true)]
    pub plan: PathBuf,

    /// Original CLI binary or script to execute.
    #[arg(long = "original", alias = "orig", value_name = "BIN", required = true)]
    pub original: PathBuf,

    /// Ported CLI binary or script to execute.
    #[arg(long = "ported", alias = "port", value_name = "BIN", required = true)]
    pub ported: PathBuf,

    /// Optional parent directory for isolated per-step working directories.
    #[arg(long = "work-dir", value_name = "DIR")]
    pub work_dir: Option<PathBuf>,

    /// Optional JSON file containing existing per-command evidence grades
    /// (`{"schema_version":"1.0","evidence":[{"command_path":[...],"grade":"cited"}]}`).
    #[arg(long = "evidence", value_name = "PATH")]
    pub evidence: Option<PathBuf>,

    /// Optional output path for atomic JSON write (updated evidence file when
    /// `--evidence` is supplied, or the comparison report otherwise).
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,
}

/// Arguments for `nasca port compare-sse`.
#[derive(Debug, Args)]
pub struct PortCompareSseArgs {
    /// TOML differential SSE probe plan.
    #[arg(long = "plan", value_name = "PATH", required = true)]
    pub plan: PathBuf,

    /// Original server base URL (localhost-only unless dual remote flags are set).
    #[arg(long = "original", alias = "orig", value_name = "URL", required = true)]
    pub original: String,

    /// Ported server base URL (localhost-only unless dual remote flags are set).
    #[arg(long = "ported", alias = "port", value_name = "URL", required = true)]
    pub ported: String,

    /// Allow probing a non-localhost URL (must also pass `--confirm-remote`).
    #[arg(long = "allow-remote")]
    pub allow_remote: bool,

    /// Second explicit confirmation required with `--allow-remote`.
    #[arg(long = "confirm-remote")]
    pub confirm_remote: bool,

    /// Optional JSON file containing per-step evidence grades to reconcile
    /// (`{"schema_version":"1.0","evidence":[{"step_id":"...","grade":"cited"}]}`).
    #[arg(long = "evidence", value_name = "PATH")]
    pub evidence: Option<PathBuf>,

    /// Optional output path for atomic JSON write (updated evidence file when
    /// `--evidence` is supplied, or the comparison report otherwise).
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,
}

/// Arguments for `nasca register-sqlite`.
#[derive(Debug, Args)]
pub struct RegisterSqliteArgs {
    /// Logical store / contract name.
    #[arg(long = "name", value_name = "NAME", default_value = "sqlite-store")]
    pub name: String,

    /// Existing `SqliteContractDoc` JSON file to validate and verify citations for.
    #[arg(long = "contract", value_name = "PATH")]
    pub contract: Option<PathBuf>,

    /// One or more `.sql` migration files to extract schema DDL and citations from.
    #[arg(long = "migration", value_name = "PATH")]
    pub migrations: Vec<PathBuf>,

    /// Optional migration ledger table name (e.g. `keel_schema_migrations`).
    #[arg(long = "ledger-table", value_name = "NAME")]
    pub ledger_table: Option<String>,

    /// Migration ledger version column name.
    #[arg(
        long = "ledger-version-col",
        value_name = "NAME",
        default_value = "version"
    )]
    pub ledger_version_col: String,

    /// Optional migration ledger applied_at column name.
    #[arg(long = "ledger-applied-at-col", value_name = "NAME")]
    pub ledger_applied_at_col: Option<String>,

    /// Repeatable expected applied migration version.
    #[arg(long = "ledger-version", value_name = "VERSION")]
    pub ledger_versions: Vec<String>,

    /// Optional required `PRAGMA journal_mode` override.
    #[arg(long = "pragma-journal-mode", value_name = "MODE")]
    pub pragma_journal_mode: Option<String>,

    /// Optional minimum required `PRAGMA synchronous` override.
    #[arg(long = "pragma-synchronous", value_name = "MODE")]
    pub pragma_synchronous: Option<String>,

    /// Optional required `PRAGMA foreign_keys` state (`true`/`false`).
    #[arg(long = "pragma-foreign-keys", value_name = "BOOL")]
    pub pragma_foreign_keys: Option<bool>,

    /// Optional minimum required `PRAGMA busy_timeout` in milliseconds.
    #[arg(long = "pragma-busy-timeout-ms", value_name = "MS")]
    pub pragma_busy_timeout_ms: Option<u64>,

    /// Optional output path to write the registered contract JSON atomically.
    #[arg(long = "out", value_name = "PATH")]
    pub out: Option<PathBuf>,
}

/// Arguments for `nasca port compare-sqlite`.
#[derive(Debug, Args)]
pub struct PortCompareSqliteArgs {
    /// Declarative TOML cross-runtime SQLite probe plan.
    #[arg(long = "plan", value_name = "PATH", conflicts_with_all = ["original_db", "ported_db"])]
    pub plan: Option<PathBuf>,

    /// Direct comparison: path to the original SQLite database file.
    #[arg(
        long = "original-db",
        alias = "orig-db",
        value_name = "PATH",
        requires = "ported_db"
    )]
    pub original_db: Option<PathBuf>,

    /// Direct comparison: path to the ported SQLite database file.
    #[arg(
        long = "ported-db",
        alias = "port-db",
        value_name = "PATH",
        requires = "original_db"
    )]
    pub ported_db: Option<PathBuf>,

    /// Optional registered `SqliteContractDoc` JSON file (required PRAGMAs / ledger / version).
    #[arg(long = "contract", value_name = "PATH")]
    pub contract: Option<PathBuf>,

    /// Optional explicit migration ledger table name.
    #[arg(long = "ledger-table", value_name = "NAME")]
    pub ledger_table: Option<String>,

    /// Optional explicit migration ledger version column name.
    #[arg(long = "ledger-version-col", value_name = "NAME")]
    pub ledger_version_col: Option<String>,

    /// Optional explicit migration ledger applied_at column name.
    #[arg(long = "ledger-applied-at-col", value_name = "NAME")]
    pub ledger_applied_at_col: Option<String>,

    /// Migration ledger match mode (`exact` or `prefix`).
    #[arg(long = "ledger-mode", value_name = "MODE", default_value = "exact")]
    pub ledger_mode: String,

    /// Strictly enforce connection-scoped PRAGMAs (`synchronous`, `foreign_keys`,
    /// `busy_timeout`) on the read-only inspection connection as well as
    /// DB-header `journal_mode`.
    #[arg(long = "strict-connection-pragmas")]
    pub strict_connection_pragmas: bool,

    /// Optional read-only row-equality query formatted as `NAME=SQL` (repeatable).
    #[arg(long = "query", value_name = "NAME=SQL")]
    pub queries: Vec<String>,
}

/// Brief profile accepted by `nasca port brief --profile`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PortBriefProfileArg {
    /// Per-operation OpenAPI port briefs from `.nasca/state.db` (default).
    #[default]
    Http,
    /// Per-command CLI port briefs from a `cli-contract.json` document.
    Cli,
    /// Per-artifact file-format port briefs from a `FileContractDoc` document.
    File,
    /// Per-table SQLite port briefs from a `sqlite-contract.json` document.
    Sqlite,
}

/// Arguments for `nasca port brief`.
#[derive(Debug, Args)]
pub struct PortBriefArgs {
    /// Brief profile: `http` (default) writes OpenAPI operation briefs; `cli`
    /// writes per-command CLI port briefs from `--contract`.
    #[arg(
        long = "profile",
        value_enum,
        default_value = "http",
        value_name = "PROFILE"
    )]
    pub profile: PortBriefProfileArg,

    /// HTTP profile: select an operation by operationId, `METHOD /path`,
    /// canonical pointer, or slug. Repeatable; the default selects every
    /// operation.
    #[arg(long = "operation", value_name = "SELECTOR")]
    pub operations: Vec<String>,

    /// HTTP profile: embed the generated probe step for each selected operation.
    #[arg(long = "probe-steps")]
    pub probe_steps: bool,

    /// CLI profile: path to a concrete `cli-contract.json` document.
    #[arg(long = "contract", value_name = "PATH")]
    pub contract: Option<PathBuf>,

    /// CLI profile: optional source repository checkout for repo-confined
    /// citation excerpts.
    #[arg(long = "source", value_name = "REPO")]
    pub source: Option<PathBuf>,

    /// CLI profile: optional subset filter of command paths (comma-separated
    /// or repeatable, e.g. `serve,db.migrate`).
    #[arg(long = "commands", value_name = "COMMANDS", value_delimiter = ',')]
    pub commands: Vec<String>,

    /// New or empty output directory for the port brief bundle. Required for
    /// `--profile http`; defaults to `cli-port-briefs` for `--profile cli`.
    #[arg(long = "out", value_name = "DIR")]
    pub out: Option<PathBuf>,

    /// HTTP profile: sign the manifest with this secret key file (see `nasca keygen`).
    #[arg(long = "sign-key", value_name = "PATH")]
    pub sign_key: Option<PathBuf>,
}
