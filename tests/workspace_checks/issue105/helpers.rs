//! End-to-end tests for issue #105: `nasca refresh` incrementally reconciles
//! the workspace with source changes since a git ref.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, TaskPayload};
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{BIN, git, git_available, nasca, nasca_json, repo_str};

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
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

pub(super) async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { id: "run".to_owned() })
}
"#;

pub(super) fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Set up a git repo with an axum fixture, initialize the workspace (pinning
/// the first commit), and run discovery.
pub(super) fn init_repo(source: &str) -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), source).expect("write source");
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], sha);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    (dir, repo, sha)
}

pub(super) fn refresh(repo: &Path, extra: &[&str]) -> Value {
    let mut args = vec!["refresh", "--repo", repo_str(repo), "--json"];
    args.extend_from_slice(extra);
    nasca_json(&args)
}

pub(super) fn task_ids(repo: &Path, kind: TaskKind) -> Vec<String> {
    let app = App::open(repo).expect("open");
    app.store()
        .expect("store")
        .list_tasks(Some(kind), None)
        .expect("list")
        .into_iter()
        .map(|task| task.id)
        .collect()
}

pub(super) fn pinned(repo: &Path) -> String {
    let app = App::open(repo).expect("open");
    app.store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .map(|meta| meta.git_commit)
        .unwrap_or_default()
}

pub(super) fn strings(value: &Value, field: &str) -> Vec<String> {
    value[field]
        .as_array()
        .unwrap_or_else(|| panic!("missing array field {field}: {value}"))
        .iter()
        .map(|item| item.as_str().expect("string item").to_owned())
        .collect()
}

pub(super) fn find_citation(source: &str, file: &str, needle: &str) -> Value {
    let matches: Vec<(u32, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line))
        .collect();
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    let (line, snippet) = matches[0];
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

pub(super) fn submit_fragment(repo: &Path, claim_id: &str, fragment: &Value) -> Value {
    let output = submit_fragment_output(repo, claim_id, fragment);
    assert!(
        output.status.success(),
        "submit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("submit json")
}

pub(super) fn submit_fragment_output(repo: &Path, claim_id: &str, fragment: &Value) -> Output {
    use std::io::Write;
    use std::process::Stdio;

    let text = serde_json::to_string(fragment).expect("serialize fragment");
    let mut child = Command::new(BIN)
        .args([
            "submit",
            "-",
            "--repo",
            repo_str(repo),
            "--claim-id",
            claim_id,
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn submit");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(text.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait submit")
}

pub(super) fn claim(repo: &Path, kind: &str) -> String {
    let batch = nasca_json(&["next", "--repo", repo_str(repo), "--kind", kind, "--json"]);
    batch["claim_id"].as_str().expect("claim id").to_owned()
}

pub(super) fn claim_batch(repo: &Path, kind: &str, batch: usize) -> String {
    let response = nasca_json(&[
        "next",
        "--repo",
        repo_str(repo),
        "--kind",
        kind,
        "--batch",
        &batch.to_string(),
        "--json",
    ]);
    response["claim_id"].as_str().expect("claim id").to_owned()
}

/// Build a verified route fragment for the fixture (`GET <path>`).
pub(super) fn route_fragment(
    source: &str,
    path: &str,
    handler: &str,
    response_needle: &str,
) -> Value {
    let operation = format!(".route(\"{path}\", get({handler}))");
    let handler_decl = format!("async fn {handler}()");
    json!({
        "kind": "route",
        "task_id": format!("route:GET {path}"),
        "method": "GET",
        "path": path,
        "transport": "http",
        "operation_citation": find_citation(source, "src/server.rs", &operation),
        "handler_citation": find_citation(source, "src/server.rs", &handler_decl),
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": find_citation(source, "src/server.rs", response_needle),
            }
        }
    })
}

/// Submit and verify a route fragment for the fixture (`GET <path>`).
pub(super) fn submit_route(
    repo: &Path,
    source: &str,
    path: &str,
    handler: &str,
    response_needle: &str,
) -> Value {
    let claim_id = claim(repo, "route");
    let submitted = submit_fragment(
        repo,
        &claim_id,
        &route_fragment(source, path, handler, response_needle),
    );
    assert_eq!(submitted["task_id"], format!("route:GET {path}"));
    submitted
}

pub(super) fn requeue_reason(repo: &Path, requeue_id: &str) -> String {
    let app = App::open(repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task(requeue_id)
        .expect("get")
        .unwrap_or_else(|| panic!("missing requeue {requeue_id}"));
    match TaskPayload::from_json(task.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Requeue(payload) => payload.reason,
        other => panic!("expected requeue payload, got {other:?}"),
    }
}
/// Submit and verify the fixture's `RunSummary` schema.
pub(super) fn submit_schema(repo: &Path, source: &str) -> Value {
    let claim_id = claim(repo, "schema");
    let fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": find_citation(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": find_citation(source, "src/server.rs", "pub id: String,"),
            }
        }
    });
    submit_fragment(repo, &claim_id, &fragment)
}
