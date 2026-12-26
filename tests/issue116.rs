//! End-to-end tests for issue #116: `nasca report --html`.
//!
//! One temporary axum workspace is seeded through the real `App` flow
//! (`init` -> `discover` -> claim -> `submit` with kept, dropped, inferred, and
//! observed elements, plus a hygiene requeue), then the `nasca` binary renders
//! the self-contained HTML explorer. The tests check the embedded JSON, the
//! offline/self-contained guarantees, XSS escaping, determinism, the default
//! output path, and a committed outline snapshot.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, FragmentEvidence, RequeuePayload, TaskPayload};
use nasca::io::probe_runner::{ProbeRunSummary, StepSummary};
use nasca::io::store::{ProbeRun, Task, TaskKind};
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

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
    let summary = RunSummary { id: "run".to_owned(), seed: 7 };
    Ok(Json(summary))
}
"#;

fn write_repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    fs::create_dir_all(root.join("src")).expect("create src");
    fs::write(root.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::write(root.join("src/server.rs"), AXUM_SOURCE).expect("write source");
    // Pin the fixture as its own repository so `init` never records an
    // enclosing work tree's commit (the outline snapshot must be portable).
    let _ = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status();
    (dir, root)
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

fn seeded_workspace() -> (tempfile::TempDir, PathBuf) {
    let (dir, repo) = write_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");

    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    let schema_claim = batch.claim_id.clone();
    let schema_fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": citation("pub struct RunSummary {"),
        "description": "<script>alert(1)</script> schema description \"quoted\" ✓ 世界",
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
            "evil<img src=x onerror=alert(1)>": {
                "schema_type": "string",
                "required": true,
                "citation": citation("pub id: String,"),
            },
            "ghost": {
                "schema_type": "string",
                "required": false,
                "citation": {
                    "file": "src/<script>alert(1)</script>.rs",
                    "start_line": 1,
                    "end_line": 1,
                    "snippet": "missing",
                },
            },
        },
    });
    let schema_result = app
        .submit(&schema_claim, &schema_fragment.to_string())
        .expect("submit schema");
    assert!(
        schema_result.dropped >= 1,
        "schema drops: {schema_result:?}"
    );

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
    assert_eq!(route_result.dropped, 1, "route drops: {route_result:?}");

    // One finished probe run observing GET /api/runs.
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
    app.store_mut()
        .expect("store")
        .insert_probe_run(&probe_run)
        .expect("insert probe run");

    // Upgrade one route element and one schema property to observed grades.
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

    // Hygiene requeue for the drafted seed type mismatch.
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

    (dir, repo)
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

fn repo_str(repo: &Path) -> &str {
    repo.to_str().expect("UTF-8 temp path")
}

fn parse_stdout_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn parse_stderr_json(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|error| {
        panic!(
            "stderr is not JSON ({error}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn embedded_json(html: &str) -> Value {
    let marker = "<script type=\"application/json\" id=\"nasca-data\">";
    let start = html.find(marker).expect("data script") + marker.len();
    let rest = &html[start..];
    let end = rest.find("</script>").expect("data script end");
    serde_json::from_str(&rest[..end]).expect("embedded JSON parses")
}

fn assert_self_contained(html: &str) {
    for forbidden in [
        "<script src",
        "<link ",
        "@import",
        "src=\"http",
        "href=\"http",
        "url(http",
        "<iframe",
    ] {
        assert!(
            !html.contains(forbidden),
            "self-contained HTML must not contain {forbidden:?}"
        );
    }
    assert_eq!(
        html.matches("<script").count(),
        2,
        "expected exactly one data script and one inline script"
    );
}

/// Section ids in rendered document order, extracted from the HTML.
fn section_ids(html: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut rest = html;
    while let Some(position) = rest.find("<section id=\"") {
        let after = &rest[position + "<section id=\"".len()..];
        let end = after.find('"').expect("section id terminator");
        ids.push(after[..end].to_owned());
        rest = &after[end..];
    }
    ids
}

/// Visible text of a fragment with tags stripped (for table headers).
fn strip_tags(value: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for character in value.chars() {
        match character {
            '<' => inside = true,
            '>' if inside => inside = false,
            _ if !inside => out.push(character),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Evidence table column headers in rendered order, extracted from the HTML.
fn evidence_columns(html: &str) -> Vec<String> {
    let table = html
        .split("id=\"evidence-table\"")
        .nth(1)
        .expect("evidence table");
    let head = table
        .split("<thead>")
        .nth(1)
        .expect("evidence thead")
        .split("</thead>")
        .next()
        .expect("evidence thead end");
    head.split("<th ")
        .skip(1)
        .filter_map(|chunk| {
            let cell = chunk.split("</th>").next()?;
            let content = cell.split_once('>')?.1;
            Some(strip_tags(content))
        })
        .collect()
}

fn outline(html: &str, data: &Value) -> String {
    let mut out = String::new();
    writeln!(out, "sections:{}", section_ids(html).join(",")).expect("outline");
    writeln!(out, "columns:{}", evidence_columns(html).join(",")).expect("outline");
    for row in data["rows"].as_array().expect("rows") {
        let citation = match (
            row["file"].as_str(),
            row["start_line"].as_u64(),
            row["end_line"].as_u64(),
        ) {
            (Some(file), Some(start), Some(end)) => format!("{file}:{start}-{end}"),
            (Some(file), _, _) => file.to_owned(),
            _ => "-".to_owned(),
        };
        writeln!(
            out,
            "row:{}|{}|{}|{}|{}|{}|{}",
            row["source"].as_str().unwrap_or("-"),
            row["grade"].as_str().unwrap_or("-"),
            row["pointer"].as_str().unwrap_or("-"),
            row["element_kind"].as_str().unwrap_or("-"),
            row["task_id"].as_str().unwrap_or("-"),
            row["status"].as_str().unwrap_or("-"),
            citation
        )
        .expect("outline");
    }
    for facet in ["grades", "kinds", "statuses"] {
        let entries: Vec<String> = data["facets"][facet]
            .as_object()
            .expect("facet")
            .iter()
            .map(|(key, count)| format!("{key}={}", count.as_u64().unwrap_or(0)))
            .collect();
        writeln!(out, "facet.{facet}:{}", entries.join(",")).expect("outline");
    }
    for task in data["tasks"].as_array().expect("tasks") {
        let grades: Vec<String> = task["grades"]
            .as_object()
            .expect("task grades")
            .iter()
            .map(|(key, count)| format!("{key}={}", count.as_u64().unwrap_or(0)))
            .collect();
        writeln!(
            out,
            "task:{}|{}|{}|kept={}|dropped={}|grades={}",
            task["id"].as_str().unwrap_or("-"),
            task["kind"].as_str().unwrap_or("-"),
            task["status"].as_str().unwrap_or("-"),
            task["kept"].as_u64().unwrap_or(0),
            task["dropped"].as_u64().unwrap_or(0),
            grades.join(",")
        )
        .expect("outline");
    }
    out
}

#[test]
fn report_html_embeds_kept_dropped_observed_inferred_evidence() {
    let (_dir, repo) = seeded_workspace();
    let html_path = repo.join("report.html");
    let output = run_args([
        "report",
        "--repo",
        repo_str(&repo),
        "--html",
        repo_str(&html_path),
    ]);
    assert!(
        output.status.success(),
        "report --html failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let html = fs::read_to_string(&html_path).expect("read report.html");
    assert_self_contained(&html);
    assert!(html.contains("id=\"filter-path\""), "path filter missing");

    // No payload escapes as markup.
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "raw XSS payload"
    );
    assert!(!html.contains("<img src=x"), "raw XSS pointer");
    assert!(
        html.contains("src/&lt;script&gt;alert(1)&lt;/script&gt;.rs"),
        "dropped citation file name is escaped in the table"
    );

    let data = embedded_json(&html);

    // Kept, dropped, observed, and inferred rows are all present.
    let grades = data["facets"]["grades"].as_object().expect("grade facets");
    for grade in ["static", "cited", "inferred", "observed", "dropped"] {
        assert!(
            grades.contains_key(grade),
            "missing grade {grade}: {grades:?}"
        );
    }
    let rows = data["rows"].as_array().expect("rows");
    assert!(rows.iter().any(|row| row["source"] == json!("dropped")));
    assert!(rows.iter().any(|row| row["grade"] == json!("observed:2")));
    assert!(rows.iter().any(|row| row["grade"] == json!("inferred")));
    assert!(rows.iter().any(|row| {
        row["pointer"]
            .as_str()
            .is_some_and(|pointer| pointer.contains("evil<img src=x"))
    }));

    // Untrusted descriptions round-trip as data, never as markup.
    let descriptions = data["descriptions"].as_object().expect("descriptions");
    assert!(
        descriptions.values().any(|description| description
            .as_str()
            .is_some_and(|text| text.contains("<script>alert(1)</script>")
                && text.contains('"')
                && text.contains("世界"))),
        "{descriptions:?}"
    );

    // $ref navigation edges come from the verified route draft.
    let refs = data["refs"].as_array().expect("refs");
    assert!(
        refs.iter()
            .any(|edge| edge["to"] == json!("/components/schemas/RunSummary")),
        "{refs:?}"
    );

    // Explain-like details: the requeue carries its chain, the completeness
    // rows are embedded, and kept rows carry their citation snippet.
    let requeues = data["requeues"].as_array().expect("requeues");
    let requeue = requeues
        .iter()
        .find(|requeue| requeue["task_id"] == json!("requeue:RunSummary"))
        .expect("requeue:RunSummary provenance");
    assert_eq!(requeue["reason"], json!("type-mismatch"));
    assert!(
        requeue["chain"]
            .as_array()
            .expect("chain")
            .contains(&json!("schema:RunSummary")),
        "{requeue}"
    );
    assert!(
        !data["summary"]["completeness"]["rows"]
            .as_array()
            .expect("completeness rows")
            .is_empty(),
        "completeness rows missing from the embedded report"
    );
    assert!(
        rows.iter()
            .any(|row| row["source"] == json!("kept") && row["snippet"].is_string()),
        "kept rows should carry citation snippets"
    );
    // Observed schema evidence is attributed to the route that $refs it.
    let observed_schema = rows
        .iter()
        .find(|row| row["pointer"] == json!("/components/schemas/RunSummary/properties/id"))
        .expect("observed schema property");
    assert_eq!(observed_schema["grade"], json!("observed:1"));
    assert_eq!(
        observed_schema["observed_runs"][0]["steps"],
        json!(["get-api-runs"]),
        "{observed_schema}"
    );

    // Human report still prints when HTML goes to a file.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("route coverage:"), "{stdout}");

    // Deterministic: a second render is byte-identical.
    let second = repo.join("report-2.html");
    let again = run_args([
        "report",
        "--repo",
        repo_str(&repo),
        "--html",
        repo_str(&second),
    ]);
    assert!(again.status.success());
    assert_eq!(
        html,
        fs::read_to_string(&second).expect("second report"),
        "HTML output must be deterministic"
    );
}

#[test]
fn report_html_outline_matches_committed_snapshot() {
    let (_dir, repo) = seeded_workspace();
    let html_path = repo.join("report.html");
    let output = run_args([
        "report",
        "--repo",
        repo_str(&repo),
        "--html",
        repo_str(&html_path),
    ]);
    assert!(output.status.success());
    let html = fs::read_to_string(&html_path).expect("read report.html");
    let data = embedded_json(&html);
    let actual = outline(&html, &data);
    let snapshot =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/issue116/expected-outline.txt");
    if std::env::var_os("NASCA_UPDATE_SNAPSHOTS").is_some() {
        fs::create_dir_all(snapshot.parent().expect("snapshot dir")).expect("create snapshot dir");
        fs::write(&snapshot, &actual).expect("write snapshot");
    }
    let expected = fs::read_to_string(&snapshot).unwrap_or_else(|error| {
        panic!(
            "read {}: {error}; regenerate with NASCA_UPDATE_SNAPSHOTS=1 cargo test --test issue116",
            snapshot.display()
        )
    });
    assert_eq!(
        actual, expected,
        "explorer outline drifted; regenerate with NASCA_UPDATE_SNAPSHOTS=1"
    );
}

#[test]
fn report_html_stdout_default_path_and_conflicts() {
    let (_dir, repo) = write_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    assert!(init.status.success());

    // `--html -` writes only the HTML to stdout and suppresses the report.
    let stdout = run_args(["report", "--repo", repo_str(&repo), "--html", "-"]);
    assert!(
        stdout.status.success(),
        "{}",
        String::from_utf8_lossy(&stdout.stderr)
    );
    let html = String::from_utf8_lossy(&stdout.stdout);
    assert!(
        html.starts_with("<!DOCTYPE html>"),
        "{}",
        &html[..80.min(html.len())]
    );
    assert!(
        !html.contains("route coverage:"),
        "ordinary report leaked to stdout"
    );
    assert_self_contained(&html);
    assert!(html.contains("id=\"filter-path\""), "path filter missing");
    let data = embedded_json(&html);
    assert_eq!(data["rows"], json!([]));
    assert_eq!(data["tasks"], json!([]));
    assert_eq!(data["requeues"], json!([]));

    // Bare `--html` writes the documented default file under the repo root.
    let output = run_args(["report", "--repo", repo_str(&repo), "--html"]);
    assert!(output.status.success());
    let default_path = repo.join("nasca-report.html");
    assert!(default_path.exists(), "default output missing");
    let default_html = fs::read_to_string(&default_path).expect("default report");
    assert_self_contained(&default_html);

    // `--html -` owns stdout, so `--json` and `--sarif -` are rejected.
    let conflict = run_args(["report", "--repo", repo_str(&repo), "--json", "--html", "-"]);
    assert_eq!(conflict.status.code(), Some(1));
    let error = parse_stderr_json(&conflict);
    assert_eq!(error["error"]["code"], json!("invalid_arguments"));
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--json and --html -")),
        "{error}"
    );

    let sarif_conflict = run_args([
        "report",
        "--repo",
        repo_str(&repo),
        "--sarif",
        "-",
        "--html",
        "-",
    ]);
    assert_eq!(sarif_conflict.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&sarif_conflict.stderr);
    assert!(
        stderr.contains("--sarif - and --html - both write to stdout"),
        "{stderr}"
    );
}

#[test]
fn report_html_json_report_still_prints_when_html_is_a_file() {
    let (_dir, repo) = seeded_workspace();
    let html_path = repo.join("nested/report.html");
    let output = run_args([
        "report",
        "--repo",
        repo_str(&repo),
        "--json",
        "--html",
        repo_str(&html_path),
    ]);
    assert!(output.status.success());
    let report = parse_stdout_json(&output);
    assert_eq!(
        report["route_coverage"]["total"],
        report["route_coverage"]["done"].as_u64().unwrap_or(0)
            + report["route_coverage"]["pending"].as_u64().unwrap_or(0)
            + report["route_coverage"]["claimed"].as_u64().unwrap_or(0)
            + report["route_coverage"]["excluded"].as_u64().unwrap_or(0)
    );
    assert!(html_path.exists(), "nested HTML output missing");

    // The embedded facets agree with the JSON report's evidence mix.
    let html = fs::read_to_string(&html_path).expect("read nested report");
    let data = embedded_json(&html);
    let grades: BTreeMap<String, u64> = data["facets"]["grades"]
        .as_object()
        .expect("grades")
        .iter()
        .map(|(key, value)| (key.clone(), value.as_u64().unwrap_or(0)))
        .collect();
    let mix = &report["evidence_mix"];
    assert_eq!(
        grades.get("static").copied().unwrap_or(0),
        mix["static"].as_u64().unwrap_or(0)
    );
    assert_eq!(
        grades.get("cited").copied().unwrap_or(0),
        mix["cited"].as_u64().unwrap_or(0)
    );
    assert_eq!(
        grades.get("inferred").copied().unwrap_or(0),
        mix["inferred"].as_u64().unwrap_or(0)
    );
    assert_eq!(
        grades.get("observed").copied().unwrap_or(0),
        mix["observed"].as_u64().unwrap_or(0)
    );
}
