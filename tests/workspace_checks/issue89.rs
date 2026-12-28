//! End-to-end tests for issue #89 Phase 1: report-only schema type mismatch
//! hygiene findings.

use crate::harness::write_repo;
use std::fs;
use std::path::PathBuf;

use nasca::app::{
    App, FINDING_TYPE_MISMATCH, RequeuePayload, SubmitResult, TaskPayload, TypeMismatch,
};
use nasca::io::store::{Task, TaskKind, TaskStatus};
use nasca::io::vimanam::VimanamOptions;
use serde_json::{Value, json};

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const SUMMARY_SOURCE: &str = r#"use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
    pub seed: u64,
}
"#;

const MAPPING_SOURCE: &str = r#"use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Serialize)]
pub struct Mapped {
    pub tags: Vec<String>,
    pub labels: HashSet<String>,
    pub meta: HashMap<String, String>,
    pub ratio: f32,
    pub active: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub uuid: Uuid,
    pub label: String,
    pub wrapper: Wrapper<u32>,
    #[serde(flatten)]
    pub extra: serde_json::Value,
}
"#;

const REQUIRED_SOURCE: &str = r#"use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Settings {
    pub name: String,
    pub maybe: Option<u32>,
    #[serde(default)]
    pub retries: u32,
}
"#;

const NAMED_SOURCE: &str = r#"use serde::Serialize;

pub struct Payload {
    pub value: u32,
}

#[derive(Debug, Serialize)]
pub struct NamedTypes {
    pub payload: Payload,
    pub maybe: Option<Payload>,
}
"#;

const PYTHON_SOURCE: &str = r#"import aiohttp
from dataclasses import dataclass
from typing import Optional, TypedDict
from homeassistant.components.http import HomeAssistantView


class Seen(TypedDict):
    name: str
    count: int
    ratio: float
    enabled: bool
    tags: list[str]
    extra: dict[str, int]


@dataclass
class Prefs:
    host: str
    timeout: Optional[float] = None


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"

    async def get(self, request):
        return self.json({"ok": True})
"#;

fn rust_repo(source: &str) -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/domain.rs", source)])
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

/// Build a deterministic_static schema fragment from `(property, type,
/// required, citation needle)` rows.
fn schema_fragment(
    source: &str,
    file: &str,
    name: &str,
    declaration_needle: &str,
    properties: &[(&str, &str, bool, &str)],
) -> String {
    let mut props = serde_json::Map::new();
    for (property, schema_type, required, needle) in properties {
        props.insert(
            (*property).to_owned(),
            json!({
                "schema_type": schema_type,
                "required": required,
                "citation": citation(source, file, needle),
            }),
        );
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
    // Issue #90 made reachable-only schema selection the discover default.
    // These fixtures declare schemas without routes, so request `all` to keep
    // the schema task claimable for the #89 type-mismatch assertions.
    app.discover_with_options(
        &[],
        nasca::app::DiscoverOptions::new().with_schemas(nasca::app::SchemaSelection::All),
    )
    .expect("discover");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schemas");
    let task = batch
        .tasks
        .iter()
        .find(|task| task.task_id == format!("schema:{name}"))
        .unwrap_or_else(|| panic!("schema task {name} not claimed: {:?}", batch.tasks));
    assert_eq!(task.target_key, name);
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

#[test]
fn u64_drafted_as_string_produces_type_mismatch_finding_and_requeue() {
    let (_dir, repo) = rust_repo(SUMMARY_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");

    let payload = schema_fragment(
        SUMMARY_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[
            ("id", "string", true, "pub id: String,"),
            ("seed", "string", true, "pub seed: u64,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(submitted.task_status, "done");
    assert_eq!(submitted.type_mismatches.len(), 1, "{submitted:?}");
    let mismatch = &submitted.type_mismatches[0];
    assert_eq!(
        mismatch,
        &TypeMismatch {
            schema: "RunSummary".to_owned(),
            property: "seed".to_owned(),
            pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
            source_type: Some("integer".to_owned()),
            drafted_type: Some("string".to_owned()),
            source_required: true,
            drafted_required: true,
        }
    );

    // The canonical task completes normally; a separate requeue task records
    // the report-only finding.
    let schema_task = app
        .store()
        .expect("store")
        .get_task("schema:RunSummary")
        .expect("get")
        .expect("schema task");
    assert_eq!(schema_task.status, TaskStatus::Done);
    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue task");
    assert_eq!(requeue.status, TaskStatus::Pending);
    assert_eq!(requeue.target_key, "RunSummary");
    let payload = requeue_payload(&app, "requeue:RunSummary");
    assert_eq!(payload.reason, FINDING_TYPE_MISMATCH);
    assert_eq!(FINDING_TYPE_MISMATCH, "type-mismatch");
    assert_eq!(
        payload.hygiene_finding.as_deref(),
        Some(FINDING_TYPE_MISMATCH)
    );
    assert_eq!(
        payload.pointer.as_deref(),
        Some("/components/schemas/RunSummary/properties/seed")
    );
    assert_eq!(payload.element_kind.as_deref(), Some("requestField"));
    assert_eq!(payload.expected.as_deref(), Some("integer"));
    assert_eq!(payload.observed.as_deref(), Some("string"));
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("schema:RunSummary")
    );
    assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
    assert!(payload.source_spans.declaration_span.is_some());

    let report = app.report().expect("report");
    assert_eq!(report.hygiene.hygiene_findings, 1);
    assert_eq!(
        report.hygiene.by_hygiene_finding.get(FINDING_TYPE_MISMATCH),
        Some(&1)
    );
    assert_eq!(
        report.hygiene.by_reason.get(FINDING_TYPE_MISMATCH),
        Some(&1)
    );
    assert_eq!(report.type_mismatches.total, 1);
    assert_eq!(report.type_mismatches.by_schema.get("RunSummary"), Some(&1));
    assert_eq!(report.type_mismatches.by_kind.get("type"), Some(&1));
    assert_eq!(report.type_mismatches.examples, submitted.type_mismatches);

    // Read-only derivations are deterministic and do not enqueue more tasks.
    let tasks_before = app
        .store()
        .expect("store")
        .list_tasks(None, None)
        .expect("tasks")
        .len();
    let first = app.type_mismatch_findings().expect("findings");
    let second = app.type_mismatch_findings().expect("findings");
    assert_eq!(first, second);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].kind, FINDING_TYPE_MISMATCH);
    assert_eq!(first[0].task_id, "schema:RunSummary");
    assert_eq!(first[0].pointer, mismatch.pointer);
    assert_eq!(app.report().expect("report").type_mismatches.total, 1);
    assert_eq!(
        app.store()
            .expect("store")
            .list_tasks(None, None)
            .expect("tasks")
            .len(),
        tasks_before
    );
}

#[test]
fn correct_type_and_requiredness_produce_no_finding_or_requeue() {
    let (_dir, repo) = rust_repo(SUMMARY_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");
    let payload = schema_fragment(
        SUMMARY_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[
            ("id", "string", true, "pub id: String,"),
            ("seed", "integer", true, "pub seed: u64,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert!(submitted.type_mismatches.is_empty(), "{submitted:?}");
    assert!(
        app.store()
            .expect("store")
            .get_task("requeue:RunSummary")
            .expect("get")
            .is_none()
    );
    let report = app.report().expect("report");
    assert_eq!(report.type_mismatches.total, 0);
    assert!(report.hygiene.by_hygiene_finding.is_empty());
}

#[test]
fn option_and_serde_default_requiredness_mismatches_are_reported() {
    let (_dir, repo) = rust_repo(REQUIRED_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Settings");
    let payload = schema_fragment(
        REQUIRED_SOURCE,
        "src/domain.rs",
        "Settings",
        "pub struct Settings {",
        &[
            ("name", "string", true, "pub name: String,"),
            ("maybe", "integer", true, "pub maybe: Option<u32>,"),
            ("retries", "integer", true, "pub retries: u32,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    let by_property: Vec<(&str, bool, bool, &str)> = submitted
        .type_mismatches
        .iter()
        .map(|m| {
            (
                m.property.as_str(),
                m.source_required,
                m.drafted_required,
                m.kind(),
            )
        })
        .collect();
    assert_eq!(
        by_property,
        vec![
            ("maybe", false, true, "required"),
            ("retries", false, true, "required"),
        ],
        "{submitted:?}"
    );
    assert!(
        submitted
            .type_mismatches
            .iter()
            .all(|m| m.source_type.as_deref() == Some("integer")
                && m.drafted_type.as_deref() == Some("integer"))
    );
    assert_eq!(app.report().expect("report").type_mismatches.total, 2);
    let payload = requeue_payload(&app, "requeue:Settings");
    assert_eq!(payload.reason, FINDING_TYPE_MISMATCH);
    assert_eq!(
        payload.hygiene_finding.as_deref(),
        Some(FINDING_TYPE_MISMATCH)
    );
    assert_eq!(payload.expected.as_deref(), Some("integer"));
    assert_eq!(payload.observed.as_deref(), Some("integer"));
    let findings = app.type_mismatch_findings().expect("findings");
    assert_eq!(findings.len(), 2);
    for finding in &findings {
        assert!(finding.detail.contains("source required false"));
        assert!(finding.detail.contains("drafted required true"));
    }
}

#[test]
fn named_type_requiredness_is_compared_while_type_is_skipped() {
    let (_dir, repo) = rust_repo(NAMED_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "NamedTypes");
    let payload = schema_fragment(
        NAMED_SOURCE,
        "src/domain.rs",
        "NamedTypes",
        "pub struct NamedTypes {",
        &[
            ("payload", "object", false, "pub payload: Payload,"),
            ("maybe", "object", true, "pub maybe: Option<Payload>,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    let properties: Vec<&str> = submitted
        .type_mismatches
        .iter()
        .map(|m| m.property.as_str())
        .collect();
    assert_eq!(properties, vec!["maybe", "payload"], "{submitted:?}");
    for mismatch in &submitted.type_mismatches {
        assert_eq!(mismatch.source_type, None);
        assert_eq!(mismatch.drafted_type, None);
        assert_eq!(mismatch.kind(), "required");
    }
    let maybe = &submitted.type_mismatches[0];
    assert!(!maybe.source_required);
    assert!(maybe.drafted_required);
    let payload_mismatch = &submitted.type_mismatches[1];
    assert!(payload_mismatch.source_required);
    assert!(!payload_mismatch.drafted_required);
    let requeue = requeue_payload(&app, "requeue:NamedTypes");
    assert_eq!(requeue.reason, FINDING_TYPE_MISMATCH);
    assert_eq!(
        requeue.hygiene_finding.as_deref(),
        Some(FINDING_TYPE_MISMATCH)
    );
    assert_eq!(
        app.report()
            .expect("report")
            .type_mismatches
            .by_kind
            .get("required"),
        Some(&2)
    );
}

#[test]
fn rust_type_mapping_and_unknown_skips_are_honored() {
    let (_dir, repo) = rust_repo(MAPPING_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Mapped");
    let payload = schema_fragment(
        MAPPING_SOURCE,
        "src/domain.rs",
        "Mapped",
        "pub struct Mapped {",
        &[
            ("tags", "string", true, "pub tags: Vec<String>,"),
            ("labels", "string", true, "pub labels: HashSet<String>,"),
            ("meta", "string", true, "pub meta: HashMap<String, String>,"),
            ("ratio", "string", true, "pub ratio: f32,"),
            ("active", "string", true, "pub active: bool,"),
            (
                "created_at",
                "string",
                true,
                "pub created_at: chrono::DateTime<chrono::Utc>,",
            ),
            ("uuid", "string", true, "pub uuid: Uuid,"),
            ("label", "string", true, "pub label: String,"),
            // Named generic and flattened external shapes are unknown -> skip.
            ("wrapper", "string", true, "pub wrapper: Wrapper<u32>,"),
            ("extra", "string", true, "pub extra: serde_json::Value,"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    let mismatches: Vec<(&str, &str, &str)> = submitted
        .type_mismatches
        .iter()
        .map(|m| {
            (
                m.property.as_str(),
                m.source_type.as_deref().unwrap_or(""),
                m.drafted_type.as_deref().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        mismatches,
        vec![
            ("active", "boolean", "string"),
            ("labels", "array", "string"),
            ("meta", "object", "string"),
            ("ratio", "number", "string"),
            ("tags", "array", "string"),
        ],
        "{submitted:?}"
    );
    // chrono, Uuid and String all map to string; generic/flatten skipped.
    for correct in ["created_at", "uuid", "label", "wrapper", "extra"] {
        assert!(
            submitted
                .type_mismatches
                .iter()
                .all(|m| m.property != correct),
            "{correct} should not mismatch: {submitted:?}"
        );
    }
}

#[test]
fn python_annotations_are_compared_when_present() {
    let source = PYTHON_SOURCE;
    let (_dir, repo) = write_repo(&[("components/schema.py", source)]);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "Seen");
    let payload = schema_fragment(
        source,
        "components/schema.py",
        "Seen",
        "class Seen(TypedDict):",
        &[
            ("name", "string", true, "name: str"),
            ("count", "string", true, "count: int"),
            ("ratio", "string", true, "ratio: float"),
            ("enabled", "string", true, "enabled: bool"),
            ("tags", "string", true, "tags: list[str]"),
            ("extra", "string", true, "extra: dict[str, int]"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    let mismatches: Vec<(&str, &str, &str)> = submitted
        .type_mismatches
        .iter()
        .map(|m| {
            (
                m.property.as_str(),
                m.source_type.as_deref().unwrap_or(""),
                m.drafted_type.as_deref().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        mismatches,
        vec![
            ("count", "integer", "string"),
            ("enabled", "boolean", "string"),
            ("extra", "object", "string"),
            ("ratio", "number", "string"),
            ("tags", "array", "string"),
        ],
        "{submitted:?}"
    );

    // Dataclass Optional[...] with a default is not required in metadata
    // (Prefs was claimed in the same schema batch above).
    let payload = schema_fragment(
        source,
        "components/schema.py",
        "Prefs",
        "class Prefs:",
        &[
            ("host", "string", true, "host: str"),
            ("timeout", "number", true, "timeout: Optional[float] = None"),
        ],
    );
    let submitted = app.submit(&claim_id, &payload).expect("submit");
    assert_eq!(submitted.type_mismatches.len(), 1, "{submitted:?}");
    let mismatch = &submitted.type_mismatches[0];
    assert_eq!(mismatch.property, "timeout");
    assert_eq!(mismatch.source_type.as_deref(), Some("number"));
    assert_eq!(mismatch.drafted_type.as_deref(), Some("number"));
    assert!(!mismatch.source_required);
    assert!(mismatch.drafted_required);
}

#[test]
fn submit_result_type_mismatches_field_is_serde_backward_compatible() {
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
    assert!(
        value.get("type_mismatches").is_none(),
        "empty mismatches are omitted: {value}"
    );

    let mut with_mismatch = empty.clone();
    with_mismatch.type_mismatches.push(TypeMismatch {
        schema: "RunSummary".to_owned(),
        property: "seed".to_owned(),
        pointer: "/components/schemas/RunSummary/properties/seed".to_owned(),
        source_type: Some("integer".to_owned()),
        drafted_type: Some("string".to_owned()),
        source_required: true,
        drafted_required: true,
    });
    let value = serde_json::to_value(&with_mismatch).expect("serialize mismatch");
    assert_eq!(value["type_mismatches"].as_array().map(Vec::len), Some(1));
    let mut old = value.clone();
    old.as_object_mut()
        .expect("object")
        .remove("type_mismatches");
    let decoded: SubmitResult = serde_json::from_value(old).expect("deserialize old result");
    assert!(decoded.type_mismatches.is_empty());
}

#[test]
fn type_mismatch_requeue_reopens_terminal_row_and_corrected_submit_completes() {
    let (_dir, repo) = rust_repo(SUMMARY_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let schema_claim = discover_and_claim_schema(&mut app, "RunSummary");

    // Seed an already-terminal requeue row for the schema.
    let mut old_payload = RequeuePayload::new("requeue:RunSummary", "RunSummary", "old-finding");
    old_payload.hygiene_finding = Some("old-finding".to_owned());
    let mut old_task = Task::pending("requeue:RunSummary", TaskKind::Requeue, "RunSummary");
    old_task.payload_json = Some(
        TaskPayload::Requeue(old_payload)
            .to_json()
            .expect("payload json"),
    );
    {
        let store = app.store_mut().expect("store");
        store
            .enqueue_requeue_task(&old_task)
            .expect("enqueue old requeue");
        let batch = store
            .claim_batch_at(Some(TaskKind::Requeue), 1, 300, 1_000)
            .expect("claim old requeue");
        assert_eq!(batch.tasks.len(), 1);
        assert!(
            store
                .mark_done_for_claim("requeue:RunSummary", &batch.claim_id)
                .expect("mark old requeue done")
        );
        assert_eq!(
            store
                .get_task("requeue:RunSummary")
                .expect("get")
                .expect("task")
                .status,
            TaskStatus::Done
        );
    }

    let mismatched = schema_fragment(
        SUMMARY_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[
            ("id", "string", true, "pub id: String,"),
            ("seed", "string", true, "pub seed: u64,"),
        ],
    );
    let submitted = app
        .submit(&schema_claim, &mismatched)
        .expect("submit mismatched");
    assert_eq!(submitted.type_mismatches.len(), 1);
    let reopened = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue task");
    assert_eq!(reopened.status, TaskStatus::Pending);
    assert_eq!(reopened.claim_id, None);
    assert_eq!(reopened.claimed_at, None);
    let payload = requeue_payload(&app, "requeue:RunSummary");
    assert_eq!(payload.reason, FINDING_TYPE_MISMATCH);
    assert_eq!(
        payload.hygiene_finding.as_deref(),
        Some(FINDING_TYPE_MISMATCH)
    );

    // Claim the requeue and submit the corrected schema fragment under it.
    let batch = app.next(Some(TaskKind::Requeue), 1).expect("claim requeue");
    assert!(!batch.claim_id.is_empty());
    assert_eq!(batch.tasks.len(), 1);
    assert_eq!(batch.tasks[0].task_id, "requeue:RunSummary");
    let corrected = schema_fragment(
        SUMMARY_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[
            ("id", "string", true, "pub id: String,"),
            ("seed", "integer", true, "pub seed: u64,"),
        ],
    );
    let submitted = app
        .submit(&batch.claim_id, &corrected)
        .expect("submit corrected under requeue");
    assert_eq!(submitted.task_id, "schema:RunSummary");
    assert_eq!(submitted.task_status, "done");
    assert!(submitted.type_mismatches.is_empty(), "{submitted:?}");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("requeue:RunSummary")
            .expect("get")
            .expect("task")
            .status,
        TaskStatus::Done
    );
    let report = app.report().expect("report");
    assert_eq!(report.type_mismatches.total, 0);
    assert_eq!(report.hygiene.done, 1);
}

#[cfg(unix)]
#[test]
fn check_includes_type_mismatch_findings() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, repo) = rust_repo(SUMMARY_SOURCE);
    let mut app = App::init(&repo).expect("init");
    let claim_id = discover_and_claim_schema(&mut app, "RunSummary");
    let mismatched = schema_fragment(
        SUMMARY_SOURCE,
        "src/domain.rs",
        "RunSummary",
        "pub struct RunSummary {",
        &[
            ("id", "string", true, "pub id: String,"),
            ("seed", "string", true, "pub seed: u64,"),
        ],
    );
    app.submit(&claim_id, &mismatched).expect("submit mismatch");

    let spec = repo.join("openapi.yaml");
    fs::write(&spec, "openapi: 3.1.0\n").expect("write spec");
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
        .check(&VimanamOptions::default().with_binary(&stub))
        .expect("check");
    assert!(
        result.findings.iter().any(|finding| {
            finding.kind == FINDING_TYPE_MISMATCH
                && finding.task_id == "schema:RunSummary"
                && finding.pointer == "/components/schemas/RunSummary/properties/seed"
                && finding.element_kind == "requestField"
        }),
        "expected type-mismatch finding, got {:?}",
        result.findings
    );
}
