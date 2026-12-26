//! Human and `--json` CLI surface over [`crate::app::App`].
//!
//! # Surface (T4.4)
//!
//! `clap` parses the subcommands implemented on the shared service layer:
//! `init`, `discover`, `refresh`, `next`, `submit`, `assemble`, `check`,
//! `register-route`, `report`, `doctor`, `export`, `probe`, and `mcp`. `--json` and
//! `--repo PATH` are global flags.
//!
//! # Workspace creation vs MCP
//!
//! `init` writes the pinned workspace metadata through [`App::init`]. Every
//! other CLI subcommand opens the workspace with [`App::open`], which via
//! `Store::open_workspace` creates `.nasca/state.db` and its schema on demand
//! without a `meta` row, so CLI commands can run before `init`. The MCP server
//! does not auto-create: its tools (other than `nasca_init`) refuse a missing
//! `.nasca/state.db` with a structured `workspace_not_initialized` tool error
//! and require an explicit `nasca_init`.
//!
//! # Exit codes
//!
//! - `0` — success (including `--help`/`--version`, and `doctor` when no
//!   check is a hard failure).
//! - `2` — clap usage or argument validation error. Plain clap text on stderr,
//!   except when `--json` was passed anywhere on the command line: then a
//!   structured `{"error":{"code":"usage_error","message":"..."}}` object is
//!   written to stderr instead (exit code stays `2`). Running `nasca` with no
//!   subcommand prints a short getting-started block instead of the bare clap
//!   error, but keeps exit code `2`.
//! - `1` — runtime or [`crate::app::AppError`] failure. Human mode writes
//!   `nasca: <message>` to stderr; `--json` mode writes one structured JSON
//!   object `{"error":{"code":"<kind>","message":"..."}}` to stderr and keeps
//!   stdout empty. `verify-citations` reports with failed citations also exit
//!   `1`, including per-claim `invalidClaim` results from
//!   `--per-claim-errors` (invalid claim shape, duplicate ids/JSON keys,
//!   missing/invalid per-claim `rev`, and unsafe paths) and failed claims with
//!   relocation suggestions from `--relocate-across-files`.
//! - `2` — `verify-citations` bad input (malformed claims JSON, non-array top
//!   level, empty array, unsafe paths, missing input file, invalid `--rev` or
//!   `--from`), reported through the same error envelope; clap usage errors
//!   also exit `2`. Without `--per-claim-errors`, invalid claim shape,
//!   duplicate ids, unsafe paths, and missing/invalid per-claim `rev` are also
//!   exit `2`; with it, those become exit `1` `invalidClaim` results while
//!   malformed JSON, non-array/empty arrays, invalid `--rev`, and invalid
//!   `--from` remain exit `2`.
//! - `3`/`4`/`5` — `nasca changes --profile port` gate failures (structural
//!   drift, missing evidence, fingerprint skew); the report is printed without
//!   an error envelope. `verify` and `check` use the same codes when the
//!   contract, its evidence or the fingerprint version differs from
//!   `nasca.lock`.
//!
//! `doctor`, `verify-citations`, and port-profile `changes` are commands that
//! can exit nonzero without an error envelope: `doctor` prints its full report
//! when a check is a hard failure, `verify-citations` prints its report when
//! any citation fails, and `changes --profile port` prints its report on gate
//! failures (warnings never change `doctor`'s exit code).

use std::ffi::OsString;

use clap::Parser;
use clap::error::ErrorKind;

pub mod commands;

pub use commands::{Cli, CliError, Command};

/// Entry point for the `nasca` binary.
///
/// Parses process arguments with `clap`, dispatches to [`App`](crate::app::App)
/// handlers, and returns the process exit code: `0` on success, `2` on clap
/// usage errors or `verify-citations` bad input, `1` on runtime errors or a
/// failed `verify-citations` report / `doctor` hard failure.
pub fn run() -> i32 {
    run_from(std::env::args_os())
}

/// Parse `args` and run the selected subcommand, returning the exit code.
///
/// `0` on success; `2` on clap usage errors or `verify-citations` bad input
/// (reported through the error envelope); `1` on runtime errors, a `doctor`
/// hard failure, or a `verify-citations` report with failed citations.
///
/// Exposed for tests; `args[0]` is the program name as with clap.
pub fn run_from<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let wants_json = args.iter().any(|arg| arg == "--json");
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            if !err.use_stderr() {
                let _ = err.print();
                return 0;
            }
            if wants_json {
                report_json_error("usage_error", &err.to_string());
            } else if matches!(
                err.kind(),
                ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) {
                print_first_run_guidance();
            } else {
                let _ = err.print();
            }
            return 2;
        }
    };
    let json = cli.json;
    match commands::dispatch(cli) {
        Ok(code) => code,
        Err(err) => {
            report_error(&err, json);
            err.exit_code()
        }
    }
}

/// Print a short getting-started block for a bare `nasca` invocation.
///
/// The process still exits `2`: this replaces clap's terse
/// "requires a subcommand" error, not the usage-error exit code.
fn print_first_run_guidance() {
    eprintln!(
        "\
nasca: no subcommand given

try it first (no repository needed):
  nasca demo        run the bundled example end to end, offline

getting started in a repository:
  nasca init        initialize the workspace (.nasca/state.db)
  nasca discover    find schemas and routes to spec
  nasca next        claim a task for your agent to draft
  nasca submit      verify and store the drafted fragment
  nasca assemble    write openapi.yaml + evidence.json
  nasca report      coverage, drop rate, and evidence mix

helpful next:
  nasca doctor      readiness checklist for this repository
  nasca mcp         serve Nasca to your coding agent over stdio
  nasca serve       let an agent call your API by its contract
  nasca completions <shell>   print bash/zsh/fish/powershell/elvish completions

docs: https://vimanam.dev/nasca/quickstart/
run `nasca --help` for every command and flag."
    );
}

fn report_error(err: &CliError, json: bool) {
    if json {
        report_json_error(err.code, &err.message);
    } else {
        eprintln!("nasca: {}", err.message);
    }
}

fn report_json_error(code: &str, message: &str) {
    let payload = serde_json::json!({
        "error": {
            "code": code,
            "message": message,
        }
    });
    let line = serde_json::to_string(&payload).unwrap_or_else(|_| {
        "{\"error\":{\"code\":\"serialization_error\",\"message\":\"failed to serialize error\"}}"
            .to_owned()
    });
    eprintln!("{line}");
}
