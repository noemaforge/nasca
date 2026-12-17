//! CLI subcommand definitions and handlers over [`crate::app::App`].
//!
//! See `docs/implementation.md`, section 7.
//!
//! # Command surface (T4.4 + T4.5)
//!
//! This module owns the commands backed by the [`crate::app::App`] service
//! layer:
//!
//! - `nasca init [REPO]`
//! - `nasca discover [REPO] [--include GLOB]...`
//! - `nasca next [--kind schema|route|requeue] [--batch N]`
//! - `nasca submit <FILE|-> --claim-id ID`
//! - `nasca assemble [--inline-evidence]`
//! - `nasca check [--spec PATH] [--vimanam PATH]`
//! - `nasca register-route --method M --path P --file F --start-line N --end-line N --snippet S ...`
//! - `nasca report`
//! - `nasca probe --config nasca.probe.toml [--allow-remote] [--confirm-remote] [--check-unauthenticated] [--timeout-secs N]`
//! - `nasca mcp [--repo PATH] [--allow-remote-probes] [--vimanam-bin PATH]` (serves the stdio MCP tools + `nasca_spec_repo` prompt)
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
//!   invalid `--kind`, `--batch` below 1, ...).
//! - `1`: runtime or [`crate::app::AppError`]. Human mode prints
//!   `nasca: <message>` to stderr. With `--json`, stderr receives one
//!   structured JSON object
//!   `{"error":{"code":"<kind>","message":"<message>"}}` and stdout stays
//!   empty. Error messages never echo submitted fragment payloads or
//!   environment secrets.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::app::{
    App, AppError, CheckResult, CheckStatus, GitExcludeStatus, ProbeAppResult, ProbeOptions,
    RegisterRouteInput, RegisterRouteResult, Report,
};
use crate::core::discovery::Transport;
use crate::core::fragment::Citation;
use crate::io::probe_runner::{BaseUrlPolicy, RunOptions};
use crate::io::store::{StoreError, TaskKind};
use crate::io::vimanam::VimanamOptions;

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
    /// Lease the next batch of tasks with source spans and verified `$ref` index.
    Next(NextArgs),
    /// Verify citations for a DraftFragment JSON payload and store kept elements.
    Submit(SubmitArgs),
    /// Emit OpenAPI 3.1 `openapi.yaml` + `evidence.json` from verified fragments.
    Assemble(AssembleArgs),
    /// Run `vimanam surface` hygiene checks and enqueue requeue tasks.
    Check(CheckArgs),
    /// Register a citation-gated fallback route missed by deterministic adapters.
    RegisterRoute(RegisterRouteArgs),
    /// Print route coverage, drop rate, evidence mix, hygiene, and probe stats.
    Report(ReportArgs),
    /// Execute a live probe plan, upgrade cited→observed, and enqueue mismatches.
    Probe(ProbeArgs),
    /// Serve the Nasca MCP tools and nasca_spec_repo prompt over stdio (newline-delimited JSON-RPC 2.0).
    Mcp(McpArgs),
}

/// Arguments for `nasca init [REPO]`.
#[derive(Debug, Args)]
pub struct InitArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "init_repo")]
    pub repo: Option<PathBuf>,
}

/// Arguments for `nasca discover [REPO] [--include GLOB]...`.
#[derive(Debug, Args)]
pub struct DiscoverArgs {
    /// Repository root (overrides global `--repo`; default: current directory).
    #[arg(value_name = "REPO", id = "discover_repo")]
    pub repo: Option<PathBuf>,

    /// Restrict discovery to files matching GLOB (repeatable).
    #[arg(long = "include", value_name = "GLOB")]
    pub include: Vec<String>,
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

/// Arguments for `nasca next [--kind ...] [--batch N]`.
#[derive(Debug, Args)]
pub struct NextArgs {
    /// Restrict the claim to one task kind.
    #[arg(long, value_enum, value_name = "KIND")]
    pub kind: Option<KindArg>,

    /// Maximum number of tasks to claim (must be at least 1).
    #[arg(long, default_value_t = 1, value_parser = parse_batch)]
    pub batch: usize,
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

/// Arguments for `nasca assemble [--inline-evidence]`.
#[derive(Debug, Args)]
pub struct AssembleArgs {
    /// Attach `x-evidence` extensions directly in `openapi.yaml`.
    #[arg(long = "inline-evidence")]
    pub inline_evidence: bool,
}

/// Arguments for `nasca check [--spec PATH] [--vimanam PATH]`.
#[derive(Debug, Args)]
pub struct CheckArgs {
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

/// Arguments for `nasca report`.
#[derive(Debug, Args)]
pub struct ReportArgs {}

/// Default repo-relative probe plan filename.
pub const DEFAULT_PROBE_CONFIG: &str = "nasca.probe.toml";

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

    /// Per-exchange timeout in seconds (default: 10).
    #[arg(long = "timeout-secs", value_name = "N", value_parser = parse_timeout_secs)]
    pub timeout_secs: Option<u64>,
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
    /// Git commit SHA pinned at initialization (empty outside a git repo).
    pub git_commit: String,
    /// Adapter ids detected for the repository.
    pub adapters: Vec<String>,
    /// Creation timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub created_at: String,
    /// Whether `.nasca/` was added to the git `info/exclude` file.
    pub git_exclude: GitExcludeStatus,
}

/// Runtime (non-usage) CLI failure with a stable machine-readable code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    /// Stable snake_case error kind for `--json` stderr payloads.
    pub code: &'static str,
    /// Human-readable message (never includes submitted payloads/secrets).
    pub message: String,
}

impl CliError {
    /// Construct a CLI error with the given code and message.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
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
            AppError::Citation(_) => "citation_error",
            AppError::TaskNotFound { .. } => "task_not_found",
            AppError::TaskNotClaimed { .. } => "task_not_claimed",
            AppError::SourceKindMismatch { .. } => "source_kind_mismatch",
            AppError::InvalidStoredFragment { .. } => "invalid_stored_fragment",
            AppError::RegisterRoute(_) => "register_route_error",
            AppError::Probe(_) => "probe_error",
            AppError::ProbeRun(_) => "probe_run_error",
            AppError::Check(_) => "check_error",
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

/// Dispatch an already-parsed [`Cli`].
pub fn dispatch(cli: Cli) -> Result<(), CliError> {
    let json = cli.json;
    let global_repo = cli.repo;
    match cli.command {
        Command::Init(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let result = run_init(&repo)?;
            if json {
                print_json(&result)?;
            } else {
                print_init_human(&result)?;
            }
        }
        Command::Discover(args) => {
            let repo = resolve_repo(global_repo.as_deref(), args.repo.as_deref());
            let summary = run_discover(&repo, &args.include)?;
            if json {
                print_json(&summary)?;
            } else {
                print_discover_human(&summary)?;
            }
        }
        Command::Next(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let batch = run_next(&repo, args.kind.map(TaskKind::from), args.batch)?;
            if json {
                print_json(&batch)?;
            } else {
                print_next_human(&batch)?;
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
        Command::Assemble(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let result = run_assemble(&repo, args.inline_evidence)?;
            if json {
                print_json(&result)?;
            } else {
                print_assemble_human(&result)?;
            }
        }
        Command::Check(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut options = VimanamOptions::default();
            if let Some(spec) = args.spec {
                options = options.with_spec(spec);
            }
            if let Some(vimanam) = args.vimanam {
                options = options.with_binary(vimanam);
            }
            let result = run_check(&repo, &options)?;
            if json {
                print_json(&result)?;
            } else {
                print_check_human(&result)?;
            }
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
        Command::Report(_args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let report = run_report(&repo)?;
            if json {
                print_json(&report)?;
            } else {
                print_report_human(&report)?;
            }
        }
        Command::Probe(args) => {
            let repo = resolve_repo(global_repo.as_deref(), None);
            let mut run = RunOptions::default();
            if let Some(secs) = args.timeout_secs {
                run.timeout = Duration::from_secs(secs);
            }
            run.check_unauthenticated = args.check_unauthenticated;
            let options = ProbeOptions {
                run,
                policy: BaseUrlPolicy::new(args.allow_remote, args.confirm_remote),
            };
            let result = run_probe(&repo, &args.config, &options)?;
            if json {
                print_json(&result)?;
            } else {
                print_probe_human(&result)?;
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
    }
    Ok(())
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

fn run_init(repo: &Path) -> Result<InitResult, CliError> {
    let app = App::init(repo)?;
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
        adapters,
        created_at: meta.created_at,
        git_exclude,
    })
}

fn run_discover(repo: &Path, includes: &[String]) -> Result<crate::app::DiscoverSummary, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.discover(includes)?)
}

fn run_next(
    repo: &Path,
    kind: Option<TaskKind>,
    batch: usize,
) -> Result<crate::app::NextBatch, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.next(kind, batch)?)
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

fn run_assemble(
    repo: &Path,
    inline_evidence: bool,
) -> Result<crate::app::AssembleResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.assemble(inline_evidence)?)
}

fn run_check(repo: &Path, options: &VimanamOptions) -> Result<CheckResult, CliError> {
    let app = App::open(repo)?;
    Ok(app.check(options)?)
}

fn run_register_route(
    repo: &Path,
    input: &RegisterRouteInput,
) -> Result<RegisterRouteResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.register_route(input)?)
}

fn run_report(repo: &Path) -> Result<Report, CliError> {
    let app = App::open(repo)?;
    Ok(app.report()?)
}

fn run_probe(
    repo: &Path,
    config: &Path,
    options: &ProbeOptions,
) -> Result<ProbeAppResult, CliError> {
    let mut app = App::open(repo)?;
    Ok(app.probe(config, options)?)
}

fn run_mcp(repo: &Path, policy: crate::mcp::tools::ServerPolicy) -> Result<(), CliError> {
    crate::mcp::server::run_stdio(repo, policy)
        .map_err(|err| CliError::new("mcp_error", err.to_string()))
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
    write_stdout(&format!(
        "initialized workspace at {}\n  database: {}\n  git commit: {commit}\n  adapters: {adapters}\n  created at: {}\n  git exclude: {git_exclude}\n",
        result.repo_root.display(),
        result.workspace_path.display(),
        result.created_at,
    ))
}

fn print_discover_human(summary: &crate::app::DiscoverSummary) -> Result<(), CliError> {
    let adapters = if summary.adapters_used.is_empty() {
        "(none)".to_owned()
    } else {
        summary.adapters_used.join(", ")
    };
    write_stdout(&format!(
        "adapters: {adapters}\nschemas enqueued: {}\nroutes enqueued: {}\nexclusions: {}\ntasks total: {}\n",
        summary.schemas_enqueued, summary.routes_enqueued, summary.exclusions, summary.tasks_total,
    ))
}

fn print_next_human(batch: &crate::app::NextBatch) -> Result<(), CliError> {
    let mut out = format!(
        "claim id: {}\nclaimed tasks: {}\n",
        batch.claim_id,
        batch.tasks.len()
    );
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
    write_stdout(&out)
}

fn print_submit_human(result: &crate::app::SubmitResult) -> Result<(), CliError> {
    let mut out = format!(
        "task: {}\nclaim id: {}\nkind: {}\ntarget: {}\nproposed: {}\nkept: {}\ndropped: {}\ntask status: {}\n",
        result.task_id,
        result.claim_id,
        result.kind.as_str(),
        result.target_key,
        result.proposed,
        result.kept,
        result.dropped,
        result.task_status,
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
    write_stdout(&out)
}

fn print_assemble_human(result: &crate::app::AssembleResult) -> Result<(), CliError> {
    write_stdout(&format!(
        "openapi: {}\nevidence: {}\npaths: {}\nroutes: {}\nschemas: {}\nevidence elements: {}\n",
        result.openapi_path.display(),
        result.evidence_path.display(),
        result.counts.paths,
        result.counts.operations,
        result.counts.schemas,
        result.counts.evidence_elements,
    ))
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
        let matched = if step.status_matched {
            "matched"
        } else {
            "unmatched"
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
    write_stdout(&out)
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

fn print_report_human(report: &Report) -> Result<(), CliError> {
    let coverage = &report.route_coverage;
    let drops = &report.drop_rate;
    let evidence = &report.evidence_mix;
    let hygiene = &report.hygiene;
    let probes = &report.probes;
    let mut out = format!(
        "route coverage: total={} done={} pending={} claimed={} excluded={}\n",
        coverage.total, coverage.done, coverage.pending, coverage.claimed, coverage.excluded,
    );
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
