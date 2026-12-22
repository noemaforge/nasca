//! End-to-end tests for issue #105: `nasca refresh` incrementally reconciles
//! the workspace with source changes since a git ref.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, FragmentEvidence, RefreshOptions, TaskPayload};
use nasca::io::store::{Task, TaskKind};
use serde_json::{Value, json};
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
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { id: "run".to_owned() })
}
"#;

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue105-git-home-{}-does-not-exist",
        std::process::id()
    ));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

fn git_available() -> bool {
    let mut command = Command::new("git");
    command.arg("--version");
    hermetic_git(&mut command);
    command.output().is_ok_and(|out| out.status.success())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(std::process::Stdio::null());
    hermetic_git(&mut command);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn nasca(args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.args(args);
    command.env("GIT_CEILING_DIRECTORIES", git_ceiling());
    command.output().expect("spawn nasca")
}

fn nasca_json(args: &[&str]) -> Value {
    let output = nasca(args);
    assert!(
        output.status.success(),
        "nasca {args:?} failed: status {:?}, stdout: {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn repo_str(repo: &Path) -> &str {
    repo.to_str().expect("utf8 repo path")
}

/// Set up a git repo with an axum fixture, initialize the workspace (pinning
/// the first commit), and run discovery.
fn init_repo(source: &str) -> (tempfile::TempDir, PathBuf, String) {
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

fn refresh(repo: &Path, extra: &[&str]) -> Value {
    let mut args = vec!["refresh", "--repo", repo_str(repo), "--json"];
    args.extend_from_slice(extra);
    nasca_json(&args)
}

fn task_ids(repo: &Path, kind: TaskKind) -> Vec<String> {
    let app = App::open(repo).expect("open");
    app.store()
        .expect("store")
        .list_tasks(Some(kind), None)
        .expect("list")
        .into_iter()
        .map(|task| task.id)
        .collect()
}

fn pinned(repo: &Path) -> String {
    let app = App::open(repo).expect("open");
    app.store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .map(|meta| meta.git_commit)
        .unwrap_or_default()
}

fn strings(value: &Value, field: &str) -> Vec<String> {
    value[field]
        .as_array()
        .unwrap_or_else(|| panic!("missing array field {field}: {value}"))
        .iter()
        .map(|item| item.as_str().expect("string item").to_owned())
        .collect()
}

fn find_citation(source: &str, file: &str, needle: &str) -> Value {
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

fn submit_fragment(repo: &Path, claim_id: &str, fragment: &Value) -> Value {
    let output = submit_fragment_output(repo, claim_id, fragment);
    assert!(
        output.status.success(),
        "submit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("submit json")
}

fn submit_fragment_output(repo: &Path, claim_id: &str, fragment: &Value) -> Output {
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

fn claim(repo: &Path, kind: &str) -> String {
    let batch = nasca_json(&["next", "--repo", repo_str(repo), "--kind", kind, "--json"]);
    batch["claim_id"].as_str().expect("claim id").to_owned()
}

fn claim_batch(repo: &Path, kind: &str, batch: usize) -> String {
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
fn route_fragment(source: &str, path: &str, handler: &str, response_needle: &str) -> Value {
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
fn submit_route(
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

fn requeue_reason(repo: &Path, requeue_id: &str) -> String {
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
fn submit_schema(repo: &Path, source: &str) -> Value {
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

#[test]
fn issue105_unchanged_sources_requeue_nothing() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["since"], sha);
    assert_eq!(summary["since_commit"], sha);
    assert_eq!(summary["head"], sha);
    assert_eq!(summary["pinned_commit"], sha);
    assert_eq!(summary["repinned"], false);
    assert_eq!(summary["dry_run"], false);
    assert!(strings(&summary, "changed_files").is_empty());
    assert!(strings(&summary, "tasks_requeued").is_empty());
    assert!(strings(&summary, "tasks_enqueued").is_empty());
    assert!(strings(&summary, "tasks_removed").is_empty());
    assert!(strings(&summary, "changed_schemas").is_empty());
    assert_eq!(summary["invalidated_citations"], 0);
    // The verified operation was reused untouched.
    assert_eq!(summary["unaffected_operations"], 1);
    // The pin does not move without --repin.
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_source_change_requeues_affected_task() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // Change one property's type: its citation no longer matches, so the
    // schema task is stale and requeued.
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    assert_ne!(changed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["since"], sha);
    assert!(strings(&summary, "changed_files").contains(&"src/server.rs".to_owned()));
    assert!(summary["invalidated_citations"].as_u64().unwrap_or(0) > 0);
    assert!(
        !summary["stale_elements"]
            .as_array()
            .expect("stale")
            .is_empty()
    );
    assert!(
        strings(&summary, "tasks_requeued")
            .iter()
            .any(|id| id == "requeue:RunSummary"),
        "{summary}"
    );

    let app = App::open(&repo).expect("open");
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue row");
    assert_eq!(requeue.status.as_str(), "pending");
    match TaskPayload::from_json(requeue.payload_json.as_deref().expect("payload")).expect("parse")
    {
        TaskPayload::Requeue(payload) => {
            assert_eq!(
                payload.canonical_task_id.as_deref(),
                Some("schema:RunSummary")
            );
        }
        other => panic!("expected requeue payload, got {other:?}"),
    }

    // A second refresh with no further change does not duplicate the requeue.
    let before = app.store().expect("store").count_tasks().expect("count");
    drop(app);
    let again = refresh(&repo, &[]);
    assert!(strings(&again, "tasks_requeued").is_empty(), "{again}");
    let app = App::open(&repo).expect("open");
    assert_eq!(
        app.store().expect("store").count_tasks().expect("count"),
        before
    );
}

#[test]
fn issue105_moved_declaration_is_relocated_not_requeued() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    // Insert two lines above the struct so the exact snippet moves down.
    let moved = AXUM_SOURCE.replace(
        "#[derive(Debug, Serialize)]\npub struct RunSummary",
        "// a comment\n// another comment\n#[derive(Debug, Serialize)]\npub struct RunSummary",
    );
    assert_ne!(moved, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &moved).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(strings(&summary, "changed_files").contains(&"src/server.rs".to_owned()));
    assert!(
        summary["relocated_citations"].as_u64().unwrap_or(0) > 0,
        "{summary}"
    );
    assert_eq!(summary["invalidated_citations"], 0, "{summary}");
    assert!(strings(&summary, "tasks_requeued").is_empty(), "{summary}");
    assert_eq!(strings(&summary, "changed_schemas"), ["RunSummary"]);

    // The relocated citation is persisted in the stored evidence.
    let app = App::open(&repo).expect("open");
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("get")
        .expect("row");
    let evidence: FragmentEvidence = serde_json::from_str(&row.evidence_json).expect("evidence");
    let declaration = evidence
        .kept
        .iter()
        .find(|record| record.pointer == "/components/schemas/RunSummary")
        .expect("declaration record");
    let citation = declaration.citation.as_ref().expect("citation");
    assert!(citation.start_line > 1, "{citation:?}");
}

#[test]
fn issue105_removed_handler_retires_route() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    // Verify the route first so retirement has a kept fragment to audit.
    let claim_id = claim(&repo, "route");
    let fragment = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": find_citation(
            AXUM_SOURCE,
            "src/server.rs",
            ".route(\"/api/runs\", get(get_runs))",
        ),
        "handler_citation": find_citation(AXUM_SOURCE, "src/server.rs", "async fn get_runs()"),
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": find_citation(AXUM_SOURCE, "src/server.rs", "Json(RunSummary { id:"),
            }
        }
    });
    let submitted = submit_fragment(&repo, &claim_id, &fragment);
    assert_eq!(submitted["task_status"], "done", "{submitted}");

    let removed = AXUM_SOURCE
        .replace("        .route(\"/api/runs\", get(get_runs))\n", "")
        .replace(
            "async fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: \"run\".to_owned() })\n}\n",
            "",
        );
    assert_ne!(removed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &removed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_routes").contains(&"GET /api/runs".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_removed").contains(&"route:GET /api/runs".to_owned()),
        "{summary}"
    );

    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let route = store
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("route row");
    assert_eq!(route.status.as_str(), "excluded");
    match TaskPayload::from_json(route.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Route(payload) => {
            assert_eq!(payload.excluded_reason.as_deref(), Some("removed_since"))
        }
        other => panic!("expected route payload, got {other:?}"),
    }
    // Retired work cannot reach the assembled spec...
    assert!(
        store
            .get_verified_fragment("route:GET /api/runs")
            .expect("get")
            .is_none()
    );
    // ...and the retirement is audited in the append-only drops trail.
    let drops = store
        .list_drops_for_task("route:GET /api/runs")
        .expect("drops");
    assert!(!drops.is_empty());
    assert!(drops.iter().all(|drop| drop.drop_reason == "removed_since"));
    // The retired operation is gone from the assembled spec.
    let assembled = app.assemble(false).expect("assemble");
    assert!(!assembled.yaml.contains("/api/runs"), "{}", assembled.yaml);
    drop(app);
    // Retirement audit rows are not citation-gate drops: the drop rate stays
    // clean and the reason is reported through task coverage.
    let report = nasca_json(&["report", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(report["drop_rate"]["dropped"], 0, "{report}");
    assert!(
        report["drop_rate"]["by_drop_reason"]
            .get("removed_since")
            .is_none(),
        "{report}"
    );
    assert_eq!(
        report["route_coverage"]["excluded_reasons"]["removed_since"],
        1
    );
}

#[test]
fn issue105_renamed_schema_retires_old_name() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let renamed = AXUM_SOURCE.replace("RunSummary", "RunView");
    fs::write(repo.join("src/server.rs"), &renamed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_schemas").contains(&"RunSummary".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_schemas").contains(&"RunView".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let store = app.store().expect("store");
    let old = store
        .get_task("schema:RunSummary")
        .expect("get")
        .expect("row");
    assert_eq!(old.status.as_str(), "excluded");
    // The verified fragment is gone and its elements are audited in drops.
    assert!(
        store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .is_none()
    );
    let drops = store
        .list_drops_for_task("schema:RunSummary")
        .expect("drops");
    assert!(!drops.is_empty());
    assert!(drops.iter().all(|drop| drop.drop_reason == "removed_since"));
    let new = store.get_task("schema:RunView").expect("get").expect("row");
    assert_eq!(new.status.as_str(), "pending");
}

#[test]
fn issue105_new_route_is_enqueued() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    // An untracked new source file is part of the change set and its route is
    // enqueued.
    fs::write(
        repo.join("src/extra.rs"),
        r#"use axum::{Router, routing::get};

pub fn extra() -> Router {
    Router::new().route("/api/extra", get(extra_handler))
}

async fn extra_handler() -> &'static str {
    "extra"
}
"#,
    )
    .expect("write untracked source");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "changed_files").contains(&"src/extra.rs".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_routes").contains(&"GET /api/extra".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_enqueued").contains(&"route:GET /api/extra".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/extra")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "pending");
}

#[test]
fn issue105_unreachable_schema_stays_parked() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let source = format!(
        "{AXUM_SOURCE}\n#[derive(Debug, Serialize)]\npub struct Unused {{\n    pub extra: String,\n}}\n"
    );
    let (_dir, repo, _sha) = init_repo(&source);
    let summary = refresh(&repo, &[]);
    // A parked schema is discovered-but-unreachable, not removed.
    assert!(
        !strings(&summary, "removed_schemas").contains(&"Unused".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("schema:Unused")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "excluded");
    match TaskPayload::from_json(task.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Schema(payload) => {
            assert_eq!(
                payload.excluded_reason.as_deref(),
                Some("unreachable_schema")
            );
        }
        other => panic!("expected schema payload, got {other:?}"),
    }
}

#[test]
fn issue105_claimed_task_is_untouched() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // Lease the route task before the source changes.
    let claim_id = claim(&repo, "route");
    let before = App::open(&repo)
        .expect("open")
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("route row")
        .payload_json
        .expect("payload");
    let renamed = AXUM_SOURCE.replace("RunSummary", "RunView");
    fs::write(repo.join("src/server.rs"), &renamed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "tasks_skipped_claimed").contains(&"route:GET /api/runs".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "claimed");
    assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
    // The payload is not rewritten under the lease either.
    assert_eq!(task.payload_json.as_deref(), Some(before.as_str()));
    // The separate requeue row is still enqueued: it does not touch the lease,
    // so the fan-out signal is not lost while the agent is mid-draft.
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:GET /api/runs")
        .expect("get")
        .expect("requeue row");
    assert_eq!(requeue.status.as_str(), "pending");
    drop(app);

    // Re-pinning is deferred while a task is under an active lease, so the
    // skipped change cannot be made permanent.
    let head = commit(&repo, "rename");
    assert_ne!(head, sha);
    let deferred = refresh(&repo, &["--repin"]);
    assert_eq!(deferred["repinned"], false, "{deferred}");
    assert!(
        strings(&deferred, "tasks_skipped_claimed").contains(&"route:GET /api/runs".to_owned()),
        "{deferred}"
    );
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_shared_dto_change_fans_out_to_dependent_routes() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let two_routes = AXUM_SOURCE.replace(
        "        .route(\"/api/runs\", get(get_runs))\n",
        "        .route(\"/api/runs\", get(get_runs))\n        .route(\"/api/runs/current\", get(get_current))\n",
    ) + "\nasync fn get_current() -> Json<RunSummary> {\n    Json(RunSummary { id: \"now\".to_owned() })\n}\n";
    let (_dir, repo, _sha) = init_repo(&two_routes);
    // Verified routes are the ones that need agent review after a DTO change;
    // never-drafted pending routes are refreshed by re-discovery instead.
    let claim_id = claim_batch(&repo, "route", 2);
    for (path, handler, needle) in [
        ("/api/runs", "get_runs", "Json(RunSummary { id: \"run\""),
        (
            "/api/runs/current",
            "get_current",
            "Json(RunSummary { id: \"now\"",
        ),
    ] {
        let submitted = submit_fragment(
            &repo,
            &claim_id,
            &route_fragment(&two_routes, path, handler, needle),
        );
        assert_eq!(submitted["task_status"], "done", "{submitted}");
    }
    // Change the shared DTO only (add a field).
    let changed = two_routes.replace(
        "pub struct RunSummary {\n    pub id: String,\n}",
        "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
    );
    assert_ne!(changed, two_routes);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    let requeued = strings(&summary, "tasks_requeued");
    assert!(
        requeued.contains(&"requeue:GET /api/runs".to_owned()),
        "{summary}"
    );
    assert!(
        requeued.contains(&"requeue:GET /api/runs/current".to_owned()),
        "{summary}"
    );
    assert_eq!(
        requeue_reason(&repo, "requeue:GET /api/runs"),
        "dependency_changed"
    );
}

/// MEDIUM 1 repro: `discover` between the source change and `refresh` refreshes
/// the schema task shape, so fan-out must also be seeded from stale citations.
#[test]
fn issue105_stale_schema_still_fans_out_after_discover() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let route = submit_route(
        &repo,
        AXUM_SOURCE,
        "/api/runs",
        "get_runs",
        "Json(RunSummary { id: \"run\"",
    );
    assert_eq!(route["task_status"], "done", "{route}");

    // The schema citation goes stale, but re-discovery refreshes the task
    // payload first, so the shape comparison alone sees no change.
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);

    let summary = refresh(&repo, &[]);
    assert!(
        summary["invalidated_citations"].as_u64().unwrap_or(0) > 0,
        "{summary}"
    );
    assert!(
        strings(&summary, "tasks_requeued").contains(&"requeue:GET /api/runs".to_owned()),
        "{summary}"
    );
    // Since issue #103 the route also declares the changed RunSummary field
    // span as a dependency, so its own evidence is stale with the direct
    // reason `dependencyStale`; the fan-out signal is the requeue itself.
    assert_eq!(
        requeue_reason(&repo, "requeue:GET /api/runs"),
        "dependencyStale"
    );
}

#[test]
fn issue105_shape_change_requeues_with_source_changed() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    // Add a property after the cited ones: existing citations stay valid but
    // the discovered shape differs from the stored task payload.
    let changed = AXUM_SOURCE.replace(
        "pub struct RunSummary {\n    pub id: String,\n}",
        "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
    );
    assert_ne!(changed, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let summary = refresh(&repo, &[]);
    assert_eq!(summary["invalidated_citations"], 0, "{summary}");
    assert_eq!(
        requeue_reason(&repo, "requeue:RunSummary"),
        "source_changed"
    );
}

#[test]
fn issue105_changed_mount_prefix_requeues_route() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_express_repo("/v1");
    let source = fs::read_to_string(repo.join("src/app.js")).expect("read app");
    let moved = source.replace("app.use('/v1'", "app.use('/v2'");
    assert_ne!(moved, source);
    fs::write(repo.join("src/app.js"), moved).expect("write change");
    let summary = refresh(&repo, &[]);
    assert!(
        strings(&summary, "removed_routes").contains(&"GET /v1/items".to_owned()),
        "{summary}"
    );
    assert!(
        strings(&summary, "new_routes").contains(&"GET /v2/items".to_owned()),
        "{summary}"
    );
}

fn init_express_repo(prefix: &str) -> (tempfile::TempDir, PathBuf, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(
        repo.join("package.json"),
        r#"{"name":"fixture","dependencies":{"express":"^4"}}"#,
    )
    .expect("write package");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    let source = format!(
        r#"const express = require('express');
const app = express();
const router = express.Router();
router.get('/items', (req, res) => res.json({{}}));
app.use('{prefix}', router);
app.listen(3000);
"#
    );
    fs::write(repo.join("src/app.js"), source).expect("write source");
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], sha);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    (dir, repo, sha)
}

#[test]
fn issue105_invalid_since_ref_is_an_error() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    for bad in ["does-not-exist", ""] {
        let output = nasca(&[
            "refresh",
            "--repo",
            repo_str(&repo),
            "--since",
            bad,
            "--json",
        ]);
        assert!(!output.status.success(), "{bad:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("invalid_git_ref"), "{bad:?}: {stderr}");
    }
}

#[test]
fn issue105_refresh_without_since_or_pin_needs_a_base() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    git(repo, &["init", "-q"]);
    commit(repo, "initial");
    // No `init`: no pin, so refresh has no base.
    let output = nasca(&["refresh", "--repo", repo_str(repo), "--json"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("refresh_base_missing"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Explicit --since works without a pin.
    let summary = refresh(repo, &["--since", "HEAD"]);
    assert_eq!(summary["pinned_commit"], "");
}

#[test]
fn issue105_dry_run_reports_without_mutating() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let submitted = submit_schema(&repo, AXUM_SOURCE);
    assert_eq!(submitted["task_status"], "done", "{submitted}");
    let changed = AXUM_SOURCE.replace("pub id: String,", "pub id: u64,");
    fs::write(repo.join("src/server.rs"), &changed).expect("write change");
    let before_tasks = task_ids(&repo, TaskKind::Schema).len();
    let summary = refresh(&repo, &["--dry-run", "--repin"]);
    assert_eq!(summary["dry_run"], true);
    assert_eq!(summary["repinned"], false);
    assert!(summary["invalidated_citations"].as_u64().unwrap_or(0) > 0);
    assert!(!strings(&summary, "tasks_requeued").is_empty());
    // Nothing was written.
    let app = App::open(&repo).expect("open");
    assert!(
        app.store()
            .expect("store")
            .get_task("requeue:RunSummary")
            .expect("get")
            .is_none()
    );
    assert_eq!(app.store().expect("store").count_drops().expect("drops"), 0);
    assert_eq!(task_ids(&repo, TaskKind::Schema).len(), before_tasks);
    assert_eq!(pinned(&repo), sha);
}

#[test]
fn issue105_repin_moves_the_workspace_pin() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    // A comment-only change keeps discovery identical.
    let commented = format!("// {}\n{}", "note", AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &commented).expect("write change");
    let head = commit(&repo, "comment");
    let without = refresh(&repo, &[]);
    assert_eq!(without["repinned"], false);
    assert_eq!(pinned(&repo), sha);
    let with = refresh(&repo, &["--repin"]);
    assert_eq!(with["repinned"], true, "{with}");
    assert_eq!(with["head"], head);
    assert_eq!(pinned(&repo), head);
    // The next refresh diffs from the new pin: nothing changed.
    let after = refresh(&repo, &[]);
    assert_eq!(after["since"], head);
    assert!(strings(&after, "changed_files").is_empty(), "{after}");
}

#[test]
fn issue105_explicit_since_overrides_the_pin() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, sha) = init_repo(AXUM_SOURCE);
    let commented = format!("// note\n{}", AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), &commented).expect("write change");
    let head = commit(&repo, "comment");
    let summary = refresh(&repo, &["--since", &head]);
    assert_eq!(summary["since"], head);
    assert_eq!(summary["pinned_commit"], sha);
    assert!(strings(&summary, "changed_files").is_empty(), "{summary}");
}

#[test]
fn issue105_nested_workspace_root_refreshes_with_root_relative_paths() {
    // Issue #153: a tracked subdirectory of a larger repository (a monorepo
    // service) refreshes against the enclosing repository's commits, sees
    // only its own subtree, and reports root-relative paths.
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let service = repo.join("service");
    fs::create_dir_all(service.join("src")).expect("mkdir service src");
    fs::write(service.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(service.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    fs::write(repo.join("README.md"), "top\n").expect("write readme");
    git(repo, &["init", "-q"]);
    let base = commit(repo, "initial");
    let init = nasca_json(&["init", repo_str(&service), "--json"]);
    assert_eq!(init["git_commit"], base, "{init}");
    assert_eq!(init["git_location"]["kind"], "subdirectory", "{init}");
    assert_eq!(init["git_location"]["prefix"], "service/", "{init}");
    fs::write(
        service.join("src/server.rs"),
        format!("// note\n{AXUM_SOURCE}"),
    )
    .expect("edit service source");
    fs::write(repo.join("README.md"), "changed\n").expect("edit readme");
    commit(repo, "edit");
    let summary = nasca_json(&["refresh", "--repo", repo_str(&service), "--json"]);
    assert_eq!(summary["since"], base, "{summary}");
    assert_eq!(
        strings(&summary, "changed_files"),
        vec!["src/server.rs".to_owned()],
        "{summary}"
    );
}

#[test]
fn issue105_json_shape_is_stable() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let summary = refresh(&repo, &[]);
    let object = summary.as_object().expect("summary object");
    for field in [
        "since",
        "since_commit",
        "head",
        "pinned_commit",
        "repinned",
        "dry_run",
        "changed_files",
        "new_routes",
        "removed_routes",
        "new_schemas",
        "removed_schemas",
        "changed_schemas",
        "invalidated_citations",
        "relocated_citations",
        "unaffected_operations",
        "tasks_requeued",
        "tasks_enqueued",
        "tasks_removed",
        "tasks_skipped_claimed",
        "stale_elements",
    ] {
        assert!(object.contains_key(field), "missing {field}: {summary}");
    }
}

#[test]
fn issue105_agent_registered_routes_are_not_retired() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    {
        let mut app = App::open(&repo).expect("open");
        let mut task = Task::pending("route:GET /manual", TaskKind::Route, "GET /manual");
        task.discovery_source = Some("agent_registered".to_owned());
        app.store_mut()
            .expect("store")
            .enqueue_task(&task)
            .expect("seed agent route");
    }
    let summary = refresh(&repo, &[]);
    assert!(
        !strings(&summary, "tasks_removed").contains(&"route:GET /manual".to_owned()),
        "{summary}"
    );
    let app = App::open(&repo).expect("open");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /manual")
        .expect("get")
        .expect("row");
    assert_eq!(task.status.as_str(), "pending");
}

#[test]
fn issue105_rename_and_delete_appear_in_changed_files() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    fs::write(repo.join("src/notes.txt"), "notes\n").expect("write notes");
    git(&repo, &["init", "-q"]);
    let sha = commit(&repo, "initial");
    let init = nasca_json(&["init", repo_str(&repo), "--json"]);
    assert_eq!(init["git_commit"], sha);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);

    // A rename lists both the deleted old path and the added new path.
    git(&repo, &["mv", "src/notes.txt", "src/notes-renamed.txt"]);
    let renamed = refresh(&repo, &[]);
    let files = strings(&renamed, "changed_files");
    assert!(files.contains(&"src/notes.txt".to_owned()), "{renamed}");
    assert!(
        files.contains(&"src/notes-renamed.txt".to_owned()),
        "{renamed}"
    );

    // A deletion relative to the pin is still in the change set.
    git(&repo, &["rm", "-q", "-f", "src/notes-renamed.txt"]);
    let deleted = refresh(&repo, &[]);
    assert!(
        strings(&deleted, "changed_files").contains(&"src/notes.txt".to_owned()),
        "{deleted}"
    );
}

#[test]
fn issue105_retirement_survives_requeue_submission() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let route = submit_route(
        &repo,
        AXUM_SOURCE,
        "/api/runs",
        "get_runs",
        "Json(RunSummary { id: \"run\"",
    );
    assert_eq!(route["task_status"], "done", "{route}");
    let removed = AXUM_SOURCE
        .replace("        .route(\"/api/runs\", get(get_runs))\n", "")
        .replace(
            "async fn get_runs() -> Json<RunSummary> {\n    Json(RunSummary { id: \"run\".to_owned() })\n}\n",
            "",
        );
    fs::write(repo.join("src/server.rs"), &removed).expect("write change");
    refresh(&repo, &[]);

    // An in-flight requeue row is cleaned up even when the canonical task is
    // already retired (the already-retired short circuit must not skip it).
    {
        let mut app = App::open(&repo).expect("open");
        app.store_mut()
            .expect("store")
            .enqueue_requeue_task(&Task::pending(
                "requeue:GET /api/runs",
                TaskKind::Requeue,
                "GET /api/runs",
            ))
            .expect("reopen requeue");
    }
    let second = refresh(&repo, &[]);
    assert!(
        strings(&second, "tasks_removed").is_empty(),
        "no new retirement: {second}"
    );
    let app = App::open(&repo).expect("open");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("requeue:GET /api/runs")
            .expect("get")
            .expect("row")
            .status
            .as_str(),
        "excluded"
    );
    drop(app);

    // Even a claimed requeue cannot resurrect the retired target.
    let mut app = App::open(&repo).expect("open");
    app.store_mut()
        .expect("store")
        .enqueue_requeue_task(&Task::pending(
            "requeue:GET /api/runs",
            TaskKind::Requeue,
            "GET /api/runs",
        ))
        .expect("reopen requeue");
    let claim_id = app
        .next(Some(TaskKind::Requeue), 1)
        .expect("claim requeue")
        .claim_id;
    drop(app);
    let output = submit_fragment_output(
        &repo,
        &claim_id,
        &route_fragment(
            AXUM_SOURCE,
            "/api/runs",
            "get_runs",
            "Json(RunSummary { id: \"run\"",
        ),
    );
    assert!(
        !output.status.success(),
        "retired target must refuse submit"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("task_retired"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn issue105_human_output_reports_counts() {
    if !git_available() {
        eprintln!("skipping issue105 test: git is not available");
        return;
    }
    let (_dir, repo, _sha) = init_repo(AXUM_SOURCE);
    let output = nasca(&["refresh", "--repo", repo_str(&repo)]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for label in [
        "Files changed",
        "New routes",
        "Removed routes",
        "Changed schemas",
        "Invalidated citations",
        "Unaffected operations reused",
        "Tasks requiring agent review",
    ] {
        assert!(stdout.contains(label), "missing {label:?} in:\n{stdout}");
    }
}

#[test]
fn issue105_parser_accepts_refresh_flags() {
    use clap::Parser;

    use nasca::cli::commands::Cli;

    let cli = Cli::try_parse_from([
        "nasca",
        "refresh",
        "--since",
        "origin/main",
        "--include",
        "src/**",
        "--include-tests",
        "--schemas",
        "all",
        "--dry-run",
        "--repin",
    ])
    .expect("parse refresh");
    match cli.command {
        nasca::cli::commands::Command::Refresh(args) => {
            assert_eq!(args.since.as_deref(), Some("origin/main"));
            assert_eq!(args.include, ["src/**"]);
            assert!(args.include_tests);
            assert!(args.dry_run);
            assert!(args.repin);
        }
        other => panic!("expected refresh, got {other:?}"),
    }
}

#[test]
fn issue105_app_refresh_options_builder() {
    let options = RefreshOptions::new()
        .with_since("main")
        .with_includes(vec!["src/**".to_owned()])
        .with_include_tests(true)
        .with_schemas(nasca::adapters::SchemaSelection::All)
        .with_dry_run(true)
        .with_repin(true);
    assert_eq!(options.since.as_deref(), Some("main"));
    assert_eq!(options.includes, ["src/**"]);
    assert!(options.include_tests);
    assert!(options.dry_run);
    assert!(options.repin);
}

fn _assert_os_str(_: &OsStr) {}
