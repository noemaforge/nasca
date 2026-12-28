//! End-to-end tests for issue #88: `nasca probe --plan-from-spec`.

use crate::harness::{nasca_command, parse_stderr_json, parse_stdout_json, repo_str, write_repo};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use clap::Parser;
use clap::error::ErrorKind;
use nasca::app::App;
use nasca::cli::{Cli, Command as CliCommand};
use serde_json::{Value, json};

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
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    nasca_command().args(args).output().expect("spawn nasca")
}

fn assert_exit_code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "status {:?}; stdout: {}; stderr: {}",
        output.status,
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
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    matches[0].clone()
}

fn citation(source: &str, file: &str, needle: &str) -> Value {
    let (line, snippet) = find_line(source, needle);
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

fn seed_workspace(repo: &Path) {
    let mut app = App::init(repo).expect("init");
    app.discover(&[]).expect("discover");

    let schema_batch = app
        .next(Some(nasca::io::store::TaskKind::Schema), 10)
        .expect("claim schema");
    let schema_fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation(AXUM_SOURCE, "src/server.rs", "pub struct RunSummary {"),
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": citation(AXUM_SOURCE, "src/server.rs", "pub id: String,"),
            },
            "seed": {
                "schema_type": "integer",
                "required": true,
                "citation": citation(AXUM_SOURCE, "src/server.rs", "pub seed: u64,"),
            },
        },
    });
    let submitted = app
        .submit(
            &schema_batch.claim_id,
            &serde_json::to_string(&schema_fragment).expect("schema json"),
        )
        .expect("submit schema");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");

    let route_batch = app
        .next(Some(nasca::io::store::TaskKind::Route), 10)
        .expect("claim route");
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\""),
        "handler_citation": citation(AXUM_SOURCE, "src/server.rs", "async fn get_runs()"),
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(AXUM_SOURCE, "src/server.rs", "Json(summary)"),
            },
        },
    });
    let submitted = app
        .submit(
            &route_batch.claim_id,
            &serde_json::to_string(&route_fragment).expect("route json"),
        )
        .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
}

#[test]
fn parser_probe_plan_from_spec_flags_and_conflicts() {
    let cli = Cli::try_parse_from([
        "nasca",
        "probe",
        "--plan-from-spec",
        "--out",
        "custom.probe.toml",
        "--force",
    ])
    .expect("parse plan-from-spec");
    match cli.command {
        CliCommand::Probe(args) => {
            assert!(args.plan_from_spec);
            assert_eq!(args.out, Some(PathBuf::from("custom.probe.toml")));
            assert!(args.force);
            assert_eq!(
                args.config,
                PathBuf::from(nasca::cli::commands::DEFAULT_PROBE_CONFIG)
            );
        }
        other => panic!("expected probe, got {other:?}"),
    }

    let defaults = Cli::try_parse_from(["nasca", "probe"]).expect("probe defaults");
    match defaults.command {
        CliCommand::Probe(args) => {
            assert!(!args.plan_from_spec);
            assert!(args.out.is_none());
            assert!(!args.force);
            assert_eq!(args.config, PathBuf::from("nasca.probe.toml"));
        }
        other => panic!("expected probe, got {other:?}"),
    }

    for args in [
        vec!["nasca", "probe", "--plan-from-spec", "--config", "x.toml"],
        vec!["nasca", "probe", "--plan-from-spec", "--allow-remote"],
        vec!["nasca", "probe", "--plan-from-spec", "--confirm-remote"],
        vec![
            "nasca",
            "probe",
            "--plan-from-spec",
            "--check-unauthenticated",
        ],
        vec!["nasca", "probe", "--plan-from-spec", "--timeout-secs", "3"],
    ] {
        let err = Cli::try_parse_from(&args).expect_err("conflicting arguments");
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{args:?}");
    }
    for args in [
        vec!["nasca", "probe", "--out", "x.toml"],
        vec!["nasca", "probe", "--force"],
    ] {
        let err = Cli::try_parse_from(&args).expect_err("requires plan-from-spec");
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument, "{args:?}");
    }
}

#[test]
fn cli_probe_plan_from_spec_writes_no_overwrite_force_and_errors() {
    let (_dir, repo) = axum_repo();
    seed_workspace(&repo);

    // No --config is required in plan-from-spec mode.
    let first = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--json",
    ]);
    let payload = parse_stdout_json(&first);
    let plan_path = repo.join("nasca.probe.toml");
    assert_eq!(payload["path"], plan_path.to_string_lossy().as_ref());
    assert_eq!(payload["base_url"], "http://127.0.0.1:8080");
    assert_eq!(payload["steps"], 1);
    assert_eq!(payload["ready_steps"], 1);
    assert_eq!(payload["commented_steps"], 0);
    assert_eq!(payload["auth_configured"], false);
    assert_eq!(payload["overwritten"], false);
    let toml = payload["toml"].as_str().expect("toml");
    assert!(toml.contains("base_url = \"http://127.0.0.1:8080\""));
    assert!(toml.contains("name = \"get-api-runs\""));
    assert!(toml.contains("path = \"/api/runs\""));
    assert!(toml.contains("expect_status = [200]"));
    assert!(toml.contains("save = { run_id = \"$.id\" }"));
    assert_eq!(fs::read_to_string(&plan_path).expect("plan file"), toml);

    // Existing file is not overwritten without --force.
    let refused = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--json",
    ]);
    assert_exit_code(&refused, 1);
    assert!(refused.stdout.is_empty());
    let error = parse_stderr_json(&refused);
    assert_eq!(error["error"]["code"], "output_exists");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--force")),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(&plan_path).expect("unchanged plan"),
        toml
    );

    // --force overwrites deterministically.
    let forced = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--force",
        "--json",
    ]);
    let forced_payload = parse_stdout_json(&forced);
    assert_eq!(forced_payload["overwritten"], true);
    assert_eq!(forced_payload["toml"], payload["toml"]);
    assert_eq!(fs::read_to_string(&plan_path).expect("plan"), toml);

    // Custom --out path and human output.
    let custom = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--out",
        "sub/custom.probe.toml",
    ]);
    assert_exit_code(&custom, 0);
    let stdout = String::from_utf8_lossy(&custom.stdout);
    assert!(stdout.contains("probe plan:"), "{stdout}");
    assert!(
        stdout.contains("steps: 1 (ready: 1, commented: 0)"),
        "{stdout}"
    );
    assert!(stdout.contains("auth: no"), "{stdout}");
    assert!(repo.join("sub/custom.probe.toml").is_file());

    // Existing directory as --out is an I/O error even with --force.
    fs::create_dir(repo.join("plan-dir")).expect("create directory");
    let dir_error = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--out",
        "plan-dir",
        "--force",
        "--json",
    ]);
    assert_exit_code(&dir_error, 1);
    assert_eq!(parse_stderr_json(&dir_error)["error"]["code"], "io_error");
}

#[test]
fn cli_probe_plan_from_spec_empty_workspace_is_probe_error() {
    let (_dir, repo) = axum_repo();
    let _ = App::init(&repo).expect("init workspace");
    let output = run_args([
        "probe",
        "--repo",
        repo_str(&repo),
        "--plan-from-spec",
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "probe_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no verified fragments")),
        "{error}"
    );
    assert!(!repo.join("nasca.probe.toml").exists());
}
