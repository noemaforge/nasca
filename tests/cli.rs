//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use clap::Parser;
use clap::error::ErrorKind;
use nasca::cli::commands::KindArg;
use nasca::cli::{Cli, Command as CliCommand};
use serde_json::Value;
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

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

const AXUM_ROUTE_ONLY_SOURCE: &str = r#"use axum::{Router, routing::get};

pub fn build() -> Router {
    Router::new().route("/api/ping", get(ping))
}

async fn ping() -> &'static str {
    "pong"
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

fn repo_str(repo: &Path) -> &str {
    repo.to_str().expect("UTF-8 temp path")
}

fn git_head(repo: &Path) -> String {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        // Same ceiling as the spawned `nasca` commands: a bare temp dir must
        // not be resolved against a repository that happens to enclose
        // `$TMPDIR` (the test compares this against `nasca init`'s output).
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// The temp-dir ceiling for git discovery in spawned commands. Tests build
/// repositories under the system temp dir; with this ceiling a test "repo"
/// that was never `git init`ed is not treated as part of a work tree that
/// happens to enclose `$TMPDIR`, so `nasca init` never appends `.nasca/` to
/// that outer repository's `info/exclude`. Nasca keeps
/// `GIT_CEILING_DIRECTORIES` when it clears inherited `GIT_*` variables.
fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

/// `Command::new(BIN)` with [`git_ceiling`] applied.
fn nasca_command() -> Command {
    let mut command = Command::new(BIN);
    command.env("GIT_CEILING_DIRECTORIES", git_ceiling());
    command
}

fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    nasca_command().args(args).output().expect("spawn nasca")
}

fn run_args_with_stdin(args: &[&str], stdin: &str) -> Output {
    let mut child = nasca_command()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nasca");
    {
        let mut handle = child.stdin.take().expect("piped stdin");
        handle.write_all(stdin.as_bytes()).expect("write stdin");
    }
    child.wait_with_output().expect("wait for nasca")
}

fn parse_stdout_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "expected success, got {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn parse_stderr_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn assert_exit_code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "unexpected exit code; stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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
    serde_json::json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

fn minimal_schema_fragment(source: &str) -> Value {
    serde_json::json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation_json(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {},
    })
}

fn init_and_discover(repo: &Path) -> Value {
    let init = run_args(["init", repo_str(repo), "--json"]);
    parse_stdout_json(&init);
    let discover = run_args(["discover", "--repo", repo_str(repo), "--json"]);
    parse_stdout_json(&discover)
}

#[test]
fn parser_defaults_and_global_flags() {
    let cli = Cli::try_parse_from(["nasca", "init"]).expect("parse init");
    assert!(cli.repo.is_none());
    assert!(!cli.json);
    match cli.command {
        CliCommand::Init(args) => assert!(args.repo.is_none()),
        other => panic!("expected init, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "init", "/tmp/repo", "--json"]).expect("parse init repo");
    assert!(cli.json);
    match cli.command {
        CliCommand::Init(args) => assert_eq!(args.repo, Some(PathBuf::from("/tmp/repo"))),
        other => panic!("expected init, got {other:?}"),
    }

    // Global options are accepted after the subcommand too.
    let cli = Cli::try_parse_from(["nasca", "next", "--repo", "/tmp/repo", "--json"])
        .expect("parse global flags after subcommand");
    assert!(cli.json);
    assert_eq!(cli.repo, Some(PathBuf::from("/tmp/repo")));
    match cli.command {
        CliCommand::Next(args) => {
            assert!(args.kind.is_none());
            assert_eq!(args.batch, 1);
            assert_eq!(args.lease_secs, 300);
        }
        other => panic!("expected next, got {other:?}"),
    }
}

#[test]
fn parser_discover_includes_and_repo_positional() {
    let cli = Cli::try_parse_from([
        "nasca",
        "discover",
        "/tmp/repo",
        "--include",
        "src/**",
        "--include",
        "tests/**",
    ])
    .expect("parse discover");
    match cli.command {
        CliCommand::Discover(args) => {
            assert_eq!(args.repo, Some(PathBuf::from("/tmp/repo")));
            assert_eq!(
                args.include,
                vec!["src/**".to_owned(), "tests/**".to_owned()]
            );
            assert!(!args.include_tests);
        }
        other => panic!("expected discover, got {other:?}"),
    }
}

#[test]
fn parser_next_flags_and_validation() {
    let cli = Cli::try_parse_from(["nasca", "next", "--kind", "route", "--batch", "3"])
        .expect("parse next");
    match cli.command {
        CliCommand::Next(args) => {
            assert_eq!(args.kind, Some(KindArg::Route));
            assert_eq!(args.batch, 3);
            assert_eq!(args.lease_secs, 300);
        }
        other => panic!("expected next, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "next", "--lease-secs", "60"]).expect("parse next lease");
    match cli.command {
        CliCommand::Next(args) => assert_eq!(args.lease_secs, 60),
        other => panic!("expected next, got {other:?}"),
    }

    for kind in ["schema", "route", "requeue"] {
        let cli = Cli::try_parse_from(["nasca", "next", "--kind", kind]).expect("parse kind");
        match cli.command {
            CliCommand::Next(args) => assert!(args.kind.is_some()),
            other => panic!("expected next, got {other:?}"),
        }
    }

    let err =
        Cli::try_parse_from(["nasca", "next", "--batch", "0"]).expect_err("reject zero batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    let err = Cli::try_parse_from(["nasca", "next", "--batch", "abc"])
        .expect_err("reject non-numeric batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    let err =
        Cli::try_parse_from(["nasca", "next", "--kind", "bogus"]).expect_err("reject unknown kind");
    assert_eq!(err.kind(), ErrorKind::InvalidValue);
    let err =
        Cli::try_parse_from(["nasca", "next", "--batch=-1"]).expect_err("reject negative batch");
    assert_eq!(err.kind(), ErrorKind::ValueValidation);
    for bad in ["0", "-1", "86401", "many"] {
        let err = Cli::try_parse_from(["nasca", "next", "--lease-secs", bad])
            .expect_err("reject invalid lease-secs");
        assert_eq!(err.kind(), ErrorKind::ValueValidation, "value {bad}");
    }
}

#[test]
fn parser_submit_and_assemble_flags() {
    let cli = Cli::try_parse_from(["nasca", "submit", "fragment.json", "--claim-id", "claim-1"])
        .expect("parse submit");
    match cli.command {
        CliCommand::Submit(args) => {
            assert_eq!(args.file, PathBuf::from("fragment.json"));
            assert_eq!(args.claim_id, "claim-1");
        }
        other => panic!("expected submit, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "submit", "-", "--claim-id", "c"]).expect("stdin submit");
    match cli.command {
        CliCommand::Submit(args) => assert_eq!(args.file, PathBuf::from("-")),
        other => panic!("expected submit, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["nasca", "renew", "--claim-id", "claim-1"]).expect("parse renew");
    match cli.command {
        CliCommand::Renew(args) => {
            assert_eq!(args.claim_id, "claim-1");
            assert_eq!(args.lease_secs, None);
        }
        other => panic!("expected renew, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "nasca",
        "renew",
        "--claim-id",
        "claim-1",
        "--lease-secs",
        "120",
    ])
    .expect("parse renew lease");
    match cli.command {
        CliCommand::Renew(args) => {
            assert_eq!(args.claim_id, "claim-1");
            assert_eq!(args.lease_secs, Some(120));
        }
        other => panic!("expected renew, got {other:?}"),
    }
    let err = Cli::try_parse_from(["nasca", "renew"]).expect_err("renew needs claim-id");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    for bad in ["0", "-1", "86401", "many"] {
        let err = Cli::try_parse_from(["nasca", "renew", "--claim-id", "c", "--lease-secs", bad])
            .expect_err("reject invalid renew lease-secs");
        assert_eq!(err.kind(), ErrorKind::ValueValidation, "value {bad}");
    }

    let err = Cli::try_parse_from(["nasca", "submit", "fragment.json"])
        .expect_err("claim id is required");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    let err =
        Cli::try_parse_from(["nasca", "submit", "--claim-id", "c"]).expect_err("file required");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let cli = Cli::try_parse_from(["nasca", "assemble"]).expect("parse assemble");
    match cli.command {
        CliCommand::Assemble(args) => {
            assert!(!args.inline_evidence);
            assert!(!args.strict);
            assert!(args.out.is_none());
            assert!(args.title.is_none());
            assert!(args.api_version.is_none());
            assert!(args.server.is_empty());
            assert!(!args.force);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["nasca", "assemble", "--inline-evidence"])
        .expect("parse assemble inline");
    match cli.command {
        CliCommand::Assemble(args) => assert!(args.inline_evidence),
        other => panic!("expected assemble, got {other:?}"),
    }
    let cli = Cli::try_parse_from([
        "nasca",
        "assemble",
        "--inline-evidence",
        "--strict",
        "--out",
        "docs/spec",
        "--title",
        "Widgets API",
        "--api-version",
        "2.3.4",
        "--server",
        "https://api.example.com",
        "--server",
        "http://localhost:8080",
        "--force",
    ])
    .expect("parse assemble flags");
    match cli.command {
        CliCommand::Assemble(args) => {
            assert!(args.inline_evidence);
            assert!(args.strict);
            assert_eq!(args.out, Some(PathBuf::from("docs/spec")));
            assert_eq!(args.title.as_deref(), Some("Widgets API"));
            assert_eq!(args.api_version.as_deref(), Some("2.3.4"));
            assert_eq!(
                args.server,
                vec![
                    "https://api.example.com".to_owned(),
                    "http://localhost:8080".to_owned()
                ]
            );
            assert!(args.force);
        }
        other => panic!("expected assemble, got {other:?}"),
    }
}

#[test]
fn parser_rejects_unknown_flags_and_subcommands() {
    let err = Cli::try_parse_from(["nasca", "next", "--bogus"]).expect_err("unknown flag");
    assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    let err = Cli::try_parse_from(["nasca", "--nope"]).expect_err("unknown global flag");
    assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    let err = Cli::try_parse_from(["nasca", "frobnicate"]).expect_err("unknown subcommand");
    assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
}

#[test]
fn init_json_and_human_outputs() {
    let (_dir, repo) = axum_repo();

    let output = run_args(["init", repo_str(&repo), "--json"]);
    let json = parse_stdout_json(&output);
    assert_eq!(
        json["repo_root"],
        Value::String(
            fs::canonicalize(&repo)
                .expect("canonicalize")
                .display()
                .to_string()
        )
    );
    assert!(
        json["workspace_path"]
            .as_str()
            .expect("workspace_path")
            .ends_with(".nasca/state.db")
    );
    assert_eq!(json["git_commit"], Value::String(git_head(&repo)));
    assert_eq!(json["adapters"], serde_json::json!(["rust-axum"]));
    assert!(
        json["created_at"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );

    let human = run_args(["init", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("initialized workspace at"), "{stdout}");
    assert!(stdout.contains("adapters: rust-axum"), "{stdout}");
}

#[test]
fn discover_json_with_axum_fixture() {
    let (_dir, repo) = axum_repo();
    let summary = init_and_discover(&repo);

    assert_eq!(summary["adapters_used"], serde_json::json!(["rust-axum"]));
    assert_eq!(summary["schemas_enqueued"], 1);
    assert_eq!(summary["routes_enqueued"], 1);
    assert_eq!(summary["exclusions"], 1);
    assert_eq!(summary["exclusions_by_reason"]["route_service"], 1);
    assert_eq!(summary["tasks_total"], 3);

    let with_tests = run_args(["discover", repo_str(&repo), "--include-tests", "--json"]);
    let summary_with_tests = parse_stdout_json(&with_tests);
    assert_eq!(summary_with_tests["routes_enqueued"], 1);
}

#[test]
fn discover_include_tests_flag_parses_and_scans_test_code() {
    let cli = Cli::try_parse_from(["nasca", "discover", "--include-tests"])
        .expect("parse discover --include-tests");
    match cli.command {
        CliCommand::Discover(args) => assert!(args.include_tests),
        other => panic!("expected discover, got {other:?}"),
    }

    let test_source = r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-only", get(test_route))
}
async fn test_route() {}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        ("tests/route_test.rs", test_source),
    ]);
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let default = run_args(["discover", repo_str(&repo), "--json"]);
    let default_summary = parse_stdout_json(&default);
    assert_eq!(default_summary["routes_enqueued"], 1);
    assert_eq!(default_summary["exclusions_by_reason"]["test_code"], 1);

    let included = run_args(["discover", repo_str(&repo), "--include-tests", "--json"]);
    let included_summary = parse_stdout_json(&included);
    assert_eq!(included_summary["routes_enqueued"], 2);
    assert!(
        included_summary["exclusions_by_reason"]
            .get("test_code")
            .is_none(),
        "{included_summary}"
    );
}

#[test]
fn discover_honors_include_and_positional_repo() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let output = run_args(["discover", repo_str(&repo), "--include", "src/**", "--json"]);
    let summary = parse_stdout_json(&output);
    assert_eq!(summary["routes_enqueued"], 1);
    assert_eq!(summary["schemas_enqueued"], 1);

    let human = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("adapters: rust-axum"), "{stdout}");
    assert!(stdout.contains("tasks total:"), "{stdout}");
}

#[test]
fn next_json_claims_batch_and_human_output() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let output = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&output);
    assert!(batch["claim_id"].as_str().is_some_and(|id| !id.is_empty()));
    let tasks = batch["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["task_id"], "schema:RunSummary");
    assert_eq!(tasks[0]["kind"], "schema");
    assert_eq!(tasks[0]["lease_ttl_secs"], 300);
    assert!(
        tasks[0]["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "next payload missing task lease_expires_at: {batch}"
    );
    assert_eq!(batch["lease_expires_at"], tasks[0]["lease_expires_at"]);
    assert_eq!(batch["remaining_counts"]["schema"], 0);
    assert_eq!(batch["remaining_counts"]["route"], 1);
    assert_eq!(batch["remaining_counts"]["total"], 1);

    let route = run_args([
        "next",
        "--repo",
        repo_str(&repo),
        "--kind",
        "route",
        "--batch",
        "5",
        "--json",
    ]);
    let batch = parse_stdout_json(&route);
    assert_eq!(batch["tasks"].as_array().expect("tasks").len(), 1);
    assert_eq!(batch["tasks"][0]["kind"], "route");
    assert_eq!(batch["remaining_counts"]["total"], 0);

    let human = run_args(["next", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("claim id:"), "{stdout}");
    assert!(stdout.contains("claimed tasks: 0"), "{stdout}");
    assert!(stdout.contains("remaining:"), "{stdout}");
}

#[test]
fn next_custom_lease_and_renew_cli() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args([
        "next",
        "--repo",
        repo_str(&repo),
        "--lease-secs",
        "60",
        "--json",
    ]);
    let batch = parse_stdout_json(&next);
    assert_eq!(batch["tasks"][0]["lease_ttl_secs"], 60);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();
    let expires = batch["tasks"][0]["lease_expires_at"]
        .as_str()
        .expect("lease_expires_at");
    assert!(expires.ends_with('Z'), "{expires}");
    assert_eq!(batch["lease_expires_at"], expires);

    let renew = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    let renewal = parse_stdout_json(&renew);
    assert_eq!(renewal["claim_id"], claim_id);
    assert_eq!(
        renewal["task_ids"],
        serde_json::json!(["schema:RunSummary"])
    );
    assert_eq!(renewal["lease_ttl_secs"], 60);
    assert!(
        renewal["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "{renewal}"
    );

    let renew_lease = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--lease-secs",
        "120",
        "--json",
    ]);
    let renewal = parse_stdout_json(&renew_lease);
    assert_eq!(renewal["lease_ttl_secs"], 120);

    let human = run_args(["renew", "--repo", repo_str(&repo), "--claim-id", &claim_id]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("lease expires:"), "{stdout}");

    let missing = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        "claim-does-not-exist",
        "--json",
    ]);
    assert_exit_code(&missing, 1);
    let error = parse_stderr_json(&missing);
    assert_eq!(error["error"]["code"], "claim_not_active");

    let bad = run_args([
        "renew",
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--lease-secs",
        "0",
        "--json",
    ]);
    assert_exit_code(&bad, 2);
    assert_eq!(parse_stderr_json(&bad)["error"]["code"], "usage_error");
}

#[test]
fn usage_errors_exit_2() {
    let zero_batch = run_args(["next", "--batch", "0"]);
    assert_exit_code(&zero_batch, 2);
    assert!(zero_batch.stdout.is_empty());
    assert!(!zero_batch.stderr.is_empty());

    let bad_kind = run_args(["next", "--kind", "bogus"]);
    assert_exit_code(&bad_kind, 2);
    assert!(bad_kind.stdout.is_empty());

    for bad_lease in ["0", "-1", "86401", "many"] {
        let output = run_args(["next", "--lease-secs", bad_lease, "--json"]);
        assert_exit_code(&output, 2);
        assert!(output.stdout.is_empty());
        let error = parse_stderr_json(&output);
        assert_eq!(error["error"]["code"], "usage_error");
    }

    let unknown = run_args(["next", "--bogus"]);
    assert_exit_code(&unknown, 2);

    let missing_claim = run_args(["submit", "fragment.json"]);
    assert_exit_code(&missing_claim, 2);

    let no_subcommand = run_args(Vec::<&str>::new());
    assert_exit_code(&no_subcommand, 2);

    // With --json, usage errors emit a structured JSON error on stderr.
    let json_zero = run_args(["next", "--batch", "0", "--json"]);
    assert_exit_code(&json_zero, 2);
    assert!(json_zero.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&json_zero.stderr);
    let parsed: Value = serde_json::from_str(stderr.trim()).expect("json usage error");
    assert_eq!(parsed["error"]["code"], "usage_error");
    assert!(
        parsed["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );
}

#[test]
fn completions_generate_for_every_supported_shell() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let output = run_args(["completions", shell]);
        assert_exit_code(&output, 0);
        assert!(
            output.stderr.is_empty(),
            "{shell} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.trim().is_empty(), "{shell} produced no completions");
        assert!(
            stdout.contains("nasca"),
            "{shell} completions do not mention nasca: {stdout}"
        );
        for sentinel in ["register-route", "completions"] {
            assert!(
                stdout.contains(sentinel),
                "{shell} completions do not mention {sentinel}: {stdout}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn completions_succeeds_when_stdout_reader_is_gone() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    // A socketpair whose peer is already closed behaves like a pipe with no
    // reader: writes fail with EPIPE (Rust ignores SIGPIPE). This is
    // deterministic, unlike racing a real `| head` consumer.
    let (writer, reader) = UnixStream::pair().expect("socketpair");
    drop(reader);
    let child = nasca_command()
        .args(["completions", "bash"])
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nasca");
    let output = child.wait_with_output().expect("wait for nasca");
    assert!(
        output.status.success(),
        "completions failed on a closed stdout: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn completions_reject_unknown_or_missing_shell() {
    let unknown = run_args(["completions", "tcsh"]);
    assert_exit_code(&unknown, 2);
    assert!(unknown.stdout.is_empty());

    let missing = run_args(["completions"]);
    assert_exit_code(&missing, 2);
    assert!(missing.stdout.is_empty());
}

#[test]
fn completions_is_listed_in_top_level_help() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("completions"));
}

#[test]
fn no_subcommand_prints_getting_started_guidance() {
    let output = run_args(Vec::<&str>::new());
    assert_exit_code(&output, 2);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for needle in [
        "nasca demo",
        "nasca init",
        "nasca discover",
        "nasca next",
        "nasca submit",
        "nasca assemble",
        "nasca report",
        "nasca doctor",
        "nasca mcp",
        "nasca completions",
    ] {
        assert!(stderr.contains(needle), "missing {needle:?} in: {stderr}");
    }
    assert!(
        stderr.contains("https://vimanam.dev/nasca/quickstart/"),
        "{stderr}"
    );
}

#[test]
fn no_subcommand_with_json_still_emits_usage_error() {
    let output = run_args(["--json"]);
    assert_exit_code(&output, 2);
    assert!(output.stdout.is_empty());
    assert_eq!(parse_stderr_json(&output)["error"]["code"], "usage_error");
}

#[test]
fn init_and_discover_print_the_next_step() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo)]);
    assert_exit_code(&init, 0);
    let stdout = String::from_utf8_lossy(&init.stdout);
    assert!(stdout.contains("next: nasca discover"), "{stdout}");

    let discover = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("next: nasca next"), "{stdout}");
    assert!(stdout.contains("nasca mcp"), "{stdout}");

    // JSON output stays a pure payload: guidance is human-mode only.
    let json = run_args(["discover", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&json, 0);
    let payload = parse_stdout_json(&json);
    assert!(payload.get("tasks_total").is_some(), "{payload}");
}

#[test]
fn next_on_a_fresh_workspace_points_at_init_and_discover() {
    let (_dir, repo) = axum_repo();
    let output = run_args(["next", "--repo", repo_str(&repo)]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("no pending tasks"), "{stdout}");
    assert!(stdout.contains("nasca init"), "{stdout}");
    assert!(stdout.contains("nasca discover"), "{stdout}");
}

#[test]
fn discover_hint_follows_enqueued_task_kinds() {
    // No adapter work at all: point at register-route instead of `next`.
    let (_dir, empty) = write_repo(&[("README.md", "# no framework markers\n")]);
    let discover = run_args(["discover", "--repo", repo_str(&empty)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("next: no tasks enqueued"), "{stdout}");
    assert!(stdout.contains("register-route"), "{stdout}");

    // Routes but no schemas: the hint must not send the user to `--kind schema`.
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_ROUTE_ONLY_SOURCE),
    ]);
    let discover = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(
        stdout.contains("next: nasca next --kind route --batch 1"),
        "{stdout}"
    );
}

#[test]
fn next_kind_filter_points_at_remaining_work() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_ROUTE_ONLY_SOURCE),
    ]);
    init_and_discover(&repo);
    let output = run_args(["next", "--repo", repo_str(&repo), "--kind", "schema"]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("no schema tasks pending"), "{stdout}");
    assert!(stdout.contains("1 route task remains"), "{stdout}");
    assert!(stdout.contains("nasca next --kind route"), "{stdout}");
}

#[test]
fn missing_submit_file_error_names_the_file() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);
    let missing = repo.join("does-not-exist.json");
    let output = run_args([
        "submit",
        repo_str(&missing),
        "--claim-id",
        "claim-1",
        "--repo",
        repo_str(&repo),
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let payload: Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stderr).trim()).expect("json error");
    assert_eq!(payload["error"]["code"], "io_error");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("message")
            .contains("does-not-exist.json")
    );
}

#[test]
fn submit_json_from_stdin_and_assemble_writes_outputs() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&next);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();
    let fragment = minimal_schema_fragment(AXUM_SOURCE);
    let fragment_text = serde_json::to_string(&fragment).expect("serialize fragment");

    let submit = run_args_with_stdin(
        &[
            "submit",
            "-",
            "--repo",
            repo_str(&repo),
            "--claim-id",
            &claim_id,
            "--json",
        ],
        &fragment_text,
    );
    let result = parse_stdout_json(&submit);
    assert_eq!(result["task_id"], "schema:RunSummary");
    assert_eq!(result["claim_id"], claim_id);
    assert_eq!(result["kind"], "schema");
    assert_eq!(result["target_key"], "RunSummary");
    assert_eq!(result["proposed"], 1);
    assert_eq!(result["kept"], 1);
    assert_eq!(result["dropped"], 0);
    assert!(
        result["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "submit result missing lease_expires_at: {result}"
    );

    let assemble = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let assembled = parse_stdout_json(&assemble);
    let openapi_path = PathBuf::from(assembled["openapi_path"].as_str().expect("openapi_path"));
    let evidence_path = PathBuf::from(assembled["evidence_path"].as_str().expect("evidence_path"));
    let canonical_repo = fs::canonicalize(&repo).expect("canonicalize");
    assert_eq!(openapi_path, canonical_repo.join("openapi.yaml"));
    assert_eq!(evidence_path, canonical_repo.join("evidence.json"));
    assert!(openapi_path.is_file());
    assert!(evidence_path.is_file());
    assert_eq!(assembled["schemas"], 1);
    let yaml = assembled["yaml"].as_str().expect("yaml string");
    assert!(yaml.contains("3.1.0"), "{yaml}");
    assert!(yaml.contains("RunSummary"), "{yaml}");
    assert!(!yaml.contains("x-evidence"), "{yaml}");

    let inline = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--inline-evidence",
        "--json",
    ]);
    let inline_result = parse_stdout_json(&inline);
    let inline_yaml = inline_result["yaml"].as_str().expect("inline yaml");
    assert!(inline_yaml.contains("x-evidence"), "{inline_yaml}");
    let written = fs::read_to_string(&openapi_path).expect("read written openapi.yaml");
    assert!(written.contains("x-evidence"), "{written}");
    let written_evidence = fs::read_to_string(&evidence_path).expect("read evidence.json");
    assert_eq!(
        written_evidence,
        inline_result["evidence_json"]
            .as_str()
            .expect("evidence json")
    );

    let human = run_args(["assemble", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("openapi:"), "{stdout}");
    assert!(stdout.contains("evidence:"), "{stdout}");
}

#[test]
fn submit_from_file_with_invalid_fragment_errors_json_exit_1() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&next);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();

    let fragment_path = repo.join("bad-fragment.json");
    fs::write(&fragment_path, r#"{"kind":"schema"}"#).expect("write invalid fragment");

    let output = run_args([
        "submit",
        fragment_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "json_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );

    // A valid JSON fragment that fails contract validation is a payload error.
    let bad_contract_path = repo.join("bad-contract.json");
    fs::write(
        &bad_contract_path,
        serde_json::json!({
            "kind": "schema",
            "task_id": "schema:Other",
            "name": "RunSummary",
            "source_kind": "deterministic_static",
            "citation": citation_json(AXUM_SOURCE, "src/server.rs", "pub struct RunSummary {"),
            "properties": {},
        })
        .to_string(),
    )
    .expect("write contract-invalid fragment");
    let output = run_args([
        "submit",
        bad_contract_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "payload_error");

    let human = run_args([
        "submit",
        bad_contract_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
    ]);
    assert_exit_code(&human, 1);
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");
}

#[test]
fn runtime_errors_exit_1_with_json_or_human_stderr() {
    let missing = tempdir().expect("tempdir").path().join("does-not-exist");
    let output = run_args(["init", missing.to_str().expect("utf8"), "--json"]);
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "io_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty())
    );

    let human = run_args(["init", missing.to_str().expect("utf8")]);
    assert_exit_code(&human, 1);
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");

    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let bad_glob = run_args([
        "discover",
        "--repo",
        repo_str(&repo),
        "--include",
        "   ",
        "--json",
    ]);
    assert_exit_code(&bad_glob, 1);
    let error = parse_stderr_json(&bad_glob);
    assert_eq!(error["error"]["code"], "invalid_glob_pattern");
}

#[test]
fn assemble_empty_workspace_writes_valid_files() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let output = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let result = parse_stdout_json(&output);
    assert_eq!(result["paths"], 0);
    assert_eq!(result["routes"], 0);
    assert_eq!(result["schemas"], 0);
    assert!(repo.join("openapi.yaml").is_file());
    assert!(repo.join("evidence.json").is_file());
}

const REGISTER_SOURCE: &str = r#"pub struct Note {
    pub id: String,
}

pub fn register() {
    let router = make();
    router.route("/api/notes", get(list_notes));
    router.route("/api/tags", get(list_tags));
}
"#;

fn unsupported_route_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("src/routes.rs", REGISTER_SOURCE)])
}

fn register_route_args<'a>(
    repo: &'a str,
    path: &'a str,
    line: &'a str,
    snippet: &'a str,
) -> Vec<&'a str> {
    vec![
        "register-route",
        "--repo",
        repo,
        "--method",
        "GET",
        "--path",
        path,
        "--file",
        "src/routes.rs",
        "--start-line",
        line,
        "--end-line",
        line,
        "--snippet",
        snippet,
    ]
}

#[test]
fn parser_register_route_and_report_flags() {
    let cli = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "post",
        "--path",
        "/api/notes",
        "--file",
        "src/routes.rs",
        "--start-line",
        "7",
        "--end-line",
        "7",
        "--snippet",
        "router.route(\"/api/notes\", get(list_notes));",
        "--json",
    ])
    .expect("parse register-route");
    assert!(cli.json);
    match cli.command {
        CliCommand::RegisterRoute(args) => {
            assert_eq!(args.method, "post");
            assert_eq!(args.path, "/api/notes");
            assert_eq!(args.file, "src/routes.rs");
            assert_eq!(args.start_line, 7);
            assert_eq!(args.end_line, 7);
            assert_eq!(args.transport, nasca::cli::commands::TransportArg::Http);
            assert!(args.handler_file.is_none());
            assert!(args.handler_start_line.is_none());
            assert!(args.handler_end_line.is_none());
            assert!(args.handler_snippet.is_none());
        }
        other => panic!("expected register-route, got {other:?}"),
    }

    let cli = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/sse",
        "--file",
        "src/routes.rs",
        "--start-line",
        "7",
        "--end-line",
        "7",
        "--snippet",
        "router.route(\"/api/sse\", get(events));",
        "--handler-file",
        "src/routes.rs",
        "--handler-start-line",
        "9",
        "--handler-end-line",
        "9",
        "--handler-snippet",
        "async fn events() {",
        "--transport",
        "static-fallback",
    ])
    .expect("parse register-route with handler citation");
    match cli.command {
        CliCommand::RegisterRoute(args) => {
            assert_eq!(
                args.transport,
                nasca::cli::commands::TransportArg::StaticFallback
            );
            assert_eq!(args.handler_file.as_deref(), Some("src/routes.rs"));
            assert_eq!(args.handler_start_line, Some(9));
            assert_eq!(args.handler_end_line, Some(9));
            assert_eq!(args.handler_snippet.as_deref(), Some("async fn events() {"));
        }
        other => panic!("expected register-route, got {other:?}"),
    }

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
        "--file",
        "src/routes.rs",
        "--start-line",
        "1",
        "--end-line",
        "1",
        "--snippet",
        "x",
        "--transport",
        "bogus",
    ])
    .expect_err("invalid transport is a usage error");
    assert_eq!(err.kind(), ErrorKind::InvalidValue);

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
    ])
    .expect_err("missing required citation flags");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let err = Cli::try_parse_from([
        "nasca",
        "register-route",
        "--method",
        "GET",
        "--path",
        "/api/x",
        "--file",
        "src/routes.rs",
        "--start-line",
        "1",
        "--end-line",
        "1",
        "--snippet",
        "x",
        "--handler-file",
        "src/routes.rs",
    ])
    .expect_err("partial handler citation is a usage error");
    assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

    let cli = Cli::try_parse_from(["nasca", "report"]).expect("parse report");
    assert!(matches!(cli.command, CliCommand::Report(_)));
    let cli =
        Cli::try_parse_from(["nasca", "report", "--repo", "/tmp/repo", "--json"]).expect("report");
    assert!(cli.json);
    assert_eq!(cli.repo, Some(PathBuf::from("/tmp/repo")));
}

#[test]
fn register_route_json_human_and_rejection() {
    let (_dir, repo) = unsupported_route_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let repo_arg = repo_str(&repo);
    let (notes_line, notes_snippet) = find_line(REGISTER_SOURCE, "\"/api/notes\"");
    let notes_line = notes_line.to_string();
    let (tags_line, tags_snippet) = find_line(REGISTER_SOURCE, "\"/api/tags\"");
    let tags_line = tags_line.to_string();

    let mut args = register_route_args(repo_arg, "/api/notes", &notes_line, &notes_snippet);
    args.push("--json");
    let output = run_args(args);
    let result = parse_stdout_json(&output);
    assert_eq!(result["task_id"], "route:GET /api/notes");
    assert_eq!(result["method"], "GET");
    assert_eq!(result["path"], "/api/notes");
    assert_eq!(result["transport"], "http");
    assert_eq!(result["discovery_source"], "agent_registered");
    assert_eq!(result["status"], "pending");
    assert_eq!(result["operation_citation"]["file"], "src/routes.rs");
    assert_eq!(
        result["operation_citation"]["start_line"],
        notes_line.parse::<u32>().expect("line")
    );

    let tags_args = register_route_args(repo_arg, "/api/tags", &tags_line, &tags_snippet);
    let human = run_args(tags_args);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        stdout.contains("registered route: GET /api/tags"),
        "{stdout}"
    );
    assert!(stdout.contains("task: route:GET /api/tags"), "{stdout}");
    assert!(
        stdout.contains("discovery source: agent_registered"),
        "{stdout}"
    );
    assert!(stdout.contains("status: pending"), "{stdout}");

    // Duplicate registration is a structured runtime error (exit 1).
    let mut duplicate_args =
        register_route_args(repo_arg, "/api/notes", &notes_line, &notes_snippet);
    duplicate_args.push("--json");
    let duplicate = run_args(duplicate_args);
    assert_exit_code(&duplicate, 1);
    assert!(duplicate.stdout.is_empty());
    let error = parse_stderr_json(&duplicate);
    assert_eq!(error["error"]["code"], "register_route_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("already registered")),
        "{error}"
    );

    // Invalid citation is also rejected with exit 1 and no extra task.
    let bad_citation = run_args([
        "register-route",
        "--repo",
        repo_arg,
        "--method",
        "GET",
        "--path",
        "/api/missing",
        "--file",
        "src/routes.rs",
        "--start-line",
        &notes_line,
        "--end-line",
        &notes_line,
        "--snippet",
        "not the cited line",
        "--json",
    ]);
    assert_exit_code(&bad_citation, 1);
    let error = parse_stderr_json(&bad_citation);
    assert_eq!(error["error"]["code"], "register_route_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("snippetMismatch")),
        "{error}"
    );

    let report = run_args(["report", "--repo", repo_arg, "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["route_coverage"]["total"], 2);
    assert_eq!(report_json["route_coverage"]["pending"], 2);
    assert_eq!(report_json["route_coverage"]["done"], 0);
    assert_eq!(report_json["drop_rate"]["dropped"], 0);
    assert_eq!(report_json["evidence_mix"]["total"], 0);
    assert_eq!(report_json["completeness"]["totals"]["known"], 0);
    assert!(
        report_json["completeness"]["totals"]["unknown"]
            .as_u64()
            .is_some_and(|unknown| unknown >= 2),
        "{}",
        report_json["completeness"]
    );

    let report_human = run_args(["report", "--repo", repo_arg]);
    assert_exit_code(&report_human, 0);
    let stdout = String::from_utf8_lossy(&report_human.stdout);
    assert!(
        stdout.contains("route coverage: total=2 done=0 pending=2 claimed=0 excluded=0"),
        "{stdout}"
    );
    assert!(stdout.contains("drop rate:"), "{stdout}");
    assert!(stdout.contains("evidence mix:"), "{stdout}");
    assert!(stdout.contains("hygiene:"), "{stdout}");
    assert!(stdout.contains("completeness:"), "{stdout}");
    assert!(stdout.contains("by capability:"), "{stdout}");
    assert!(stdout.contains("probes:"), "{stdout}");
}

#[test]
fn report_json_and_human_on_empty_and_after_discover() {
    let (_dir, empty_repo) = unsupported_route_repo();
    let init = run_args(["init", repo_str(&empty_repo), "--json"]);
    parse_stdout_json(&init);

    let empty_json = run_args(["report", "--repo", repo_str(&empty_repo), "--json"]);
    let report = parse_stdout_json(&empty_json);
    assert_eq!(report["route_coverage"]["total"], 0);
    assert_eq!(report["route_coverage"]["excluded"], 0);
    assert_eq!(report["drop_rate"]["rate"]["numerator"], 0);
    assert_eq!(report["drop_rate"]["rate"]["denominator"], 0);
    assert_eq!(report["drop_rate"]["rate"]["basis_points"], 0);
    assert_eq!(report["evidence_mix"]["static"], 0);
    assert_eq!(report["hygiene"]["requeue_tasks"], 0);
    assert_eq!(report["probes"]["runs"], 0);
    assert_eq!(report["completeness"]["rows"], serde_json::json!([]));
    assert_eq!(report["completeness"]["totals"]["known"], 0);
    assert_eq!(report["completeness"]["totals"]["denominator"], 0);

    let empty_human = run_args(["report", "--repo", repo_str(&empty_repo)]);
    assert_exit_code(&empty_human, 0);
    let stdout = String::from_utf8_lossy(&empty_human.stdout);
    assert!(stdout.contains("route coverage:"), "{stdout}");
    assert!(stdout.contains("drop rate:"), "{stdout}");
    assert!(stdout.contains("completeness:"), "{stdout}");

    let (_axum_dir, axum_repo) = axum_repo();
    init_and_discover(&axum_repo);
    let after_json = run_args(["report", "--repo", repo_str(&axum_repo), "--json"]);
    let after = parse_stdout_json(&after_json);
    assert_eq!(after["route_coverage"]["total"], 2);
    assert_eq!(after["route_coverage"]["pending"], 1);
    assert_eq!(after["route_coverage"]["excluded"], 1);
    assert_eq!(
        after["route_coverage"]["excluded_reasons"]["route_service"],
        1
    );
    assert_eq!(after["hygiene"]["requeue_tasks"], 0);
    assert!(
        after["completeness"]["totals"]["unknown"]
            .as_u64()
            .is_some_and(|unknown| unknown >= 1),
        "{}",
        after["completeness"]
    );

    let after_human = run_args(["report", "--repo", repo_str(&axum_repo)]);
    assert_exit_code(&after_human, 0);
    let stdout = String::from_utf8_lossy(&after_human.stdout);
    assert!(
        stdout.contains("route coverage: total=2 done=0 pending=1 claimed=0 excluded=1"),
        "{stdout}"
    );
    assert!(
        stdout.contains("excluded reasons: route_service=1"),
        "{stdout}"
    );
}

#[test]
fn help_lists_register_route_and_report() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("register-route"), "{stdout}");
    assert!(stdout.contains("report"), "{stdout}");

    let rr_help = run_args(["register-route", "--help"]);
    assert_exit_code(&rr_help, 0);
    let stdout = String::from_utf8_lossy(&rr_help.stdout);
    for flag in [
        "--method",
        "--path",
        "--file",
        "--start-line",
        "--end-line",
        "--snippet",
        "--handler-file",
        "--handler-start-line",
        "--handler-end-line",
        "--handler-snippet",
        "--transport",
    ] {
        assert!(stdout.contains(flag), "missing {flag} in help: {stdout}");
    }

    let report_help = run_args(["report", "--help"]);
    assert_exit_code(&report_help, 0);
    let stdout = String::from_utf8_lossy(&report_help.stdout);
    assert!(stdout.contains("--json"), "{stdout}");
    assert!(stdout.contains("--repo"), "{stdout}");
}

// ---------------------------------------------------------------------------
// T5.4: `nasca probe` integration against a deterministic local server.
// ---------------------------------------------------------------------------

struct LocalProbeServer {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    hits: std::sync::Arc<std::sync::Mutex<usize>>,
}

impl LocalProbeServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(usize) -> (u16, String) + Send + Sync + 'static,
    {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use std::thread;
        use std::time::Duration;

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind local server");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(Mutex::new(0usize));
        let stop_thread = Arc::clone(&stop);
        let hits_thread = Arc::clone(&hits);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match stream.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|w| w == b"\r\n\r\n")
                                        || buffer.len() > 16 * 1024
                                    {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let mut guard = hits_thread.lock().unwrap();
                        let index = *guard;
                        *guard += 1;
                        drop(guard);
                        let (status, body) = handler(index);
                        let reason = if status == 200 { "OK" } else { "Status" };
                        let response = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            handle: Some(handle),
            hits,
        }
    }

    fn hits(&self) -> usize {
        *self.hits.lock().unwrap()
    }
}

impl Drop for LocalProbeServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn seed_probe_route(repo: &Path) {
    use std::collections::BTreeMap;

    use nasca::app::{FragmentEvidence, KeptElementRecord, verified_fragment_from_draft};
    use nasca::core::discovery::{Method as CoreMethod, Transport};
    use nasca::core::evidence::{ElementKind, Evidence};
    use nasca::core::fragment::{
        Citation, DraftFragment, PropertyDraft, ResponseDraft, RouteFragment, SchemaType,
    };
    use nasca::io::pointer::{append_token, route_pointer};
    use nasca::io::store::{VerifiedFragment, format_timestamp};

    let cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "pub struct Route {".to_owned(),
    };
    let property = PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type: SchemaType::String,
        format: None,
        schema_ref: None,
        required: true,
        citation: cite.clone(),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    };
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: CoreMethod::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: cite.clone(),
        handler_citation: cite.clone(),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::from([("id".to_owned(), property)]),
                headers: BTreeMap::new(),
                citation: cite.clone(),
                description: None,
            },
        )]),
    };
    let draft = DraftFragment::Route(Box::new(route));
    let base = route_pointer("GET", "/api/runs");
    let response = append_token(&append_token(&base, "responses"), "200");
    let records = vec![
        KeptElementRecord {
            pointer: base,
            element_kind: ElementKind::Operation.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite.clone()),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: response.clone(),
            element_kind: ElementKind::StatusCode.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite.clone()),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: append_token(&append_token(&response, "properties"), "id"),
            element_kind: ElementKind::ResponseField.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(cite),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
    ];
    let evidence = FragmentEvidence {
        task_id: "route:GET /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "GET /api/runs".to_owned(),
        kept: records.clone(),
    };
    let row: VerifiedFragment = verified_fragment_from_draft(
        &draft,
        serde_json::to_string(&evidence).expect("evidence"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("row");
    let mut app = nasca::app::App::init(repo).expect("init probe fixture");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("seed verified fragment");
}

#[test]
fn parser_probe_flags_and_timeout_validation() {
    let cli = Cli::try_parse_from([
        "nasca",
        "probe",
        "--config",
        "custom.toml",
        "--allow-remote",
        "--confirm-remote",
        "--check-unauthenticated",
        "--timeout-secs",
        "3",
        "--json",
    ])
    .expect("parse probe");
    assert!(cli.json);
    match cli.command {
        CliCommand::Probe(args) => {
            assert_eq!(args.config, PathBuf::from("custom.toml"));
            assert!(args.allow_remote);
            assert!(args.confirm_remote);
            assert!(args.check_unauthenticated);
            assert_eq!(args.timeout_secs, Some(3));
        }
        other => panic!("expected probe, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "probe"]).expect("probe defaults");
    match defaults.command {
        CliCommand::Probe(args) => {
            assert_eq!(args.config, PathBuf::from("nasca.probe.toml"));
            assert!(!args.allow_remote);
            assert!(!args.confirm_remote);
            assert!(!args.check_unauthenticated);
            assert!(args.timeout_secs.is_none());
        }
        other => panic!("expected probe, got {other:?}"),
    }
    let err = Cli::try_parse_from(["nasca", "probe", "--timeout-secs", "0"])
        .expect_err("zero timeout is a usage error");
    assert!(
        matches!(
            err.kind(),
            ErrorKind::ValueValidation | ErrorKind::InvalidValue
        ),
        "unexpected kind: {:?}",
        err.kind()
    );
    let process = run_args(["probe", "--timeout-secs", "0"]);
    assert_exit_code(&process, 2);
    assert!(process.stdout.is_empty());
}

#[test]
fn probe_cli_preflight_error_exits_one_with_probe_run_error() {
    let (_dir, repo) = write_repo(&[]);
    let _ = nasca::app::App::init(&repo).expect("init workspace");
    fs::write(
        repo.join("auth.probe.toml"),
        "base_url = \"http://127.0.0.1:9\"\n[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_TEST_CLI_MISSING_TOKEN}\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write auth plan");
    let output = nasca_command()
        .env_remove("NASCA_TEST_CLI_MISSING_TOKEN")
        .args([
            "probe",
            "--repo",
            repo_str(&repo),
            "--config",
            "auth.probe.toml",
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "probe_run_error");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(
        message.contains("NASCA_TEST_CLI_MISSING_TOKEN"),
        "{message}"
    );
    assert!(!message.contains("Bearer "), "{message}");

    let report = run_args(["report", "--repo", repo_str(&repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["probes"]["runs"], 1);
    assert_eq!(report_json["probes"]["finished"], 1);
}

#[test]
fn probe_json_success_mismatch_exit_zero_human_output_and_remote_refusal() {
    let (_dir, repo) = write_repo(&[]);
    seed_probe_route(&repo);
    let server = LocalProbeServer::start(|index| match index {
        0 => (200, r#"{"id":"run-ok"}"#.to_owned()),
        _ => (200, r#"{"id":"run-ok","extra":true}"#.to_owned()),
    });
    let plan = format!(
        "base_url = \"{}\"\n[[steps]]\nname = \"get-run\"\nmethod = \"GET\"\npath = \"/api/runs\"\n",
        server.base_url
    );
    fs::write(repo.join("nasca.probe.toml"), plan).expect("write plan");
    fs::write(
        repo.join("remote.probe.toml"),
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    )
    .expect("write remote plan");

    // Success: default --config nasca.probe.toml, --json structured result.
    let success = run_args(["probe", "--repo", repo_str(&repo), "--json"]);
    let success_json = parse_stdout_json(&success);
    assert_eq!(success_json["probe_run_id"], 1);
    assert_eq!(success_json["base_url"], server.base_url.as_str());
    assert_eq!(success_json["steps"].as_array().expect("steps").len(), 1);
    assert_eq!(success_json["steps"][0]["name"], "get-run");
    assert_eq!(success_json["steps"][0]["status"], 200);
    assert_eq!(success_json["confirmed"], 2);
    assert_eq!(success_json["mismatched"], 0);
    assert_eq!(success_json["updates_applied"], 2);
    assert_eq!(success_json["updates_skipped"], 0);
    assert_eq!(success_json["requeues_enqueued"], 0);

    // Mismatch run still exits 0 (structured data, not runtime error).
    let mismatch = run_args(["probe", "--repo", repo_str(&repo), "--json"]);
    let mismatch_json = parse_stdout_json(&mismatch);
    assert_eq!(mismatch_json["probe_run_id"], 2);
    assert_eq!(mismatch_json["mismatched"], 1);
    assert_eq!(mismatch_json["requeues_enqueued"], 1);
    assert_eq!(mismatch_json["updates_applied"], 2);

    // Human output is concise and names run id, counts, updates, requeues.
    let human = run_args(["probe", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    assert!(human.stderr.is_empty());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("probe run: 3"), "{stdout}");
    assert!(stdout.contains("steps: 1"), "{stdout}");
    assert!(stdout.contains("confirmed: 2"), "{stdout}");
    assert!(stdout.contains("mismatched: 1"), "{stdout}");
    assert!(stdout.contains("updates: applied=2 skipped=0"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 1"), "{stdout}");

    // Remote plan without both flags exits 1 with structured error JSON and
    // persists no probe run.
    let refused = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--config",
        "remote.probe.toml",
        "--json",
    ]);
    assert_exit_code(&refused, 1);
    assert!(refused.stdout.is_empty());
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "probe_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--allow-remote")),
        "{error}"
    );
    assert_eq!(server.hits(), 3);

    let report = run_args(["report", "--repo", repo_str(&repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["probes"]["runs"], 3);
    assert_eq!(report_json["probes"]["finished"], 3);
    assert_eq!(report_json["hygiene"]["requeue_tasks"], 1);
}

#[test]
fn parser_check_flags() {
    let cli = Cli::try_parse_from([
        "nasca",
        "check",
        "--spec",
        "custom.yaml",
        "--vimanam",
        "/opt/vimanam",
        "--json",
    ])
    .expect("parse check");
    assert!(cli.json);
    match cli.command {
        CliCommand::Check(args) => {
            assert_eq!(args.spec, Some(PathBuf::from("custom.yaml")));
            assert_eq!(args.vimanam, Some(PathBuf::from("/opt/vimanam")));
        }
        other => panic!("expected check, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "check"]).expect("check defaults");
    match defaults.command {
        CliCommand::Check(args) => {
            assert!(args.spec.is_none());
            assert!(args.vimanam.is_none());
        }
        other => panic!("expected check, got {other:?}"),
    }
}

#[cfg(unix)]
fn write_vimanam_stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
    let mut permissions = fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).expect("chmod stub");
    path
}

#[cfg(unix)]
const CHECK_STUB_SURFACE: &str = r##"{
  "schema_version": 2,
  "generator": { "name": "vimanam", "version": "2.7.0" },
  "file_sha256": "cli-stub-sha",
  "contract": {
    "format": "openapi",
    "title": "Stub",
    "version": "1.0.0",
    "entities": [
      {
        "id": "op",
        "kind": "operation",
        "name": "/api/runs",
        "parent": null,
        "services": [],
        "native": { "format": "openapi", "method": "GET", "path": "/api/runs" },
        "attributes": { "summary": null, "description": null },
        "references": []
      },
      {
        "id": "type_ghost",
        "kind": "type",
        "name": "Ghost",
        "parent": null,
        "services": [],
        "native": { "format": "openapi", "pointer": "/types/Ghost" },
        "attributes": { "type": "object" },
        "references": []
      }
    ]
  }
}"##;

#[cfg(unix)]
#[test]
fn check_cli_json_and_human_with_stub() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let stub = write_vimanam_stub(
        repo,
        "vimanam-ok",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let stub_arg = stub.to_str().expect("stub path UTF-8");
    let json_output = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        stub_arg,
        "--json",
    ]);
    let payload = parse_stdout_json(&json_output);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "2.7.0");
    assert_eq!(payload["file_sha256"], "cli-stub-sha");
    // The stub surface is foreign to this workspace: its `/api/runs`
    // operation and `Ghost` schema have no stored route/schema task, so both
    // findings are skipped rather than requeued unanswerably.
    assert_eq!(payload["requeues_enqueued"], 0);
    assert_eq!(payload["findings"].as_array().expect("findings").len(), 0);
    assert!(repo.join("openapi.yaml").is_file());

    let human = run_args(["check", "--repo", repo_str(repo), "--vimanam", stub_arg]);
    assert_exit_code(&human, 0);
    assert!(
        human.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("vimanam: 2.7.0"), "{stdout}");
    assert!(stdout.contains("status: ready"), "{stdout}");
    assert!(stdout.contains("findings: 0"), "{stdout}");
    assert!(
        !stdout.contains("missing-operation-description"),
        "{stdout}"
    );
    assert!(!stdout.contains("unused-component-schema"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 0"), "{stdout}");

    let report = run_args(["report", "--repo", repo_str(repo), "--json"]);
    let report_json = parse_stdout_json(&report);
    assert_eq!(report_json["hygiene"]["requeue_tasks"], 0);
    assert_eq!(report_json["hygiene"]["pending"], 0);
    assert_eq!(report_json["hygiene"]["hygiene_findings"], 0);
}

#[cfg(unix)]
#[test]
fn check_cli_resolves_binary_from_env_with_explicit_flag_precedence() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let env_stub = write_vimanam_stub(
        repo,
        "vimanam-env",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 9.9.9"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let output = nasca_command()
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .args(["check", "--repo", repo_str(repo), "--json"])
        .output()
        .expect("spawn nasca");
    let payload = parse_stdout_json(&output);
    assert_eq!(payload["status"]["state"], "ready");
    assert_eq!(payload["version"], "9.9.9");

    let explicit_stub = write_vimanam_stub(
        repo,
        "vimanam-explicit",
        &format!(
            r#"if [ "$1" = "--version" ]; then
  echo "vimanam 3.2.1"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  cat <<'JSON'
{CHECK_STUB_SURFACE}
JSON
  exit 0
fi
exit 2"#
        ),
    );
    let explicit_arg = explicit_stub.to_str().expect("explicit stub UTF-8");
    let override_output = nasca_command()
        .env("NASCA_VIMANAM_BIN", repo.join("missing-env-vimanam"))
        .args([
            "check",
            "--repo",
            repo_str(repo),
            "--vimanam",
            explicit_arg,
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    let override_payload = parse_stdout_json(&override_output);
    assert_eq!(override_payload["status"]["state"], "ready");
    assert_eq!(override_payload["version"], "3.2.1");
}

#[cfg(unix)]
#[test]
fn check_cli_degraded_warning_exits_zero_and_surface_failure_exits_one() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let missing = repo.join("no-such-vimanam");
    let missing_arg = missing.to_str().expect("missing path UTF-8");

    let degraded = run_args(["check", "--repo", repo_str(repo), "--vimanam", missing_arg]);
    assert_exit_code(&degraded, 0);
    let stdout = String::from_utf8_lossy(&degraded.stdout);
    assert!(stdout.contains("status: degraded"), "{stdout}");
    assert!(stdout.contains("warning:"), "{stdout}");
    assert!(stdout.contains("not found"), "{stdout}");
    assert!(stdout.contains("requeues enqueued: 0"), "{stdout}");

    let degraded_json = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        missing_arg,
        "--json",
    ]);
    let payload = parse_stdout_json(&degraded_json);
    assert_eq!(payload["status"]["state"], "degraded");
    assert!(payload["version"].is_null());
    assert!(payload["findings"].as_array().expect("findings").is_empty());
    assert_eq!(payload["requeues_enqueued"], 0);
    assert!(payload["file_sha256"].is_null());

    let failing_stub = write_vimanam_stub(
        repo,
        "vimanam-fail",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
if [ "$1" = "surface" ]; then
  echo "surface exploded" >&2
  exit 3
fi
exit 2"#,
    );
    let failing_arg = failing_stub.to_str().expect("failing stub UTF-8");
    let failure = run_args([
        "check",
        "--repo",
        repo_str(repo),
        "--vimanam",
        failing_arg,
        "--json",
    ]);
    assert_exit_code(&failure, 1);
    assert!(failure.stdout.is_empty());
    let error = parse_stderr_json(&failure);
    assert_eq!(error["error"]["code"], "check_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("surface exploded")),
        "{error}"
    );
    let human_failure = run_args(["check", "--repo", repo_str(repo), "--vimanam", failing_arg]);
    assert_exit_code(&human_failure, 1);
    let stderr = String::from_utf8_lossy(&human_failure.stderr);
    assert!(stderr.contains("nasca: check error:"), "{stderr}");
}

#[test]
fn help_avoids_blueprint_phase_jargon_and_lists_mcp_server_flags() {
    for args in [
        vec!["--help"],
        vec!["next", "--help"],
        vec!["discover", "--help"],
        vec!["mcp", "--help"],
    ] {
        let help = run_args(args.clone());
        assert_exit_code(&help, 0);
        let stdout = String::from_utf8_lossy(&help.stdout);
        assert!(
            !stdout.contains("Phase"),
            "{args:?} help leaks Phase: {stdout}"
        );
    }
    let discover = run_args(["--help"]);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("shared schema tasks"), "{stdout}");

    let mcp = run_args(["mcp", "--help"]);
    let stdout = String::from_utf8_lossy(&mcp.stdout);
    assert!(stdout.contains("--allow-remote-probes"), "{stdout}");
    assert!(stdout.contains("--vimanam-bin"), "{stdout}");
}

/// Make a command (git, or nasca, which runs git) independent of the
/// developer's machine: no system/global git config, a `HOME` and
/// `XDG_CONFIG_HOME` that do not exist, no inherited `GIT_*` variables, and
/// the [`git_ceiling`] discovery limit. Applied per command; the test process environment is never mutated.
fn hermetic_git_env<'a>(command: &'a mut Command, home: &Path) -> &'a mut Command {
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
}

#[test]
fn init_keeps_nasca_out_of_git_status() {
    let (dir, repo) = axum_repo();
    // An empty HOME for git and nasca alike (outside the repository).
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    let git_installed = hermetic_git_env(Command::new("git").arg("--version"), &home)
        .output()
        .is_ok_and(|output| output.status.success());
    if !git_installed {
        eprintln!("skipping: git is not available");
        return;
    }
    let git = |args: &[&str]| {
        hermetic_git_env(Command::new("git").arg("-C").arg(&repo).args(args), &home)
            .output()
            .expect("spawn git")
    };
    let nasca_init = || {
        hermetic_git_env(
            nasca_command().args(["init", repo_str(&repo), "--json"]),
            &home,
        )
        .output()
        .expect("spawn nasca")
    };
    assert!(git(&["init", "-q"]).status.success());
    fs::create_dir_all(repo.join(".nasca")).expect("mkdir .nasca");
    // Hermetic: nothing ignores `.nasca/` before init.
    assert!(!git(&["check-ignore", "-q", ".nasca/"]).status.success());

    let json = parse_stdout_json(&nasca_init());
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert_eq!(
        exclude
            .lines()
            .filter(|line| line.trim() == ".nasca/")
            .count(),
        1
    );
    let status = git(&["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.status.success());
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(!status.contains(".nasca"), "{status}");

    let json = parse_stdout_json(&nasca_init());
    assert_eq!(json["git_exclude"]["state"], "already_ignored", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert_eq!(
        exclude
            .lines()
            .filter(|line| line.trim() == ".nasca/")
            .count(),
        1
    );
}

/// Whether `git` is installed (hermetic). Git tests skip loudly only when it
/// is not.
fn git_installed(home: &Path) -> bool {
    let ok = hermetic_git_env(Command::new("git").arg("--version"), home)
        .output()
        .is_ok_and(|output| output.status.success());
    if !ok {
        eprintln!("skipping: git is not available");
    }
    ok
}

#[cfg(unix)]
#[test]
fn init_never_runs_git_planted_in_repository_through_relative_path_entries() {
    // `init` runs from inside the repository (which an agent can write) with
    // a PATH that has an empty and a `.` entry, as `export PATH="$UNSET:$PATH"`
    // produces. The planted `./git` must not run; the real git (found in an
    // absolute PATH directory) still does the work.
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let git_init = hermetic_git_env(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-q"]),
        &home,
    )
    .output()
    .expect("spawn git");
    assert!(git_init.status.success());
    let marker = dir.path().join("planted-git-ran");
    write_vimanam_stub(
        &repo,
        "git",
        &format!("echo \"$@\" >> '{}'\nexit 0", marker.display()),
    );
    let mut search_path = std::ffi::OsString::from(":.:");
    search_path.push(std::env::var_os("PATH").unwrap_or_default());

    let output = hermetic_git_env(
        nasca_command()
            .args(["init", ".", "--json"])
            .current_dir(&repo)
            .env("PATH", &search_path),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert!(
        !marker.exists(),
        "planted git ran: {:?}",
        fs::read_to_string(&marker)
    );
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert!(
        exclude.lines().any(|line| line.trim() == ".nasca/"),
        "{exclude}"
    );
}

#[test]
fn init_ignores_inherited_git_dir_and_index_file() {
    // Run as if from another repository's git hook: GIT_DIR and
    // GIT_INDEX_FILE point at `other`. `init` must inspect and write only the
    // repository it was given.
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let other = dir.path().join("other");
    fs::create_dir_all(&other).expect("other");
    fs::write(other.join("tracked.txt"), "tracked\n").expect("write");
    for (target, args) in [
        (&repo, &["init", "-q"][..]),
        (&other, &["init", "-q"][..]),
        (&other, &["add", "tracked.txt"][..]),
    ] {
        let output = hermetic_git_env(Command::new("git").arg("-C").arg(target).args(args), &home)
            .output()
            .expect("spawn git");
        assert!(output.status.success(), "git {args:?}");
    }
    let other_git = other.join(".git");
    let other_exclude = other_git.join("info/exclude");
    let other_index = other_git.join("index");
    let exclude_before = fs::read(&other_exclude).ok();
    let index_before = fs::read(&other_index).expect("other index");

    let output = hermetic_git_env(
        nasca_command().args(["init", repo_str(&repo), "--json"]),
        &home,
    )
    .env("GIT_DIR", &other_git)
    .env("GIT_INDEX_FILE", &other_index)
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_exclude"]["path"].as_str().map(PathBuf::from),
        Some(
            fs::canonicalize(&repo)
                .expect("canonical repo")
                .join(".git/info/exclude")
        ),
        "{json}"
    );
    let exclude = fs::read_to_string(repo.join(".git/info/exclude")).expect("exclude");
    assert!(
        exclude.lines().any(|line| line.trim() == ".nasca/"),
        "{exclude}"
    );
    assert_eq!(
        fs::read(&other_exclude).ok(),
        exclude_before,
        "the other repository's info/exclude changed"
    );
    assert_eq!(
        fs::read(&other_index).expect("other index"),
        index_before,
        "the other repository's index changed"
    );
}

#[test]
fn init_reports_git_not_found_when_no_git_is_on_an_absolute_path_entry() {
    // PATH holds only an empty absolute directory (plus relative entries,
    // which are never searched): `init` succeeds, records no commit, and
    // says git was not found instead of "not a git repository".
    let (dir, repo) = axum_repo();
    let empty_bin = dir.path().join("empty-bin");
    fs::create_dir_all(&empty_bin).expect("empty bin");
    let mut search_path = std::ffi::OsString::from(".:");
    search_path.push(&empty_bin);

    let output = nasca_command()
        .args(["init", repo_str(&repo), "--json"])
        .env("PATH", &search_path)
        .output()
        .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "git_not_found", "{json}");
    assert_eq!(json["git_commit"], "", "{json}");

    let human = nasca_command()
        .args(["init", repo_str(&repo)])
        .env("PATH", &search_path)
        .output()
        .expect("spawn nasca");
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("git exclude: (git not found"), "{stdout}");
    assert!(!stdout.contains("not a git repository"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn init_skips_non_executable_git_earlier_on_path() {
    // A `git` this user cannot execute comes first on PATH (a stale copy
    // without the execute bit). As with execvp, the search must go on to
    // the real git instead of reporting git as missing.
    use std::os::unix::fs::PermissionsExt;
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    for args in [
        &["init", "-q"][..],
        &["add", "-A"][..],
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=T",
            "commit",
            "-q",
            "-m",
            "initial",
        ][..],
    ] {
        let output = hermetic_git_env(Command::new("git").arg("-C").arg(&repo).args(args), &home)
            .output()
            .expect("spawn git");
        assert!(output.status.success(), "git {args:?}");
    }
    let stale_bin = dir.path().join("stale-bin");
    fs::create_dir_all(&stale_bin).expect("stale bin");
    let stale_git = stale_bin.join("git");
    fs::write(&stale_git, "#!/bin/sh\nexit 1\n").expect("write stale git");
    fs::set_permissions(&stale_git, fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut search_path = stale_bin.into_os_string();
    search_path.push(":");
    search_path.push(std::env::var_os("PATH").unwrap_or_default());

    let output = hermetic_git_env(
        nasca_command()
            .args(["init", repo_str(&repo), "--json"])
            .env("PATH", &search_path),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_commit"].as_str().map(str::len),
        Some(40),
        "{json}"
    );
}

#[test]
fn init_respects_user_git_ceiling_directories() {
    // GIT_CEILING_DIRECTORIES is a user safety setting: Nasca clears
    // GIT_DIR-style variables but keeps it, so a root below the ceiling is
    // not treated as part of the repository above it and that repository's
    // info/exclude is left alone.
    let (dir, _repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    let outer = dir.path().join("outer");
    let inner = outer.join("projects").join("svc");
    fs::create_dir_all(&inner).expect("inner");
    let output = hermetic_git_env(
        Command::new("git")
            .arg("-C")
            .arg(&outer)
            .args(["init", "-q"]),
        &home,
    )
    .output()
    .expect("spawn git");
    assert!(output.status.success());
    let outer_exclude = outer.join(".git/info/exclude");
    let before = fs::read(&outer_exclude).ok();

    let ceiling = fs::canonicalize(outer.join("projects")).expect("canonical ceiling");
    let output = hermetic_git_env(
        nasca_command().args(["init", inner.to_str().expect("utf8"), "--json"]),
        &home,
    )
    .env("GIT_CEILING_DIRECTORIES", &ceiling)
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "not_git_repo", "{json}");
    assert_eq!(fs::read(&outer_exclude).ok(), before);

    // Control: without that ceiling the enclosing repository is found and
    // its exclude file (outside the root) is the one reported and written.
    let output = hermetic_git_env(
        nasca_command().args(["init", inner.to_str().expect("utf8"), "--json"]),
        &home,
    )
    .output()
    .expect("spawn nasca");
    let json = parse_stdout_json(&output);
    assert_eq!(json["git_exclude"]["state"], "added", "{json}");
    assert_eq!(
        json["git_exclude"]["path"].as_str().map(PathBuf::from),
        Some(
            fs::canonicalize(outer.join(".git/info"))
                .expect("canonical info")
                .join("exclude")
        ),
        "{json}"
    );
}

// ---------------------------------------------------------------------------
// `nasca doctor` (issue #113)
// ---------------------------------------------------------------------------

fn doctor_check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks array: {report}"))
        .iter()
        .find(|check| check["id"] == id)
        .unwrap_or_else(|| panic!("missing doctor check {id}: {report}"))
}

fn doctor_json(repo: &Path) -> Value {
    let output = run_args(["doctor", "--repo", repo_str(repo), "--json"]);
    assert_exit_code(&output, 0);
    parse_stdout_json(&output)
}

fn git_in(home: &Path, repo: &Path, args: &[&str]) -> Output {
    hermetic_git_env(Command::new("git").arg("-C").arg(repo).args(args), home)
        .output()
        .expect("spawn git")
}

fn commit_all(repo: &Path, home: &Path, message: &str) {
    let add = git_in(home, repo, &["add", "-A"]);
    assert!(
        add.status.success(),
        "git add: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let commit = git_in(
        home,
        repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            message,
        ],
    );
    assert!(
        commit.status.success(),
        "git commit: {}",
        String::from_utf8_lossy(&commit.stderr)
    );
}

fn init_git_repo(repo: &Path, home: &Path) {
    let init = git_in(home, repo, &["init", "-q"]);
    assert!(
        init.status.success(),
        "git init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    commit_all(repo, home, "initial");
}

#[test]
fn parser_doctor_flags() {
    let cli = Cli::try_parse_from(["nasca", "doctor", "--vimanam", "/opt/vimanam", "--json"])
        .expect("parse doctor");
    assert!(cli.json);
    match cli.command {
        CliCommand::Doctor(args) => {
            assert_eq!(args.vimanam, Some(PathBuf::from("/opt/vimanam")));
        }
        other => panic!("expected doctor, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "doctor"]).expect("doctor defaults");
    match defaults.command {
        CliCommand::Doctor(args) => assert!(args.vimanam.is_none()),
        other => panic!("expected doctor, got {other:?}"),
    }
}

#[test]
fn doctor_uninitialized_workspace_warns_without_creating_it() {
    let (_dir, repo) = axum_repo();
    let report = doctor_json(&repo);
    assert_eq!(
        doctor_check(&report, "workspace.database")["status"],
        "warn"
    );
    assert_eq!(doctor_check(&report, "adapters.detected")["status"], "ok");
    assert_eq!(report["summary"]["fail"], 0);
    assert_eq!(report["workspace"]["exists"], false);
    assert_eq!(
        report["workspace"]["supported_schema_version"],
        nasca::io::store::SCHEMA_VERSION
    );
    assert!(
        !repo.join(".nasca/state.db").exists(),
        "doctor must not initialize"
    );

    let checks = report["checks"].as_array().expect("checks");
    for check in checks {
        assert!(check["id"].is_string(), "{check}");
        assert!(
            ["ok", "warn", "fail"].contains(&check["status"].as_str().expect("status")),
            "{check}"
        );
        assert!(check["message"].is_string(), "{check}");
    }
    let summary = &report["summary"];
    assert_eq!(
        summary["ok"].as_u64().expect("ok")
            + summary["warn"].as_u64().expect("warn")
            + summary["fail"].as_u64().expect("fail"),
        checks.len() as u64
    );
}

#[test]
fn doctor_missing_repository_path_fails_with_null_workspace() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist");
    let output = run_args([
        "doctor",
        "--repo",
        missing.to_str().expect("UTF-8 path"),
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor json");
    assert_eq!(doctor_check(&report, "repository.path")["status"], "fail");
    assert!(
        report.get("workspace").is_some(),
        "workspace key is always present"
    );
    assert!(report["workspace"].is_null(), "{report}");
}

#[test]
fn doctor_human_output_shows_statuses_and_hints() {
    let (_dir, repo) = axum_repo();
    let output = run_args(["doctor", "--repo", repo_str(&repo)]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("[warn] workspace.database"), "{stdout}");
    assert!(stdout.contains("hint: run `nasca init`"), "{stdout}");
    assert!(stdout.contains("summary:"), "{stdout}");
}

#[test]
fn doctor_non_git_directory_warns() {
    let (_dir, repo) = axum_repo();
    let report = doctor_json(&repo);
    let git = doctor_check(&report, "git.repository");
    assert_eq!(git["status"], "warn", "{git}");
    assert!(
        git["message"]
            .as_str()
            .expect("message")
            .contains("not a git repository"),
        "{git}"
    );
    assert_eq!(report["summary"]["fail"], 0);
}

#[test]
fn doctor_unsupported_framework_is_reported() {
    let (_dir, repo) = write_repo(&[
        ("requirements.txt", "flask==3.0\n"),
        ("app.py", "from flask import Flask\napp = Flask(__name__)\n"),
    ]);
    let report = doctor_json(&repo);
    assert_eq!(doctor_check(&report, "adapters.detected")["status"], "warn");
    let unsupported = doctor_check(&report, "adapters.unsupported");
    assert_eq!(unsupported["status"], "warn", "{unsupported}");
    assert!(
        unsupported["message"]
            .as_str()
            .expect("message")
            .contains("Flask (Python)"),
        "{unsupported}"
    );
    assert_eq!(report["summary"]["fail"], 0);
}

#[test]
fn doctor_pending_migration_warns_and_does_not_migrate() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let db = repo.join(".nasca/state.db");
    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        conn.pragma_update(None, "user_version", 4)
            .expect("set user_version");
    }
    let report = doctor_json(&repo);
    let schema = doctor_check(&report, "workspace.schema");
    assert_eq!(schema["status"], "warn", "{schema}");
    assert!(
        schema["message"]
            .as_str()
            .expect("message")
            .contains("migration"),
        "{schema}"
    );
    let conn = rusqlite::Connection::open(&db).expect("reopen db");
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 4, "doctor must not migrate the workspace");
}

#[test]
fn doctor_newer_schema_is_a_hard_failure_with_exit_one() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    {
        let conn = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("open db");
        conn.pragma_update(None, "user_version", 99)
            .expect("set user_version");
    }
    let output = run_args(["doctor", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&output, 1);
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor json");
    assert_eq!(doctor_check(&report, "workspace.schema")["status"], "fail");
    assert!(report["summary"]["fail"].as_u64().expect("fail") >= 1);
}

#[test]
fn doctor_missing_vimanam_is_warning_not_failure() {
    let (_dir, repo) = axum_repo();
    let missing = repo.join("no-such-vimanam");
    let output = run_args([
        "doctor",
        "--repo",
        repo_str(&repo),
        "--vimanam",
        missing.to_str().expect("UTF-8 path"),
        "--json",
    ]);
    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    let vimanam = doctor_check(&report, "vimanam.binary");
    assert_eq!(vimanam["status"], "warn", "{vimanam}");
    assert_eq!(report["summary"]["fail"], 0);
}

#[cfg(unix)]
#[test]
fn doctor_vimanam_flag_overrides_env_selection() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let env_stub = write_vimanam_stub(
        repo,
        "vimanam-env",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.2.3"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let flag_stub = write_vimanam_stub(
        repo,
        "vimanam-flag",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 9.9.9"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(repo), "--json"])
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .output()
        .expect("run doctor with env");
    let report = parse_stdout_json(&output);
    assert!(
        doctor_check(&report, "vimanam.binary")["message"]
            .as_str()
            .expect("message")
            .contains("vimanam 1.2.3"),
        "{report}"
    );
    // The MCP snippet pins the binary doctor actually selected (from the env).
    assert!(
        doctor_check(&report, "mcp.config")["message"]
            .as_str()
            .expect("message")
            .contains(env_stub.to_str().expect("UTF-8 stub")),
        "{report}"
    );

    let output = nasca_command()
        .args([
            "doctor",
            "--repo",
            repo_str(repo),
            "--vimanam",
            flag_stub.to_str().expect("UTF-8 stub"),
            "--json",
        ])
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .output()
        .expect("run doctor with flag");
    let report = parse_stdout_json(&output);
    assert!(
        doctor_check(&report, "vimanam.binary")["message"]
            .as_str()
            .expect("message")
            .contains("vimanam 9.9.9"),
        "{report}"
    );
    assert!(
        doctor_check(&report, "mcp.config")["message"]
            .as_str()
            .expect("message")
            .contains(flag_stub.to_str().expect("UTF-8 stub")),
        "{report}"
    );
}

#[test]
fn doctor_probe_plan_reports_missing_env_names_but_never_values() {
    let (_dir, repo) = axum_repo();
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "http://127.0.0.1:8080"

[auth]
header = "Authorization"
value = "Bearer ${NASCA_DOCTOR_MISSING_TOKEN}"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env_remove("NASCA_DOCTOR_MISSING_TOKEN")
        .output()
        .expect("run doctor");
    let report = parse_stdout_json(&output);
    assert_eq!(doctor_check(&report, "probe.plan")["status"], "ok");
    let auth = doctor_check(&report, "probe.auth_env");
    assert_eq!(auth["status"], "warn", "{auth}");
    assert!(
        auth["message"]
            .as_str()
            .expect("message")
            .contains("NASCA_DOCTOR_MISSING_TOKEN"),
        "{auth}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Bearer "),
        "auth template leaked: {stdout}"
    );
}

#[test]
fn doctor_probe_plan_remote_base_url_warns() {
    let (_dir, repo) = axum_repo();
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "https://api.example.com"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    let report = doctor_json(&repo);
    let plan = doctor_check(&report, "probe.plan");
    assert_eq!(plan["status"], "warn", "{plan}");
    assert!(
        plan["message"]
            .as_str()
            .expect("message")
            .contains("not localhost"),
        "{plan}"
    );
}

#[test]
fn doctor_foreign_assembled_spec_warns() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    fs::write(repo.join("openapi.yaml"), "openapi: 3.1.0\n").expect("write foreign spec");
    let report = doctor_json(&repo);
    let spec = doctor_check(&report, "spec.openapi");
    assert_eq!(spec["status"], "warn", "{spec}");
    assert!(
        spec["message"]
            .as_str()
            .expect("message")
            .contains("no recorded"),
        "{spec}"
    );
    assert_eq!(doctor_check(&report, "spec.evidence")["status"], "warn");
}

#[test]
fn help_lists_doctor_and_its_flags() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("doctor"));
    let doctor_help = run_args(["doctor", "--help"]);
    assert_exit_code(&doctor_help, 0);
    let stdout = String::from_utf8_lossy(&doctor_help.stdout);
    assert!(stdout.contains("--vimanam"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_status_neutralizes_repo_clean_filters_and_keeps_the_index() {
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    init_git_repo(&repo, &home);
    fs::write(repo.join(".gitattributes"), "marker.txt filter=evil\n").expect("write attrs");
    fs::write(repo.join("marker.txt"), "one\n").expect("write marker");
    commit_all(&repo, &home, "marker");
    let executed = dir.path().join("filter-executed");
    let clean = format!("touch {}", executed.display());
    let config = git_in(&home, &repo, &["config", "filter.evil.clean", &clean]);
    assert!(config.status.success());
    // Make the file stat-dirty so a plain `git status` would run the filter.
    fs::write(repo.join("marker.txt"), "two\n").expect("modify marker");
    let index = repo.join(".git/index");
    let index_before = fs::read(&index).expect("read index");
    let mtime_before = fs::metadata(&index)
        .expect("index metadata")
        .modified()
        .expect("index mtime");

    let output = hermetic_git_env(
        nasca_command().args(["doctor", "--repo", repo_str(&repo), "--json"]),
        &home,
    )
    .output()
    .expect("run doctor");
    assert_exit_code(&output, 0);
    assert!(!executed.exists(), "repository clean filter was executed");
    assert_eq!(
        fs::read(&index).expect("read index"),
        index_before,
        ".git/index was rewritten"
    );
    assert_eq!(
        fs::metadata(&index)
            .expect("index metadata")
            .modified()
            .expect("index mtime"),
        mtime_before,
        ".git/index mtime changed"
    );
    let report = parse_stdout_json(&output);
    assert_eq!(doctor_check(&report, "git.worktree")["status"], "warn");
}

#[cfg(unix)]
#[test]
fn doctor_warns_when_git_status_fails() {
    let (_dir, repo) = axum_repo();
    let home = _dir.path().join("home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        eprintln!("skipping: git not installed");
        return;
    }
    init_git_repo(&repo, &home);
    fs::write(repo.join(".git/index"), b"garbage index bytes").expect("corrupt index");
    let output = run_args(["doctor", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&output, 0);
    let json = parse_stdout_json(&output);
    let worktree = json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["id"] == "git.worktree")
        .expect("git.worktree");
    assert_eq!(worktree["status"], "warn", "{worktree}");
    assert!(
        worktree["message"]
            .as_str()
            .is_some_and(|message| message.contains("cannot determine")),
        "{worktree}"
    );
    assert!(worktree["hint"].is_string(), "{worktree}");
}

#[cfg(unix)]
#[test]
fn doctor_inspection_copy_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, repo) = axum_repo();
    run_args(["init", repo_str(&repo), "--json"]);
    let db = repo.join(".nasca/state.db");
    let mode_before = fs::metadata(&db).expect("db metadata").permissions().mode() & 0o777;
    // A private TMPDIR keeps the inspection-copy scan isolated from other
    // doctor tests that create and destroy `nasca-doctor-*` entries.
    let tmp = dir.path().join("doctor-tmp");
    fs::create_dir_all(&tmp).expect("tmp dir");
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env("TMPDIR", &tmp)
        .output()
        .expect("run doctor");
    assert_exit_code(&output, 0);
    // No inspection copies remain after the run.
    let leftovers: Vec<_> = fs::read_dir(&tmp)
        .expect("tmp dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // The workspace database keeps the permissions `init` gave it: doctor
    // neither loosens nor tightens them (the expected mode is umask-dependent,
    // so compare against the pre-run mode rather than a fixed 0o644).
    let mode_after = fs::metadata(&db).expect("db metadata").permissions().mode() & 0o777;
    assert_eq!(mode_after, mode_before, "{mode_after:o} != {mode_before:o}");
}

#[test]
fn doctor_inspects_a_read_only_workspace_without_touching_it() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let nasca_dir = repo.join(".nasca");
    let db = nasca_dir.join("state.db");
    // The init process has exited, so no side files should be open.
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", db.display()));
    }
    let db_before = fs::read(&db).expect("read state.db");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).expect("chmod db");
    fs::set_permissions(&nasca_dir, fs::Permissions::from_mode(0o555)).expect("chmod dir");
    let tmp = dir.path().join("doctor-tmp");
    fs::create_dir_all(&tmp).expect("tmp dir");

    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env("TMPDIR", &tmp)
        .output()
        .expect("run doctor");
    // Restore permissions before asserting so a panic cannot break cleanup.
    fs::set_permissions(&nasca_dir, fs::Permissions::from_mode(0o755)).expect("chmod dir back");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).expect("chmod db back");

    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    assert_eq!(
        doctor_check(&report, "workspace.database")["status"],
        "ok",
        "{report}"
    );
    assert_eq!(
        fs::read(&db).expect("read state.db after"),
        db_before,
        "doctor wrote the workspace database"
    );
    for suffix in ["-wal", "-shm"] {
        assert!(
            !PathBuf::from(format!("{}{suffix}", db.display())).exists(),
            "doctor left a {suffix} file in the workspace"
        );
    }
    let leftovers: Vec<_> = fs::read_dir(&tmp)
        .expect("tmp dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(
        leftovers.is_empty(),
        "inspection copies left behind: {leftovers:?}"
    );
}

#[cfg(unix)]
#[test]
fn doctor_healthy_workspace_reports_no_warnings_or_failures() {
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    init_git_repo(&repo, &home);
    let run = |args: &[&str]| {
        hermetic_git_env(nasca_command().args(args), &home)
            .output()
            .expect("spawn nasca")
    };
    let repo_arg = repo_str(&repo).to_owned();
    for args in [
        vec!["init", repo_arg.as_str(), "--json"],
        vec!["discover", "--repo", repo_arg.as_str(), "--json"],
        vec!["assemble", "--repo", repo_arg.as_str(), "--json"],
    ] {
        let output = run(&args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "http://127.0.0.1:8080"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    commit_all(&repo, &home, "assembled outputs");
    let repin = run(&["init", repo_arg.as_str(), "--repin", "--json"]);
    assert!(
        repin.status.success(),
        "{}",
        String::from_utf8_lossy(&repin.stderr)
    );

    let stub_dir = tempdir().expect("stub dir");
    let stub = write_vimanam_stub(
        stub_dir.path(),
        "vimanam-ok",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let output = run(&[
        "doctor",
        "--repo",
        repo_arg.as_str(),
        "--vimanam",
        stub.to_str().expect("UTF-8 stub"),
        "--json",
    ]);
    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    assert_eq!(report["summary"]["warn"], 0, "{report}");
    assert_eq!(report["summary"]["fail"], 0, "{report}");
    for id in [
        "git.repository",
        "git.worktree",
        "git.exclude",
        "workspace.database",
        "workspace.schema",
        "workspace.meta",
        "workspace.pin",
        "workspace.tasks",
        "adapters.detected",
        "adapters.unsupported",
        "vimanam.binary",
        "probe.plan",
        "spec.openapi",
        "spec.evidence",
        "mcp.config",
    ] {
        assert_eq!(doctor_check(&report, id)["status"], "ok", "{id}: {report}");
    }
}
