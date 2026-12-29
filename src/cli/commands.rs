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

mod args;
mod args_tools;
mod cli_discovery;
mod cli_files;
mod cli_port;
mod cli_sqlite;
mod cli_sse;
mod dispatch;
mod error;
mod handlers;
mod render_reports;
mod render_workflow;

pub use args::{
    ChangesArgs, Cli, Command, DiscoverArgs, DiscoverProfileArg, ExportArgs, ExportFormat,
    InitArgs, PortArgs, PortBriefArgs, PortBriefProfileArg, PortCheckPlanArgs, PortCommand,
    PortCompareCliArgs, PortCompareFilesArgs, PortCompareProbesArgs, PortCompareSqliteArgs,
    PortCompareSseArgs, PortVerifyFilesArgs, ProfileArg, RefreshArgs, RegisterFileArgs,
    RegisterSqliteArgs, ReviewSecurityArgs, SchemasArg,
};
pub use args_tools::{
    AssembleArgs, CheckArgs, CitationsArgs, CompletionsArgs, DEFAULT_PROBE_CONFIG, DemoArgs,
    DoctorArgs, ExplainArgs, FindSchemaArgs, KeygenArgs, KindArg, LockArgs, McpArgs, NextArgs,
    PolicyArgs, PolicyBaselineArgs, PolicyCheckArgs, PolicyCommand, PolicyShowArgs, ProbeArgs,
    RegisterCommandArgs, RegisterRouteArgs, RenewArgs, ReportArgs, ServeArgs, SubmitArgs,
    TransportArg, UsagesArgs, VerifyArgs, VerifyCitationsArgs, parse_element_kind,
};
pub use dispatch::dispatch;
pub use error::{CliError, InitResult};

#[cfg(test)]
use crate::io::store::MAX_LEASE_TTL_SECS;
#[cfg(test)]
use error::{parse_batch, parse_lease_secs, parse_timeout_secs, resolve_repo};
#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;
