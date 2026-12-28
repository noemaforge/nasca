//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

pub(super) use crate::harness::{
    git_ceiling, nasca_command, parse_stderr_json, parse_stdout_json, repo_str, write_repo,
};

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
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

pub(super) async fn get_runs() -> Json<RunSummary> {
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Json(summary)
}
"#;

pub(super) const AXUM_ROUTE_ONLY_SOURCE: &str = r#"use axum::{Router, routing::get};

pub fn build() -> Router {
    Router::new().route("/api/ping", get(ping))
}

pub(super) async fn ping() -> &'static str {
    "pong"
}
"#;

pub(super) fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

pub(super) fn git_head(repo: &Path) -> String {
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

pub(super) fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    nasca_command().args(args).output().expect("spawn nasca")
}

pub(super) fn run_args_with_stdin(args: &[&str], stdin: &str) -> Output {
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

pub(super) fn assert_exit_code(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "unexpected exit code; stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn find_line(source: &str, needle: &str) -> (u32, String) {
    let matches: Vec<(u32, String)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line.to_owned()))
        .collect();
    assert_eq!(matches.len(), 1, "expected one fixture line for {needle:?}");
    matches[0].clone()
}

pub(super) fn citation_json(source: &str, file: &str, needle: &str) -> Value {
    let (line, snippet) = find_line(source, needle);
    serde_json::json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

pub(super) fn minimal_schema_fragment(source: &str) -> Value {
    serde_json::json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation_json(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {},
    })
}

pub(super) fn init_and_discover(repo: &Path) -> Value {
    let init = run_args(["init", repo_str(repo), "--json"]);
    parse_stdout_json(&init);
    let discover = run_args(["discover", "--repo", repo_str(repo), "--json"]);
    parse_stdout_json(&discover)
}
