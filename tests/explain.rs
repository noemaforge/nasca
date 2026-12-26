//! End-to-end tests for issue #109: `nasca explain` and `nasca_explain`.
//!
//! One temporary axum workspace is seeded through the real `App` flow
//! (`init` -> `discover` -> claim -> `submit` with both kept and dropped
//! elements), then probe-run observed evidence and a hygiene requeue are
//! written with store helpers. The same workspace is explained through the
//! library, the CLI (JSON and human output), and the stdio MCP tool.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nasca::app::{App, FragmentEvidence, RequeuePayload, TaskPayload};
use nasca::explain::{ExplainQuery, Explanation, VERIFICATION_UNKNOWN};
use nasca::io::probe_runner::{ProbeRunSummary, StepSummary};
use nasca::io::store::{ProbeRun, Task, TaskKind, TaskStatus};
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const AXUM_SOURCE: &str = r#"use axum::{http::StatusCode, routing::get, Json, Router};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new().route("/api/runs", get(get_runs))
}

async fn get_runs() -> Result<Json<RunSummary>, StatusCode> {
    if false {
        return Err(StatusCode::BAD_REQUEST);
    }
    if false {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Ok(Json(summary))
}
"#;

const TWO_ROUTE_SOURCE: &str = r#"use axum::{routing::get, Json, Router};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
        .route("/api/ping", get(ping))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { id: "run".to_owned() })
}

async fn ping() -> &'static str {
    "pong"
}
"#;

fn write_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo_with(AXUM_SOURCE)
}

fn write_repo_with(source: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("create src");
    fs::write(root.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(root.join("src/server.rs"), source).expect("write source");
    isolate_from_enclosing_repo(&root);
    (dir, root)
}

/// Pin the fixture as its own git repository (unborn `HEAD`).
///
/// Tests run under `$TMPDIR`, which may itself sit inside a git work tree (for
/// example when `TMPDIR` is set inside the project being tested). Without this,
/// the in-process `App::init` discovers the enclosing repository and records its
/// commit, so `explain` reports a fresh verification instead of `unknown`.
/// A failed `git init` (git unavailable) is ignored: the fixture then behaves
/// as before.
fn isolate_from_enclosing_repo(root: &Path) {
    let _ = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["init", "-q"])
        .status();
}

fn two_route_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo_with(TWO_ROUTE_SOURCE)
}

fn find_line(needle: &str) -> (u32, String) {
    let matches: Vec<(u32, String)> = AXUM_SOURCE
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line.to_owned()))
        .collect();
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    matches[0].clone()
}

fn citation(needle: &str) -> Value {
    let (line, snippet) = find_line(needle);
    json!({
        "file": "src/server.rs",
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

fn stored_citation(needle: &str) -> nasca::core::fragment::Citation {
    let (line, snippet) = find_line(needle);
    nasca::core::fragment::Citation {
        file: "src/server.rs".to_owned(),
        start_line: line,
        end_line: line,
        snippet,
    }
}

/// Seed the workspace and return it with the probe run id.
fn seeded_workspace() -> (tempfile::TempDir, PathBuf, i64) {
    let (dir, repo) = write_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");

    // Schema task: one kept property, one dropped property, and one kept
    // property whose drafted type disagrees with the adapter metadata.
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    let schema_claim = batch.claim_id.clone();
    let schema_fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation("pub struct RunSummary {"),
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": citation("pub id: String,"),
            },
            "seed": {
                "schema_type": "string",
                "required": true,
                "citation": citation("pub seed: u64,"),
            },
        },
    });
    let schema_result = app
        .submit(&schema_claim, &schema_fragment.to_string())
        .expect("submit schema");
    assert_eq!(schema_result.kept, 3, "schema kept: {schema_result:?}");
    assert_eq!(schema_result.dropped, 0, "schema drops: {schema_result:?}");

    // Route task: a cited operation, a 200 response referencing the schema, a
    // cited 400 response, and a dropped property under it.
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let route_claim = batch.claim_id.clone();
    let route_fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation(".route(\"/api/runs\", get(get_runs))"),
        "handler_citation": citation("async fn get_runs()"),
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "headers": {},
                "citation": citation("Ok(Json(summary))"),
            },
            "400": {
                "content_type": "application/json",
                "headers": {},
                "citation": citation("return Err(StatusCode::BAD_REQUEST);"),
                "properties": {
                    "ghost": {
                        "schema_type": "string",
                        "required": false,
                        "citation": citation("let summary = RunSummary"),
                    },
                },
            },
        },
    });
    let route_result = app
        .submit(&route_claim, &route_fragment.to_string())
        .expect("submit route");
    assert_eq!(route_result.kept, 3, "route kept: {route_result:?}");
    assert_eq!(route_result.dropped, 1, "route drops: {route_result:?}");

    // Probe run observed both the route operation and the referenced schema.
    let probe_run = ProbeRun {
        id: None,
        base_url: "http://127.0.0.1:9090".to_owned(),
        started_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
        summary_json: Some(
            serde_json::to_string(&ProbeRunSummary {
                base_url: "http://127.0.0.1:9090".to_owned(),
                auth_configured: false,
                steps: vec![StepSummary {
                    name: "get-api-runs".to_owned(),
                    method: "GET".to_owned(),
                    path_template: "/api/runs".to_owned(),
                    status: Some(200),
                    status_matched: true,
                    expected_status: vec![200],
                    unauthenticated_status: None,
                    saved_variables: Vec::new(),
                    response_json_present: true,
                    response_content_type: Some("application/json".to_owned()),
                    error: None,
                    negative: None,
                }],
                all_statuses_matched: true,
                has_errors: false,
            })
            .expect("summary json"),
        ),
    };
    let probe_run_id = app
        .store_mut()
        .expect("store")
        .insert_probe_run(&probe_run)
        .expect("insert probe run");

    // Upgrade one route element and one schema property to observed grades,
    // exactly as a probe reconciliation would.
    for (task_id, pointer, grade) in [
        (
            "route:GET /api/runs",
            "/paths/GET ~1api~1runs/responses/200",
            "observed:2",
        ),
        (
            "schema:RunSummary",
            "/components/schemas/RunSummary/properties/id",
            "observed:1",
        ),
    ] {
        let store = app.store_mut().expect("store");
        let mut row = store
            .get_verified_fragment(task_id)
            .expect("get fragment")
            .expect("fragment row");
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("evidence json");
        let record = evidence
            .kept
            .iter_mut()
            .find(|record| record.pointer == pointer)
            .unwrap_or_else(|| panic!("missing kept pointer {pointer}"));
        record.evidence = grade.to_owned();
        row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
        store
            .upsert_verified_fragment(&row)
            .expect("store observed evidence");
    }

    // Hygiene requeue for the schema type mismatch.
    let mut payload = RequeuePayload::new("requeue:RunSummary", "RunSummary", "type-mismatch");
    payload.canonical_task_id = Some("schema:RunSummary".to_owned());
    payload.canonical_kind = Some("schema".to_owned());
    payload.pointer = Some("/components/schemas/RunSummary/properties/seed".to_owned());
    payload.element_kind = Some("requestField".to_owned());
    payload.expected = Some("integer".to_owned());
    payload.observed = Some("string".to_owned());
    payload.hygiene_finding = Some("type-mismatch".to_owned());
    let mut requeue = Task::pending("requeue:RunSummary", TaskKind::Requeue, "RunSummary");
    requeue.payload_json = Some(
        TaskPayload::Requeue(payload)
            .to_json()
            .expect("requeue payload"),
    );
    app.store_mut()
        .expect("store")
        .enqueue_task(&requeue)
        .expect("enqueue requeue");

    (dir, repo, probe_run_id)
}

fn explain(repo: &Path, target: &str) -> Explanation {
    let app = App::open(repo).expect("open");
    app.explain(&ExplainQuery::new(target)).expect("explain")
}

fn nasca_command() -> Command {
    let mut command = Command::new(BIN);
    let temp = std::env::temp_dir();
    command.env(
        "GIT_CEILING_DIRECTORIES",
        fs::canonicalize(&temp).unwrap_or(temp),
    );
    command
}

fn run_args<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    nasca_command().args(args).output().expect("spawn nasca")
}

#[test]
fn explain_kept_operation_pointer_reports_grade_stage_and_stored_citation() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(&repo, "/paths/GET ~1api~1runs");
    assert!(explanation.resolved);
    let operation = explanation
        .evidence
        .iter()
        .find(|element| element.pointer == "/paths/GET ~1api~1runs")
        .expect("operation evidence");
    assert_eq!(operation.grade, "cited");
    assert_eq!(operation.source_stage, "draft");
    assert_eq!(operation.element_kind.as_deref(), Some("operation"));
    let citation = operation.citation.as_ref().expect("operation citation");
    assert_eq!(
        citation,
        &stored_citation(".route(\"/api/runs\", get(get_runs))")
    );
    let task = explanation.task.as_ref().expect("owning task");
    assert_eq!(task.task_id, "route:GET /api/runs");
    assert_eq!(task.kind, "route");
    assert_eq!(task.status, "claimed");
    assert!(task.claim_id.is_some());
    assert!(task.lease_expires_at.is_some());
}

#[test]
fn explain_dropped_property_reports_drop_reason_and_citation() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(
        &repo,
        "/paths/GET ~1api~1runs/responses/400/properties/ghost",
    );
    assert!(explanation.resolved);
    assert_eq!(explanation.drops.len(), 1, "{explanation:?}");
    let drop = &explanation.drops[0];
    assert_eq!(
        drop.pointer,
        "/paths/GET ~1api~1runs/responses/400/properties/ghost"
    );
    assert_eq!(drop.element_kind, "responseField");
    assert_eq!(drop.drop_reason, "anchorMismatch");
    assert_eq!(drop.task_id, "route:GET /api/runs");
    assert!(drop.citation.is_some());
    assert!(
        explanation
            .notes
            .iter()
            .any(|note| note.contains("resubmit under the same claim id")),
        "{:?}",
        explanation.notes
    );
}

#[test]
fn explain_schema_property_observed_evidence_lists_probe_run() {
    let (_dir, repo, probe_run_id) = seeded_workspace();
    let explanation = explain(&repo, "/components/schemas/RunSummary/properties/id");
    assert!(explanation.resolved);
    let element = explanation
        .evidence
        .iter()
        .find(|element| element.pointer == "/components/schemas/RunSummary/properties/id")
        .expect("schema property evidence");
    assert_eq!(element.grade, "observed:1");
    assert_eq!(element.source_stage, "probe");
    assert_eq!(element.observed_runs.len(), 1, "{element:?}");
    let run = &element.observed_runs[0];
    assert_eq!(run.probe_run_id, Some(probe_run_id));
    assert_eq!(run.base_url, "http://127.0.0.1:9090");
    assert_eq!(run.steps, vec!["get-api-runs".to_owned()]);
    assert_eq!(
        explanation.task.as_ref().expect("schema task").task_id,
        "schema:RunSummary"
    );
}

#[test]
fn explain_task_id_includes_task_evidence_drops_and_findings() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(&repo, "schema:RunSummary");
    assert!(explanation.resolved);
    let task = explanation.task.as_ref().expect("task summary");
    assert_eq!(task.task_id, "schema:RunSummary");
    assert_eq!(task.source_kind.as_deref(), Some("deterministic_static"));
    assert_eq!(task.verification.as_deref(), Some(VERIFICATION_UNKNOWN));
    assert!(!explanation.evidence.is_empty());
    assert!(
        explanation
            .findings
            .iter()
            .any(|finding| finding.source == "type-mismatch"
                && finding.pointer == "/components/schemas/RunSummary/properties/seed"),
        "{:?}",
        explanation.findings
    );
}

#[test]
fn explain_requeue_task_reports_reason_hygiene_and_chain() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(&repo, "requeue:RunSummary");
    assert!(explanation.resolved);
    let requeue = explanation.requeue.as_ref().expect("requeue provenance");
    assert_eq!(requeue.task_id, "requeue:RunSummary");
    assert_eq!(requeue.status, "pending");
    assert_eq!(requeue.reason, "type-mismatch");
    assert_eq!(requeue.hygiene_finding.as_deref(), Some("type-mismatch"));
    assert_eq!(
        requeue.canonical_task_id.as_deref(),
        Some("schema:RunSummary")
    );
    assert_eq!(
        requeue.chain,
        vec![
            "requeue:RunSummary".to_owned(),
            "schema:RunSummary".to_owned()
        ]
    );
    assert_eq!(
        explanation.task.as_ref().expect("requeue task").task_id,
        "requeue:RunSummary"
    );
    assert!(
        explanation.notes.iter().any(|note| note
            .contains("requeue task is pending: claim it with `nasca next --kind requeue`")),
        "{:?}",
        explanation.notes
    );
    assert!(
        !explanation
            .notes
            .iter()
            .any(|note| note.contains("no fragment has been submitted")),
        "{:?}",
        explanation.notes
    );
}

#[test]
fn explain_unknown_target_is_unresolved_with_suggestion() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(&repo, "GET /api/runz");
    assert!(!explanation.resolved);
    assert!(explanation.task.is_none());
    assert!(explanation.evidence.is_empty());
    assert!(explanation.drops.is_empty());
    assert!(
        explanation
            .notes
            .iter()
            .any(|note| note.contains("did you mean") && note.contains("GET /api/runs")),
        "{:?}",
        explanation.notes
    );
}

#[test]
fn explain_json_shape_roundtrips_and_is_deterministic() {
    let (_dir, repo, _run) = seeded_workspace();
    let first = explain(&repo, "schema:RunSummary");
    let second = explain(&repo, "schema:RunSummary");
    assert_eq!(first, second, "explain must be deterministic");

    let value = serde_json::to_value(&first).expect("serialize explanation");
    let object = value.as_object().expect("object");
    for key in [
        "target", "resolved", "evidence", "drops", "findings", "notes",
    ] {
        assert!(object.contains_key(key), "missing key {key}: {value}");
    }
    assert_eq!(object["target"], json!("schema:RunSummary"));
    let roundtrip: Explanation = serde_json::from_value(value).expect("deserialize explanation");
    assert_eq!(roundtrip, first);

    // An unresolved explanation omits the optional sections.
    let unresolved = serde_json::to_value(explain(&repo, "no such thing")).expect("serialize");
    assert!(unresolved.get("task").is_none(), "{unresolved}");
    assert!(unresolved.get("requeue").is_none(), "{unresolved}");
}

#[test]
fn explain_cli_json_and_human_output() {
    let (_dir, repo, _run) = seeded_workspace();
    let output = run_args([
        "explain",
        "--repo",
        repo.to_str().expect("utf8 repo"),
        "--json",
        "/paths/GET ~1api~1runs",
    ]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("json stdout");
    assert_eq!(payload["target"], json!("/paths/GET ~1api~1runs"));
    assert_eq!(payload["resolved"], json!(true));
    assert_eq!(payload["task"]["task_id"], json!("route:GET /api/runs"));

    // Multi-token target, human output.
    let human = run_args([
        "explain",
        "--repo",
        repo.to_str().expect("utf8 repo"),
        "GET",
        "/api/runs",
    ]);
    assert!(
        human.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("target: GET /api/runs"), "{stdout}");
    assert!(stdout.contains("task: route:GET /api/runs"), "{stdout}");
    assert!(stdout.contains("evidence:"), "{stdout}");
    assert!(stdout.contains("verification: unknown"), "{stdout}");

    // Element-kind filter narrows the evidence list.
    let filtered = run_args([
        "explain",
        "--repo",
        repo.to_str().expect("utf8 repo"),
        "--json",
        "--kind",
        "operation",
        "/paths/GET ~1api~1runs",
    ]);
    assert!(filtered.status.success());
    let filtered: Value = serde_json::from_slice(&filtered.stdout).expect("filtered json");
    let elements = filtered["evidence"].as_array().expect("evidence array");
    assert_eq!(elements.len(), 1, "{filtered}");
    assert_eq!(elements[0]["element_kind"], json!("operation"));

    // An invalid kind is a clap usage error (exit 2).
    let invalid = run_args([
        "explain",
        "--repo",
        repo.to_str().expect("utf8 repo"),
        "--kind",
        "nonsense",
        "/paths/GET ~1api~1runs",
    ]);
    assert_eq!(invalid.status.code(), Some(2));
}

struct McpChild {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<String>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    stderr: Arc<Mutex<String>>,
    finished: bool,
}

impl McpChild {
    fn spawn(repo: &Path) -> Self {
        let mut command = Command::new(BIN);
        command.arg("mcp").arg("--repo").arg(repo);
        let temp = std::env::temp_dir();
        command.env(
            "GIT_CEILING_DIRECTORIES",
            fs::canonicalize(&temp).unwrap_or(temp),
        );
        command.env_remove("NASCA_VIMANAM_BIN");
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn nasca mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");

        let (tx, rx) = mpsc::channel::<String>();
        let stdout_reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_for_reader = Arc::clone(&stderr_buf);
        let stderr_reader = thread::spawn(move || {
            let mut collected = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut collected);
            if let Ok(mut guard) = stderr_for_reader.lock() {
                guard.push_str(&collected);
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            rx,
            stdout_reader: Some(stdout_reader),
            stderr_reader: Some(stderr_reader),
            stderr: stderr_buf,
            finished: false,
        }
    }

    fn stderr_text(&self) -> String {
        self.stderr
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        let line = serde_json::to_string(message).expect("serialize frame");
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .unwrap_or_else(|err| panic!("write failed: {err}; stderr: {}", self.stderr_text()));
    }

    fn recv_frame(&mut self) -> Value {
        let line = self
            .rx
            .recv_timeout(RESPONSE_TIMEOUT)
            .unwrap_or_else(|err| panic!("frame timeout: {err}; stderr: {}", self.stderr_text()));
        serde_json::from_str(&line).unwrap_or_else(|err| panic!("non-JSON frame ({err}): {line:?}"))
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }));
        for _ in 0..8 {
            let frame = self.recv_frame();
            if frame.get("id") == Some(&json!(id)) {
                return frame;
            }
        }
        panic!("no response frame for id {id}");
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            match self.child.try_wait().expect("poll child") {
                Some(status) => {
                    self.finished = true;
                    assert!(status.success(), "server exited with {status}");
                    break;
                }
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    self.finished = true;
                    panic!("server did not exit; stderr: {}", self.stderr_text());
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
        if let Some(handle) = self.stdout_reader.take() {
            handle.join().expect("stdout reader");
        }
        if let Some(handle) = self.stderr_reader.take() {
            handle.join().expect("stderr reader");
        }
    }
}

impl Drop for McpChild {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn explain_mcp_stdio_returns_structured_payload() {
    let (_dir, repo, _run) = seeded_workspace();
    let mut server = McpChild::spawn(&repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-explain-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));

    let listed = server.request(2, "tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"nasca_explain"), "{names:?}");

    let call = server.request(
        3,
        "tools/call",
        json!({
            "name": "nasca_explain",
            "arguments": { "target": "schema:RunSummary" },
        }),
    );
    assert!(call.get("error").is_none(), "{call}");
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    let structured = call["result"]["structuredContent"].clone();
    assert_eq!(structured["target"], json!("schema:RunSummary"));
    assert_eq!(structured["resolved"], json!(true));
    assert_eq!(structured["task"]["task_id"], json!("schema:RunSummary"));
    let text = call["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let parsed: Value = serde_json::from_str(text).expect("text is JSON");
    assert_eq!(parsed, structured);

    // json=false returns human-readable labelled lines instead.
    let human = server.request(
        4,
        "tools/call",
        json!({
            "name": "nasca_explain",
            "arguments": { "target": "schema:RunSummary", "json": false },
        }),
    );
    assert_eq!(human["result"]["isError"], json!(false), "{human}");
    let human_text = human["result"]["content"][0]["text"]
        .as_str()
        .expect("human text");
    assert!(
        human_text.contains("target: schema:RunSummary"),
        "{human_text}"
    );
    assert!(
        human_text.contains("task: schema:RunSummary"),
        "{human_text}"
    );

    // Invalid kind is a structured invalid_arguments tool error.
    let invalid = server.request(
        5,
        "tools/call",
        json!({
            "name": "nasca_explain",
            "arguments": { "target": "schema:RunSummary", "kind": "nonsense" },
        }),
    );
    assert_eq!(invalid["result"]["isError"], json!(true), "{invalid}");
    assert_eq!(
        invalid["result"]["structuredContent"]["error"]["code"],
        json!("invalid_arguments"),
        "{invalid}"
    );

    server.finish();
}

#[test]
fn explain_is_stored_data_only_and_unchanged_after_source_removal() {
    let (_dir, repo, _run) = seeded_workspace();
    let schema_before = explain(&repo, "schema:RunSummary");
    let route_before = explain(&repo, "GET /api/runs");
    assert!(
        schema_before
            .findings
            .iter()
            .any(|finding| finding.source == "type-mismatch"),
        "type-mismatch finding should be persisted in the requeue payload"
    );
    // This finding is derived from the handler source at submit time (the
    // handler returns 500 which the draft does not document) and persisted as
    // a requeue. On the old source-reading explain it disappeared when the
    // source was removed, so the equality below is a real regression check.
    let status_finding = route_before
        .findings
        .iter()
        .find(|finding| {
            finding.source == "semantic"
                && finding.kind == "status-code-mismatch"
                && finding.pointer.ends_with("/responses/500")
        })
        .expect("source-derived 500 status finding persisted as a requeue");
    assert!(status_finding.detail.contains("500"));

    // Explain must never read the source tree: removing it cannot change the
    // answer (semantic findings used to be re-derived from handler source).
    fs::remove_file(repo.join("src/server.rs")).expect("remove source");
    assert_eq!(explain(&repo, "schema:RunSummary"), schema_before);
    assert_eq!(explain(&repo, "GET /api/runs"), route_before);
}

#[test]
fn explain_ambiguous_pointer_does_not_attribute_one_of_several_tasks() {
    let (_dir, repo) = two_route_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    drop(app);

    // `/paths` matches completeness rows for both discovered routes; with two
    // distinct subjects no single task may be attributed.
    let explanation = explain(&repo, "/paths");
    assert!(explanation.resolved, "completeness rows should match");
    assert!(
        explanation.task.is_none(),
        "two route subjects are ambiguous: {explanation:?}"
    );
    assert!(
        explanation
            .notes
            .iter()
            .any(|note| note.contains("completeness rows match")),
        "{:?}",
        explanation.notes
    );
}

#[test]
fn explain_completed_requeue_is_not_an_open_finding() {
    let (_dir, repo, _run) = seeded_workspace();
    {
        let mut app = App::open(&repo).expect("open");
        app.store_mut()
            .expect("store")
            .set_task_status("requeue:RunSummary", TaskStatus::Done)
            .expect("mark requeue done");
    }

    let explanation = explain(&repo, "requeue:RunSummary");
    assert!(
        explanation.findings.is_empty(),
        "a done requeue must not surface as an open finding: {:?}",
        explanation.findings
    );
    assert_eq!(
        explanation
            .requeue
            .as_ref()
            .expect("requeue provenance")
            .status,
        "done"
    );

    let schema = explain(&repo, "schema:RunSummary");
    assert!(
        schema.findings.is_empty(),
        "completed requeue findings must be filtered: {:?}",
        schema.findings
    );
    assert_eq!(
        schema.requeue.as_ref().expect("requeue provenance").status,
        "done"
    );
}

#[test]
fn explain_pointer_prefers_evidence_owner_over_requeue() {
    let (_dir, repo, _run) = seeded_workspace();
    let explanation = explain(&repo, "/components/schemas/RunSummary/properties/seed");
    assert!(explanation.resolved);
    let task = explanation.task.as_ref().expect("owning task");
    assert_eq!(
        task.task_id, "schema:RunSummary",
        "requeue must not become the owning task for an evidence pointer"
    );
    let requeue = explanation.requeue.as_ref().expect("requeue provenance");
    assert_eq!(requeue.task_id, "requeue:RunSummary");
    assert!(
        !explanation
            .notes
            .iter()
            .any(|note| note.contains("no fragment has been submitted")),
        "canonical task must not get the requeue pending note: {:?}",
        explanation.notes
    );
}

#[test]
fn explain_pending_route_pointer_attaches_task_from_completeness() {
    let (_dir, repo) = write_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    drop(app);

    let explanation = explain(&repo, "/paths/GET ~1api~1runs");
    assert!(explanation.resolved);
    let task = explanation
        .task
        .as_ref()
        .expect("pending route task attached through completeness");
    assert_eq!(task.task_id, "route:GET /api/runs");
    assert_eq!(task.status, "pending");
    assert!(
        explanation
            .notes
            .iter()
            .any(|note| note.contains("task is pending")),
        "{:?}",
        explanation.notes
    );
}

#[test]
fn explain_tolerates_malformed_stored_fragment() {
    let (_dir, repo, _run) = seeded_workspace();
    {
        let mut app = App::open(&repo).expect("open");
        let store = app.store_mut().expect("store");
        let mut row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get fragment")
            .expect("schema fragment");
        row.evidence_json = "{not json".to_owned();
        store
            .upsert_verified_fragment(&row)
            .expect("write malformed evidence");
    }
    let app = App::open(&repo).expect("open");
    let explanation = app
        .explain(&ExplainQuery::new("schema:RunSummary"))
        .expect("explain tolerates a malformed stored fragment");
    assert!(explanation.resolved);
    assert!(
        explanation
            .notes
            .iter()
            .any(|note| note.contains("could not be parsed")),
        "{:?}",
        explanation.notes
    );
}
