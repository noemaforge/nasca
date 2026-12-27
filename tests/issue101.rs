//! End-to-end tests for issue #101: report-only semantic consistency checks
//! (nullability, renames, status codes, request/response swaps) and their
//! integration with the report/requeue machinery.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use nasca::adapters::AdapterProperty;
use nasca::app::{
    App, FINDING_NULLABILITY_MISMATCH, FINDING_RENAME_MISMATCH, FINDING_REQUEST_RESPONSE_SWAP,
    FINDING_STATUS_CODE_MISMATCH, RequeuePayload, SemanticCheckKind, SemanticFinding, SubmitResult,
    TaskPayload,
};
use nasca::core::fragment::PropertyDraft;
use nasca::io::store::{TaskKind, TaskStatus};
use serde_json::{Value, json};
use tempfile::tempdir;

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.7"
serde = { version = "1", features = ["derive"] }
"#;

const NULLABLE_SOURCE: &str = r#"use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Settings {
    pub name: String,
    pub maybe: Option<u32>,
}
"#;

const RENAMED_SOURCE: &str = r#"use serde::Serialize;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
}
"#;

const ROUTES_SOURCE: &str = r#"use axum::{extract::Path, http::StatusCode, routing::{get, post}, Json, Router};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateRun {
    pub seed: u64,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs", post(create_run))
}

async fn get_run(Path(id): Path<String>) -> Result<Json<RunSummary>, StatusCode> {
    if true {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(RunSummary { id: "x".to_owned() }))
}

async fn create_run(Json(req): Json<RunSummary>) -> Json<RunSummary> {
    Json(req)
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

fn rust_repo(source: &str) -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/domain.rs", source)])
}

fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", ROUTES_SOURCE)])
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

/// Build a `deterministic_static` schema fragment from `(property, type,
/// required, nullable, citation needle)` rows.
fn schema_fragment(
    source: &str,
    file: &str,
    name: &str,
    declaration_needle: &str,
    properties: &[(&str, &str, bool, bool, &str)],
) -> String {
    let mut props = serde_json::Map::new();
    for (property, schema_type, required, nullable, needle) in properties {
        let mut value = json!({
            "schema_type": schema_type,
            "required": required,
            "citation": citation(source, file, needle),
        });
        if *nullable {
            value["nullable"] = json!(true);
        }
        props.insert((*property).to_owned(), value);
    }
    json!({
        "kind": "schema",
        "task_id": format!("schema:{name}"),
        "name": name,
        "source_kind": "deterministic_static",
        "citation": citation(source, file, declaration_needle),
        "properties": props,
    })
    .to_string()
}

fn discover_and_claim_schema(app: &mut App, name: &str) -> String {
    app.discover_with_options(
        &[],
        nasca::app::DiscoverOptions::new().with_schemas(nasca::app::SchemaSelection::All),
    )
    .expect("discover");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schemas");
    assert!(
        batch
            .tasks
            .iter()
            .any(|task| task.task_id == format!("schema:{name}")),
        "schema task {name} not claimed: {:?}",
        batch.tasks
    );
    batch.claim_id
}

fn claim_route(app: &mut App, task_id: &str) -> String {
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    assert!(
        batch.tasks.iter().any(|task| task.task_id == task_id),
        "route task {task_id} not claimed: {:?}",
        batch.tasks
    );
    batch.claim_id
}

fn requeue_payload(app: &App, task_id: &str) -> RequeuePayload {
    let task = app
        .store()
        .expect("store")
        .get_task(task_id)
        .expect("get task")
        .unwrap_or_else(|| panic!("missing task {task_id}"));
    match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    }
}

fn kinds(result: &SubmitResult) -> Vec<&'static str> {
    result
        .semantic_findings
        .iter()
        .map(|finding| finding.kind.as_str())
        .collect()
}

fn route_fragment(
    source: &str,
    path: &str,
    handler_needle: &str,
    request: Option<Value>,
    responses: Value,
) -> Value {
    let mut value = json!({
        "kind": "route",
        "task_id": format!("route:GET {path}"),
        "method": "GET",
        "path": path,
        "transport": "http",
        "operation_citation": citation(source, "src/server.rs", &format!(".route(\"{path}\"")),
        "handler_citation": citation(source, "src/server.rs", handler_needle),
        "parameters": [
            {
                "name": "id",
                "in": "path",
                "required": true,
                "schema_type": "string",
                "citation": citation(source, "src/server.rs", "async fn get_run"),
            }
        ],
        "responses": responses,
    });
    if let Some(request) = request {
        value["request_body"] = request;
    }
    value
}

#[test]
fn option_drafted_non_nullable_produces_finding_requeue_and_report_count() {
    let (_dir, repo) = rust_repo(NULLABLE_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Settings");
    let payload = schema_fragment(
        NULLABLE_SOURCE,
        "src/domain.rs",
        "Settings",
        "pub struct Settings {",
        &[
            ("name", "string", true, false, "pub name: String,"),
            ("maybe", "integer", false, false, "pub maybe: Option<u32>,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(kinds(&submitted), vec![FINDING_NULLABILITY_MISMATCH]);

    let requeue = requeue_payload(&app, "requeue:Settings");
    assert_eq!(requeue.reason, FINDING_NULLABILITY_MISMATCH);
    assert_eq!(
        requeue.hygiene_finding.as_deref(),
        Some(FINDING_NULLABILITY_MISMATCH)
    );
    assert_eq!(
        requeue.pointer.as_deref(),
        Some("/components/schemas/Settings/properties/maybe")
    );

    let report = app.report().expect("report");
    assert_eq!(report.semantic_findings.total, 1);
    assert_eq!(
        report
            .semantic_findings
            .by_kind
            .get(FINDING_NULLABILITY_MISMATCH),
        Some(&1)
    );
    assert_eq!(
        report.semantic_findings.by_task.get("schema:Settings"),
        Some(&1)
    );
    assert_eq!(
        report.semantic_findings.examples,
        submitted.semantic_findings
    );

    let findings = app.semantic_hygiene_findings().expect("hygiene findings");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, FINDING_NULLABILITY_MISMATCH);
}

#[test]
fn correctly_nullable_draft_produces_no_finding() {
    let (_dir, repo) = rust_repo(NULLABLE_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Settings");
    let payload = schema_fragment(
        NULLABLE_SOURCE,
        "src/domain.rs",
        "Settings",
        "pub struct Settings {",
        &[
            ("name", "string", true, false, "pub name: String,"),
            ("maybe", "integer", false, true, "pub maybe: Option<u32>,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert!(submitted.semantic_findings.is_empty(), "{submitted:?}");
    assert_eq!(app.report().expect("report").semantic_findings.total, 0);

    // The drafted nullability reaches the emitted document as a JSON Schema
    // 2020-12 type array, never the OpenAPI 3.0 `nullable` keyword.
    let assembled = app.assemble(false).expect("assemble");
    let spec: Value = serde_yaml_ng::from_str(&assembled.yaml).expect("yaml parses");
    assert_eq!(
        spec["components"]["schemas"]["Settings"]["properties"]["maybe"]["type"],
        json!(["integer", "null"])
    );
    assert_eq!(
        spec["components"]["schemas"]["Settings"]["properties"]["name"]["type"],
        json!("string")
    );
    assert!(!assembled.yaml.contains("nullable:"));
}

#[test]
fn declaration_name_instead_of_wire_name_produces_rename_finding() {
    let (_dir, repo) = rust_repo(RENAMED_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");
    let payload = schema_fragment(
        RENAMED_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[("run_id", "string", true, false, "pub run_id: String,")],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(kinds(&submitted), vec![FINDING_RENAME_MISMATCH]);
    let finding = &submitted.semantic_findings[0];
    assert_eq!(finding.expected.as_deref(), Some("runId"));
    assert_eq!(finding.observed.as_deref(), Some("run_id"));

    let requeue = requeue_payload(&app, "requeue:RunSummary");
    assert_eq!(requeue.reason, FINDING_RENAME_MISMATCH);
    let report = app.report().expect("report");
    assert_eq!(report.semantic_findings.total, 1);
    assert_eq!(
        report
            .semantic_findings
            .by_kind
            .get(FINDING_RENAME_MISMATCH),
        Some(&1)
    );
}

#[test]
fn correct_wire_name_with_rename_all_produces_no_finding() {
    let (_dir, repo) = rust_repo(RENAMED_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");
    let payload = schema_fragment(
        RENAMED_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[("runId", "string", true, false, "pub run_id: String,")],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert!(submitted.semantic_findings.is_empty(), "{submitted:?}");
}

#[test]
fn undocumented_handler_status_produces_status_finding_and_requeue() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim_id = claim_route(&mut app, "route:GET /api/runs/{id}");
    let payload = route_fragment(
        ROUTES_SOURCE,
        "/api/runs/{id}",
        "async fn get_run",
        None,
        json!({
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(ROUTES_SOURCE, "src/server.rs", "Ok(Json(RunSummary"),
            }
        }),
    );
    let submitted = app
        .submit(&claim_id, &payload.to_string())
        .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    let status: Vec<&SemanticFinding> = submitted
        .semantic_findings
        .iter()
        .filter(|finding| finding.kind == SemanticCheckKind::StatusCodeMismatch)
        .collect();
    assert_eq!(status.len(), 1, "{submitted:?}");
    assert_eq!(status[0].expected.as_deref(), Some("404"));
    assert_eq!(
        status[0].pointer,
        "/paths/GET ~1api~1runs~1{id}/responses/404"
    );

    let requeue = requeue_payload(&app, "requeue:GET /api/runs/{id}");
    assert_eq!(requeue.reason, FINDING_STATUS_CODE_MISMATCH);
    let report = app.report().expect("report");
    assert_eq!(report.semantic_findings.total, 1);
    assert_eq!(
        report
            .semantic_findings
            .by_kind
            .get(FINDING_STATUS_CODE_MISMATCH),
        Some(&1)
    );
}

#[test]
fn matching_status_draft_produces_no_finding() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim_id = claim_route(&mut app, "route:GET /api/runs/{id}");
    let payload = route_fragment(
        ROUTES_SOURCE,
        "/api/runs/{id}",
        "async fn get_run",
        None,
        json!({
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(ROUTES_SOURCE, "src/server.rs", "Ok(Json(RunSummary"),
            },
            "404": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(ROUTES_SOURCE, "src/server.rs", "StatusCode::NOT_FOUND"),
            }
        }),
    );
    let submitted = app
        .submit(&claim_id, &payload.to_string())
        .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert!(submitted.semantic_findings.is_empty(), "{submitted:?}");
}

#[test]
fn request_body_reusing_response_schema_produces_swap_finding() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim_id = claim_route(&mut app, "route:POST /api/runs");
    let payload = json!({
        "kind": "route",
        "task_id": "route:POST /api/runs",
        "method": "POST",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation(ROUTES_SOURCE, "src/server.rs", ".route(\"/api/runs\", post(create_run))"),
        "handler_citation": citation(ROUTES_SOURCE, "src/server.rs", "async fn create_run"),
        "parameters": [],
        "request_body": {
            "content_type": "application/json",
            "schema_ref": "RunSummary",
            "citation": citation(ROUTES_SOURCE, "src/server.rs", "async fn create_run"),
        },
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(ROUTES_SOURCE, "src/server.rs", "async fn create_run"),
            }
        }
    });
    let submitted = app
        .submit(&claim_id, &payload.to_string())
        .expect("submit route");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(kinds(&submitted), vec![FINDING_REQUEST_RESPONSE_SWAP]);
    assert_eq!(
        submitted.semantic_findings[0].pointer,
        "/paths/POST ~1api~1runs/requestBody"
    );
    let requeue = requeue_payload(&app, "requeue:POST /api/runs");
    assert_eq!(requeue.reason, FINDING_REQUEST_RESPONSE_SWAP);
    let report = app.report().expect("report");
    assert_eq!(report.semantic_findings.total, 1);
    assert_eq!(
        report
            .semantic_findings
            .by_kind
            .get(FINDING_REQUEST_RESPONSE_SWAP),
        Some(&1)
    );
}

#[test]
fn correct_request_and_response_schemas_produce_no_swap_finding() {
    let payload = json!({
        "kind": "route",
        "task_id": "route:POST /api/runs",
        "method": "POST",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": citation(ROUTES_SOURCE, "src/server.rs", ".route(\"/api/runs\", post(create_run))"),
        "handler_citation": citation(ROUTES_SOURCE, "src/server.rs", "async fn create_run"),
        "parameters": [],
        "request_body": {
            "content_type": "application/json",
            "schema_ref": "CreateRun",
            "citation": citation(ROUTES_SOURCE, "src/server.rs", "Json(req): Json<RunSummary>"),
        },
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": citation(ROUTES_SOURCE, "src/server.rs", "async fn create_run"),
            }
        }
    });
    // Swap findings are about direction, not anchoring, so check the pure
    // derivation over the parsed fragment.
    let route: nasca::core::fragment::DraftFragment =
        serde_json::from_value(payload).expect("parse route");
    let nasca::core::fragment::DraftFragment::Route(route) = route else {
        panic!("expected route");
    };
    let derives = BTreeMap::from([
        (
            "CreateRun".to_owned(),
            nasca::semantic_checks::DeriveShape::DeserializeOnly,
        ),
        (
            "RunSummary".to_owned(),
            nasca::semantic_checks::DeriveShape::SerializeOnly,
        ),
    ]);
    assert!(nasca::semantic_checks::derive_swap_findings(&route, &derives).is_empty());
}

#[test]
fn semantic_findings_are_deterministic() {
    let (_dir, repo) = rust_repo(RENAMED_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");
    let payload = schema_fragment(
        RENAMED_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[("run_id", "string", true, false, "pub run_id: String,")],
    );
    let first = app.submit(&claim_id, &payload).expect("submit");
    let report_first = app.report().expect("report");
    let report_second = app.report().expect("report");
    assert_eq!(
        report_first.semantic_findings,
        report_second.semantic_findings
    );
    assert_eq!(
        first.semantic_findings,
        report_first.semantic_findings.examples
    );
}

#[test]
fn property_nullable_field_is_serde_backward_compatible_and_omitted_when_false() {
    let old = json!({
        "schema_type": "string",
        "required": true,
        "citation": {
            "file": "src/domain.rs",
            "start_line": 1,
            "end_line": 1,
            "snippet": "pub name: String,"
        }
    });
    let property: PropertyDraft = serde_json::from_value(old).expect("old property parses");
    assert!(!property.nullable);
    let value = serde_json::to_value(&property).expect("serialize");
    assert!(value.get("nullable").is_none(), "{value}");

    let mut nullable = property;
    nullable.nullable = true;
    let value = serde_json::to_value(&nullable).expect("serialize");
    assert_eq!(value["nullable"], json!(true));

    let old_metadata = json!({
        "rust_name": "run_id",
        "wire_name": "runId",
        "schema_type": "string",
        "required": true
    });
    let metadata: AdapterProperty =
        serde_json::from_value(old_metadata).expect("old metadata parses");
    assert_eq!(
        metadata.nullable, None,
        "old metadata is unknown, not false"
    );
}

#[test]
fn submit_result_semantic_findings_field_is_serde_backward_compatible() {
    let empty = SubmitResult {
        task_id: "schema:RunSummary".to_owned(),
        claim_id: "claim".to_owned(),
        kind: nasca::core::fragment::FragmentKind::Schema,
        target_key: "RunSummary".to_owned(),
        proposed: 1,
        kept: 1,
        dropped: 0,
        task_status: "done".to_owned(),
        lease_expires_at: "1970-01-01T00:00:00Z".to_owned(),
        kept_elements: Vec::new(),
        drops: Vec::new(),
        type_mismatches: Vec::new(),
        semantic_findings: Vec::new(),
    };
    let value = serde_json::to_value(&empty).expect("serialize empty");
    assert!(value.get("semantic_findings").is_none(), "{value}");
    let decoded: SubmitResult = serde_json::from_value(value).expect("old result parses");
    assert!(decoded.semantic_findings.is_empty());
}

#[test]
fn path_parameter_enforcement_regression() {
    // #99 owns enforcement; this pins that a template variable without an
    // `in: path` parameter is still reported after the #101 additions.
    use nasca::core::discovery::{Method, Transport};
    use nasca::core::fragment::{Citation, RouteFragment};
    use nasca::path_parameters::{PathParameterIssueKind, check_path_parameters};

    let citation = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: ".route(\"/api/runs/{id}\", get(get_run))".to_owned(),
    };
    let route = RouteFragment {
        task_id: "route:GET /api/runs/{id}".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs/{id}".to_owned(),
        transport: Transport::Http,
        operation_citation: citation.clone(),
        handler_citation: citation,
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            nasca::core::fragment::ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: Citation {
                    file: "src/server.rs".to_owned(),
                    start_line: 2,
                    end_line: 2,
                    snippet: "Json(ok)".to_owned(),
                },
                description: None,
            },
        )]),
    };
    let template = nasca::core::path_template::normalize_path_template(&route.path);
    let issues = check_path_parameters(&route, &template);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].kind, PathParameterIssueKind::Missing);
}

#[test]
fn semantic_finding_serde_roundtrips() {
    let finding = SemanticFinding {
        kind: SemanticCheckKind::NullabilityMismatch,
        confidence: nasca::semantic_checks::Confidence::Error,
        task_id: "schema:S".to_owned(),
        target_key: "S".to_owned(),
        pointer: "/components/schemas/S/properties/maybe".to_owned(),
        element_kind: "requestField".to_owned(),
        detail: "detail".to_owned(),
        expected: Some("nullable".to_owned()),
        observed: Some("non-nullable".to_owned()),
    };
    let value = serde_json::to_value(&finding).expect("serialize");
    assert_eq!(value["kind"], json!("nullability-mismatch"));
    assert_eq!(value["confidence"], json!("error"));
    let decoded: SemanticFinding = serde_json::from_value(value).expect("deserialize");
    assert_eq!(decoded, finding);
    // Old consumers do not know the field; absent optional evidence parses.
    let mut old = serde_json::to_value(&finding).expect("serialize");
    old.as_object_mut().expect("object").remove("expected");
    old.as_object_mut().expect("object").remove("observed");
    let decoded: SemanticFinding = serde_json::from_value(old).expect("old finding parses");
    assert_eq!(decoded.expected, None);
}

#[test]
fn task_status_after_finding_submission_is_still_done() {
    // Report-only: the canonical submission completes even when it produces
    // a finding, and the requeue row carries the follow-up work.
    let (_dir, repo) = rust_repo(NULLABLE_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Settings");
    let payload = schema_fragment(
        NULLABLE_SOURCE,
        "src/domain.rs",
        "Settings",
        "pub struct Settings {",
        &[("maybe", "integer", false, false, "pub maybe: Option<u32>,")],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.task_status, "done");
    let canonical = app
        .store()
        .expect("store")
        .get_task("schema:Settings")
        .expect("get task")
        .expect("row");
    assert_eq!(canonical.status, TaskStatus::Done);
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:Settings")
        .expect("get requeue")
        .expect("row");
    assert_eq!(requeue.status, TaskStatus::Pending);
}

#[test]
fn check_includes_semantic_findings() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, repo) = rust_repo(NULLABLE_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Settings");
    let payload = schema_fragment(
        NULLABLE_SOURCE,
        "src/domain.rs",
        "Settings",
        "pub struct Settings {",
        &[("maybe", "integer", false, false, "pub maybe: Option<u32>,")],
    );
    app.submit(&claim_id, &payload).expect("submit");

    fs::write(repo.join("openapi.yaml"), "openapi: 3.1.0\n").expect("write spec");
    let stub = repo.join("vimanam-stub");
    fs::write(
        &stub,
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  echo "Usage: vimanam surface <FILE>"
  exit 0
fi
if [ "$1" = "surface" ]; then
  printf '%s' '{"schema_version":2,"generator":{"name":"vimanam","version":"2.7.0"},"file_sha256":"abc","contract":{"format":"openapi","title":"T","version":"1","entities":[]}}'
  exit 0
fi
exit 2
"#,
    )
    .expect("write stub");
    let mut permissions = fs::metadata(&stub).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&stub, permissions).expect("chmod stub");

    let result = app
        .check(&nasca::io::vimanam::VimanamOptions::default().with_binary(&stub))
        .expect("check");
    assert!(
        result.findings.iter().any(|finding| {
            finding.kind == FINDING_NULLABILITY_MISMATCH
                && finding.task_id == "schema:Settings"
                && finding.pointer == "/components/schemas/Settings/properties/maybe"
        }),
        "expected nullability-mismatch finding, got {:?}",
        result.findings
    );
}

const PYTHON_SOURCE: &str = r#"import aiohttp
from homeassistant.components.http import HomeAssistantView
from typing import Optional, TypedDict


class Prefs(TypedDict):
    host: str
    timeout: Optional[float]
"#;

const EXPRESS_TYPES_SOURCE: &str = r#"import type { Request, Response } from 'express';

export interface Product {
  name: string;
  age: number | null;
  discount?: number | undefined;
}
"#;

const EXPRESS_ROUTES_SOURCE: &str = r#"import express from 'express';
import type { Request, Response } from 'express';

const app = express();

app.get('/api/items/:id', (req: Request, res: Response) => {
  if (!req.params.id) {
    return res.status(404).json({ error: 'missing' });
  }
  res.json({ id: req.params.id });
});
"#;

fn submit_prefs(properties: &[(&str, &str, bool, bool, &str)]) -> SubmitResult {
    let (_dir, repo) = write_repo(&[("components/schema.py", PYTHON_SOURCE)]);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Prefs");
    let payload = schema_fragment(
        PYTHON_SOURCE,
        "components/schema.py",
        "Prefs",
        "class Prefs(TypedDict):",
        properties,
    );
    app.submit(&claim_id, &payload).expect("submit")
}

#[test]
fn python_optional_nullability_is_compared() {
    let submitted = submit_prefs(&[
        ("host", "string", true, false, "host: str"),
        ("timeout", "number", true, false, "timeout: Optional[float]"),
    ]);
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(kinds(&submitted), vec![FINDING_NULLABILITY_MISMATCH]);
    assert_eq!(
        submitted.semantic_findings[0].observed.as_deref(),
        Some("non-nullable")
    );

    // A correctly nullable draft produces nothing for the same property.
    let submitted = submit_prefs(&[
        ("host", "string", true, false, "host: str"),
        ("timeout", "number", true, true, "timeout: Optional[float]"),
    ]);
    assert!(submitted.semantic_findings.is_empty(), "{submitted:?}");
}

#[test]
fn python_renamed_property_is_a_review_rename_finding() {
    // The renamed property has no citable token, so the gate drops it and
    // the rename check explains why (review confidence without metadata).
    let submitted = submit_prefs(&[(
        "timeout_ms",
        "number",
        true,
        true,
        "timeout: Optional[float]",
    )]);
    let rename = submitted
        .semantic_findings
        .iter()
        .find(|finding| finding.kind.as_str() == FINDING_RENAME_MISMATCH)
        .unwrap_or_else(|| panic!("no rename finding: {submitted:?}"));
    assert_eq!(rename.expected.as_deref(), Some("timeout"));
    assert_eq!(
        rename.confidence,
        nasca::semantic_checks::Confidence::Review
    );
}

fn submit_product(properties: &[(&str, &str, bool, bool, &str)]) -> SubmitResult {
    let (_dir, repo) = write_repo(&[("src/types.ts", EXPRESS_TYPES_SOURCE)]);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Product");
    let payload = schema_fragment(
        EXPRESS_TYPES_SOURCE,
        "src/types.ts",
        "Product",
        "export interface Product {",
        properties,
    );
    app.submit(&claim_id, &payload).expect("submit")
}

#[test]
fn express_nullable_union_is_compared() {
    let submitted = submit_product(&[
        ("name", "string", true, false, "name: string;"),
        ("age", "number", false, false, "age: number | null;"),
        (
            "discount",
            "number",
            false,
            false,
            "discount?: number | undefined;",
        ),
    ]);
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(kinds(&submitted), vec![FINDING_NULLABILITY_MISMATCH]);
    assert_eq!(
        submitted.semantic_findings[0].pointer,
        "/components/schemas/Product/properties/age"
    );

    // `undefined` is optionality, not nullability; agreeing on `null` is
    // clean.
    let submitted = submit_product(&[
        ("name", "string", true, false, "name: string;"),
        ("age", "number", false, true, "age: number | null;"),
        (
            "discount",
            "number",
            false,
            false,
            "discount?: number | undefined;",
        ),
    ]);
    assert!(submitted.semantic_findings.is_empty(), "{submitted:?}");
}

#[test]
fn express_interface_property_types_are_compared_by_type_mismatch() {
    let submitted = submit_product(&[("name", "integer", true, false, "name: string;")]);
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert!(
        submitted
            .type_mismatches
            .iter()
            .any(|mismatch| mismatch.property == "name"),
        "{submitted:?}"
    );
}

#[test]
fn express_handler_status_is_compared() {
    let (_dir, repo) = write_repo(&[
        ("package.json", r#"{"dependencies":{"express":"^4.0.0"}}"#),
        ("src/app.js", EXPRESS_ROUTES_SOURCE),
    ]);
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim_id = claim_route(&mut app, "route:GET /api/items/:id");
    let payload = json!({
        "kind": "route",
        "task_id": "route:GET /api/items/:id",
        "method": "GET",
        "path": "/api/items/:id",
        "transport": "http",
        "operation_citation": citation(EXPRESS_ROUTES_SOURCE, "src/app.js", "app.get('/api/items/:id'"),
        "handler_citation": citation(EXPRESS_ROUTES_SOURCE, "src/app.js", "app.get('/api/items/:id'"),
        "parameters": [
            {
                "name": "id",
                "in": "path",
                "required": true,
                "schema_type": "string",
                "citation": citation(EXPRESS_ROUTES_SOURCE, "src/app.js", "if (!req.params.id)"),
            }
        ],
        "responses": {
            "200": {
                "content_type": "application/json",
                "citation": citation(EXPRESS_ROUTES_SOURCE, "src/app.js", "res.json({ id: req.params.id })"),
            }
        }
    });
    let submitted = app.submit(&claim_id, &payload.to_string()).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    let status = submitted
        .semantic_findings
        .iter()
        .find(|finding| {
            finding.kind == SemanticCheckKind::StatusCodeMismatch
                && finding.expected.as_deref() == Some("404")
        })
        .unwrap_or_else(|| panic!("no 404 status finding: {submitted:?}"));
    assert_eq!(status.confidence, nasca::semantic_checks::Confidence::Error);
}
