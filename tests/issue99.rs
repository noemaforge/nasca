//! End-to-end tests for issue #99: shared path-template normalization and
//! `in: path` parameter enforcement.
//!
//! Adapter discovery keeps the raw framework spelling as task identity (so
//! operation anchors still match the source), classifies unexpressible forms as
//! `unsupported_path_template` exclusions, and records regex constraints.
//! Assembly normalizes the emitted OpenAPI path and refuses (skips + requeues)
//! an operation whose template variables and `in: path` parameters disagree.

use std::fs;
use std::path::PathBuf;

use nasca::adapters::{AdapterDiscovery, AdapterRegistry};
use nasca::app::{
    App, AssembleOptions, AssembleResult, CheckStatus, FragmentEvidence, KeptElementRecord,
    RequeuePayload, RouteTaskInput, TaskPayload, VimanamOptions, build_route_task,
    verified_fragment_from_draft,
};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::evidence::{ElementKind, Evidence};
use nasca::core::fragment::{Citation, DraftFragment, ResponseDraft, RouteFragment};
use nasca::io::pointer::{append_token, route_pointer};
use nasca::io::store::{Task, TaskKind, TaskStatus, VerifiedFragment, format_timestamp};
use serde_json::{Value, json};
use tempfile::tempdir;

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.7"
"#;

const AXUM_SOURCE: &str = r#"use axum::{extract::Path, routing::get, Json, Router};

pub fn build() -> Router {
    Router::new()
        .route("/users/:id", get(get_user))
        .route("/health", get(health))
}

async fn get_user(Path(id): Path<String>) -> Json<String> {
    Json(id)
}

async fn health(Path(id): Path<String>) -> Json<String> {
    Json("healthy".to_owned())
}
"#;

fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, content).expect("write fixture");
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn axum_repo() -> (tempfile::TempDir, PathBuf) {
    write_repo(&[("Cargo.toml", AXUM_CARGO), ("src/server.rs", AXUM_SOURCE)])
}

fn discover(repo: &std::path::Path) -> AdapterDiscovery {
    let registry = AdapterRegistry::with_builtin_adapters();
    let discovery = registry.discover(repo, &[]).expect("discover");
    assert_eq!(discovery.adapters_used, ["rust-axum"]);
    // Flatten the registry merge back into an adapter-shaped payload.
    AdapterDiscovery {
        routes: discovery
            .routes
            .iter()
            .map(|route| route.claim.clone())
            .collect(),
        schemas: discovery.schemas.clone(),
        exclusions: discovery.exclusions.clone(),
        title: discovery.title.clone(),
        version: discovery.version.clone(),
    }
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

fn claim_route(app: &mut App, task_id: &str) -> String {
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    assert!(
        batch.tasks.iter().any(|task| task.task_id == task_id),
        "route task {task_id} not claimed: {:?}",
        batch.tasks
    );
    batch.claim_id
}

fn route_payload(source: &str, parameters: Vec<Value>) -> Value {
    route_payload_for(source, "/users/:id", parameters)
}

fn route_payload_for(source: &str, path: &str, parameters: Vec<Value>) -> Value {
    json!({
        "kind": "route",
        "task_id": format!("route:GET {path}"),
        "method": "GET",
        "path": path,
        "transport": "http",
        "operation_citation": citation(source, "src/server.rs", &format!(".route(\"{path}\", get(get_user))")),
        "handler_citation": citation(source, "src/server.rs", "async fn get_user(Path(id): Path<String>) -> Json<String> {"),
        "parameters": parameters,
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": citation(source, "src/server.rs", "    Json(id)"),
            }
        }
    })
}

fn path_parameter(source: &str, required: bool) -> Value {
    json!({
        "name": "id",
        "in": "path",
        "required": required,
        "schema_type": "string",
        "citation": citation(source, "src/server.rs", "async fn get_user(Path(id): Path<String>) -> Json<String> {"),
    })
}

fn requeue_payload(app: &App, task_id: &str) -> RequeuePayload {
    let task = app
        .store()
        .expect("store")
        .get_task(task_id)
        .expect("get task")
        .unwrap_or_else(|| panic!("missing task {task_id}"));
    match TaskPayload::from_json(task.payload_json.as_deref().expect("payload")).expect("parse") {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    }
}

fn assemble(app: &App) -> AssembleResult {
    app.assemble(false).expect("assemble")
}

#[test]
fn axum_paths_are_classified_by_the_shared_normalizer() {
    let (_dir, repo) = axum_repo();
    let discovery = discover(&repo);

    let routes: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert!(routes.contains(&"/users/:id"), "{routes:?}");
    assert!(routes.contains(&"/health"), "{routes:?}");

    let wildcard = discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.reason == "unsupported_path_template");
    assert!(wildcard.is_none(), "no wildcard in this fixture");

    // The shared normalizer is what turns the raw spelling into the emitted
    // OpenAPI template.
    let template = nasca::core::path_template::normalize_path_template("/users/:id");
    assert_eq!(template.path, "/users/{id}");
    assert_eq!(template.parameters, ["id"]);
}

#[test]
fn axum_wildcard_is_reported_not_emitted() {
    let wildcard_source = AXUM_SOURCE.replace(
        ".route(\"/health\", get(health))",
        ".route(\"/files/*path\", get(get_file))",
    );
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", &wildcard_source),
    ]);
    let discovery = discover(&repo);
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| !route.path.contains("*path")),
        "{:?}",
        discovery.routes
    );
    let exclusion = discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.path == "/files/*path")
        .expect("wildcard exclusion");
    assert_eq!(exclusion.reason, "unsupported_path_template");
    assert_eq!(exclusion.method, Method::Get);
}

#[test]
fn express_forms_normalize_or_are_reported() {
    let express_source = r#"const express = require('express');
const app = express();
app.get('/items/:id', (req, res) => res.json({}));
app.get('/optional/:id?', (req, res) => res.json({}));
app.get('/regex/:id([0-9]+)', (req, res) => res.json({}));
app.get('/wild/*', (req, res) => res.json({}));
"#;
    let (_dir, repo) = write_repo(&[
        (
            "package.json",
            r#"{"name":"fixture","dependencies":{"express":"^4"}}"#,
        ),
        ("src/app.js", express_source),
    ]);
    let registry = AdapterRegistry::with_builtin_adapters();
    let discovery = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(discovery.adapters_used, ["express"]);
    let routes: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.claim.path.as_str())
        .collect();
    assert!(routes.contains(&"/items/:id"), "{routes:?}");
    assert!(
        routes.contains(&"/regex/:id([0-9]+)"),
        "{routes:?} exclusions {:?}",
        discovery.exclusions
    );
    let regex_route = discovery
        .routes
        .iter()
        .find(|route| route.claim.path == "/regex/:id([0-9]+)")
        .expect("regex route");
    assert_eq!(
        regex_route
            .claim
            .path_constraints
            .get("id")
            .map(String::as_str),
        Some("[0-9]+")
    );
    for path in ["/optional/:id?", "/wild/*"] {
        let exclusion = discovery
            .exclusions
            .iter()
            .find(|exclusion| exclusion.path == path)
            .unwrap_or_else(|| panic!("missing exclusion for {path}: {:?}", discovery.exclusions));
        assert_eq!(exclusion.reason, "unsupported_path_template");
    }
}

#[test]
fn aiohttp_regex_constraint_is_recorded() {
    let ha_source = r#"from homeassistant.components.http import HomeAssistantView


class RawView(HomeAssistantView):
    url = r"/api/raw/{id:\d+}"
    name = "api:raw"

    async def get(self, request):
        return self.json({"ok": True})
"#;
    let (_dir, repo) = write_repo(&[("homeassistant/components/raw.py", ha_source)]);
    let registry = AdapterRegistry::with_builtin_adapters();
    let discovery = registry.discover(&repo, &[]).expect("discover");
    assert_eq!(discovery.adapters_used, ["python-ha"]);
    let route = discovery
        .routes
        .iter()
        .find(|route| route.claim.path == r"/api/raw/{id:\d+}")
        .expect("regex route");
    assert_eq!(
        route.claim.path_constraints.get("id").map(String::as_str),
        Some(r"\d+")
    );
    let template = nasca::core::path_template::normalize_path_template(&route.claim.path);
    assert_eq!(template.path, "/api/raw/{id}");
    assert_eq!(template.constraint("id"), Some(r"\d+"));

    // The recorded constraint reaches the `next` claim payload.
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    let claimed = batch
        .tasks
        .iter()
        .find(|task| task.task_id == r"route:GET /api/raw/{id:\d+}")
        .expect("claimed regex route");
    assert_eq!(
        claimed.path_constraints.get("id").map(String::as_str),
        Some(r"\d+")
    );
}

#[test]
fn assembly_skips_and_requeues_route_with_missing_path_parameter() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim = claim_route(&mut app, "route:GET /users/:id");
    let payload = route_payload(AXUM_SOURCE, Vec::new());
    let submitted = app.submit(&claim, &payload.to_string()).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(submitted.task_status, "done");

    // Read-only derivation sees the missing parameter before assembly.
    let findings = app.path_parameter_findings().expect("findings");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, "missing-path-parameter");
    assert_eq!(findings[0].task_id, "route:GET /users/:id");
    assert_eq!(findings[0].pointer, "/paths/GET ~1users~1:id");

    let assembled = assemble(&app);
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.routes, 0, "{assembled:?}");
    assert!(assembled.yaml.contains("paths: {}\n"), "{}", assembled.yaml);
    assert!(!assembled.yaml.contains("/users/"), "{}", assembled.yaml);
    assert_eq!(assembled.path_findings.len(), 1, "{assembled:?}");
    assert_eq!(assembled.path_findings[0].kind, "missing-path-parameter");
    assert_eq!(assembled.path_requeue_task_ids, ["requeue:GET /users/:id"]);

    let requeue = app
        .store()
        .expect("store")
        .get_task("requeue:GET /users/:id")
        .expect("get")
        .expect("requeue task");
    assert_eq!(requeue.status, TaskStatus::Pending);
    assert_eq!(requeue.target_key, "GET /users/:id");
    let payload = requeue_payload(&app, "requeue:GET /users/:id");
    assert_eq!(payload.reason, "missing-path-parameter");
    assert_eq!(
        payload.hygiene_finding.as_deref(),
        Some("missing-path-parameter")
    );
    assert_eq!(payload.pointer.as_deref(), Some("/paths/GET ~1users~1:id"));
    assert_eq!(payload.element_kind.as_deref(), Some("param"));
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("route:GET /users/:id")
    );
    assert_eq!(payload.canonical_kind.as_deref(), Some("route"));
    // Seeded from the route span so the agent can cite it.
    assert!(payload.source_spans.route_span.is_some());

    // A terminal requeue row reopens on the next assembly with the same
    // finding (the unfixed draft is resubmitted first to finish the requeue).
    let batch = app.next(Some(TaskKind::Requeue), 1).expect("claim requeue");
    let unfixed = route_payload(AXUM_SOURCE, Vec::new());
    let unfixed_submitted = app
        .submit(&batch.claim_id, &unfixed.to_string())
        .expect("resubmit unfixed");
    assert_eq!(unfixed_submitted.task_status, "done");
    let assembled_again = assemble(&app);
    assert_eq!(
        assembled_again.path_findings.len(),
        1,
        "{assembled_again:?}"
    );
    let reopened = app
        .store()
        .expect("store")
        .get_task("requeue:GET /users/:id")
        .expect("get")
        .expect("requeue task");
    assert_eq!(reopened.status, TaskStatus::Pending);

    // Fix the draft: the requeue is claimed and answered with the path
    // parameter (drafted required: false, coerced to true on emission).
    let batch = app.next(Some(TaskKind::Requeue), 1).expect("claim requeue");
    let requeue_claim = batch.claim_id;
    let fixed = route_payload(AXUM_SOURCE, vec![path_parameter(AXUM_SOURCE, false)]);
    let resubmitted = app
        .submit(&requeue_claim, &fixed.to_string())
        .expect("resubmit");
    assert_eq!(resubmitted.dropped, 0, "{resubmitted:?}");
    assert_eq!(resubmitted.task_status, "done");

    let reassembled = assemble(&app);
    assert_eq!(reassembled.paths, 1, "{reassembled:?}");
    assert_eq!(reassembled.routes, 1, "{reassembled:?}");
    assert!(
        reassembled.yaml.contains("\"/users/{id}\":\n"),
        "{}",
        reassembled.yaml
    );
    assert!(
        reassembled
            .yaml
            .contains("          in: \"path\"\n          required: true\n"),
        "{}",
        reassembled.yaml
    );
    assert!(reassembled.path_findings.is_empty(), "{reassembled:?}");
}

#[test]
fn assembly_skips_route_with_undeclared_path_parameter() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim = claim_route(&mut app, "route:GET /health");
    let payload = json!({
        "kind": "route",
        "task_id": "route:GET /health",
        "method": "GET",
        "path": "/health",
        "transport": "http",
        "operation_citation": citation(AXUM_SOURCE, "src/server.rs", ".route(\"/health\", get(health))"),
        "handler_citation": citation(AXUM_SOURCE, "src/server.rs", "async fn health(Path(id): Path<String>) -> Json<String> {"),
        "parameters": [{
            "name": "id",
            "in": "path",
            "required": true,
            "schema_type": "string",
            "citation": citation(AXUM_SOURCE, "src/server.rs", "async fn health(Path(id): Path<String>) -> Json<String> {"),
        }],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": citation(AXUM_SOURCE, "src/server.rs", "    Json(\"healthy\".to_owned())"),
            }
        }
    });
    let submitted = app.submit(&claim, &payload.to_string()).expect("submit");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");

    let assembled = assemble(&app);
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.path_findings.len(), 1, "{assembled:?}");
    assert_eq!(assembled.path_findings[0].kind, "undeclared-path-parameter");
    let requeue = requeue_payload(&app, "requeue:GET /health");
    assert_eq!(requeue.reason, "undeclared-path-parameter");
}

/// Seed a route task plus its verified fragment (operation and 200 response
/// kept), bypassing the claim/submit loop for assembly-focused tests.
fn seed_verified_route(
    app: &mut App,
    task: Task,
    route: RouteFragment,
    operation_citation: Citation,
    response_citation: Citation,
) {
    let base = route_pointer(route.method.as_str(), &route.path);
    let mut records = vec![KeptElementRecord {
        pointer: base.clone(),
        element_kind: ElementKind::Operation.as_str().to_owned(),
        evidence: Evidence::Cited.as_str(),
        citation: Some(operation_citation),
        depends_on: Vec::new(),
        gate_verified: false,
        dependency_status: None,
    }];
    for (index, parameter) in route.parameters.iter().enumerate() {
        records.push(KeptElementRecord {
            pointer: append_token(&append_token(&base, "parameters"), &index.to_string()),
            element_kind: ElementKind::Param.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(parameter.citation.clone()),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        });
    }
    records.push(KeptElementRecord {
        pointer: append_token(&append_token(&base, "responses"), "200"),
        element_kind: ElementKind::StatusCode.as_str().to_owned(),
        evidence: Evidence::Cited.as_str(),
        citation: Some(response_citation),
        depends_on: Vec::new(),
        gate_verified: false,
        dependency_status: None,
    });
    let draft = DraftFragment::Route(Box::new(route.clone()));
    let evidence = FragmentEvidence {
        task_id: route.task_id.clone(),
        kind: "route".to_owned(),
        target_key: route.target_key(),
        kept: records.clone(),
    };
    let row: VerifiedFragment = verified_fragment_from_draft(
        &draft,
        serde_json::to_string(&evidence).expect("evidence json"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("verified fragment");
    let store = app.store_mut().expect("store");
    store.enqueue_task(&task).expect("enqueue route task");
    store.upsert_verified_fragment(&row).expect("seed fragment");
}

#[test]
fn assembly_reports_recorded_aiohttp_regex_on_missing_parameter() {
    let ha_source = r#"from homeassistant.components.http import HomeAssistantView


class RawView(HomeAssistantView):
    url = r"/api/raw/{id:\d+}"
    name = "api:raw"

    async def get(self, request):
        id = request.match_info["id"]
        return self.json({"ok": True})
"#;
    let (_dir, repo) = write_repo(&[("homeassistant/components/raw.py", ha_source)]);
    let mut app = App::init(&repo).expect("init");
    let lines: Vec<&str> = ha_source.lines().collect();
    let cite = |start: u32, end: u32| Citation {
        file: "homeassistant/components/raw.py".to_owned(),
        start_line: start,
        end_line: end,
        snippet: lines[start as usize - 1..end as usize].join("\n"),
    };
    let operation = cite(4, 8);
    let handler = cite(8, 8);
    let response = cite(10, 10);

    let route = RouteFragment {
        task_id: r"route:GET /api/raw/{id:\d+}".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: r"/api/raw/{id:\d+}".to_owned(),
        transport: Transport::Http,
        operation_citation: operation.clone(),
        handler_citation: handler.clone(),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: std::collections::BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                citation: response.clone(),
                description: None,
            },
        )]),
    };
    let input = RouteTaskInput::new(
        Method::Get,
        route.path.clone(),
        Transport::Http,
        DiscoverySource::AdapterStatic,
        operation,
        Some(handler),
    );
    let task = build_route_task(&input, &[]).expect("build route task");
    seed_verified_route(&mut app, task, route, cite(4, 8), response);

    let assembled = assemble(&app);
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.path_findings.len(), 1, "{assembled:?}");
    let finding = &assembled.path_findings[0];
    assert_eq!(finding.kind, "missing-path-parameter");
    assert_eq!(finding.task_id, r"route:GET /api/raw/{id:\d+}");
    assert_eq!(finding.target_key, r"GET /api/raw/{id:\d+}");
    // The regex from the raw source spelling is reported on the finding even
    // though the emitted template drops it.
    assert!(finding.detail.contains(r"\d+"), "{finding:?}");
    assert_eq!(
        assembled.path_requeue_task_ids,
        [r"requeue:GET /api/raw/{id:\d+}"]
    );
    let requeue = requeue_payload(&app, r"requeue:GET /api/raw/{id:\d+}");
    assert_eq!(requeue.reason, "missing-path-parameter");
    assert!(
        requeue
            .observed
            .as_deref()
            .unwrap_or("")
            .contains("missing")
    );

    // Answering the requeue with the parameter (pattern omitted) makes the
    // route emittable: the recorded source regex fills `schema.pattern` and
    // `required: false` is coerced to true.
    let corrected = json!({
        "kind": "route",
        "task_id": r"route:GET /api/raw/{id:\d+}",
        "method": "GET",
        "path": r"/api/raw/{id:\d+}",
        "transport": "http",
        "operation_citation": cite(4, 8),
        "handler_citation": cite(8, 8),
        "parameters": [{
            "name": "id",
            "in": "path",
            "required": false,
            "schema_type": "string",
            "citation": cite(9, 9),
        }],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": cite(10, 10),
            }
        }
    });
    let batch = app
        .next(Some(TaskKind::Requeue), 10)
        .expect("claim requeues");
    let submitted = app
        .submit(&batch.claim_id, &corrected.to_string())
        .expect("submit corrected fragment");
    assert_eq!(submitted.task_status, "done", "{submitted:?}");
    let reassembled = assemble(&app);
    assert_eq!(reassembled.paths, 1, "{reassembled:?}");
    assert!(
        reassembled.yaml.contains("\"/api/raw/{id}\":\n"),
        "{}",
        reassembled.yaml
    );
    assert!(
        reassembled.yaml.contains("pattern: \"^(?:\\\\d+)$\"\n"),
        "{}",
        reassembled.yaml
    );
    assert!(
        reassembled.yaml.contains("required: true\n"),
        "{}",
        reassembled.yaml
    );
}

#[test]
fn assembly_reports_duplicate_path_parameter_and_respects_strict() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let claim = claim_route(&mut app, "route:GET /users/:id");
    let payload = route_payload(
        AXUM_SOURCE,
        vec![
            path_parameter(AXUM_SOURCE, false),
            path_parameter(AXUM_SOURCE, true),
        ],
    );
    app.submit(&claim, &payload.to_string()).expect("submit");

    // `--strict` governs stale citations only: a path finding still skips and
    // requeues instead of failing assembly.
    let assembled = app
        .assemble_with_options(&AssembleOptions {
            strict: true,
            ..AssembleOptions::default()
        })
        .expect("strict assembly");
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.path_findings.len(), 1, "{assembled:?}");
    assert_eq!(assembled.path_findings[0].kind, "duplicate-path-parameter");
    assert!(
        assembled.path_findings[0]
            .observed
            .as_deref()
            .unwrap_or("")
            .contains("id"),
        "{assembled:?}"
    );
    let requeue = requeue_payload(&app, "requeue:GET /users/:id");
    assert_eq!(requeue.reason, "duplicate-path-parameter");
}

#[test]
fn duplicate_normalized_templates_are_reported_and_requeued() {
    let colliding_source = r#"use axum::{extract::Path, routing::get, Json, Router};

pub fn build() -> Router {
    Router::new()
        .route("/users/:id", get(get_user))
        .route("/users/:id([0-9]+)", get(get_user))
}

async fn get_user(Path(id): Path<String>) -> Json<String> {
    Json(id)
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", colliding_source),
    ]);
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    assert_eq!(batch.tasks.len(), 2, "{:?}", batch.tasks);
    for path in ["/users/:id", "/users/:id([0-9]+)"] {
        let payload = route_payload_for(
            colliding_source,
            path,
            vec![path_parameter(colliding_source, true)],
        );
        app.submit(&batch.claim_id, &payload.to_string())
            .unwrap_or_else(|err| panic!("submit {path}: {err:?}"));
    }

    let assembled = assemble(&app);
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.routes, 0, "{assembled:?}");
    let duplicates: Vec<&str> = assembled
        .path_findings
        .iter()
        .filter(|finding| finding.kind == "duplicate-path-template")
        .map(|finding| finding.task_id.as_str())
        .collect();
    assert_eq!(
        duplicates,
        ["route:GET /users/:id", "route:GET /users/:id([0-9]+)"]
    );
    // The read-only derivation used by `check` reports the same collision.
    let read_only = app.path_parameter_findings().expect("path findings");
    assert!(
        read_only
            .iter()
            .any(|finding| finding.kind == "duplicate-path-template"),
        "{read_only:?}"
    );
    for target in ["GET /users/:id", "GET /users/:id([0-9]+)"] {
        let task = app
            .store()
            .expect("store")
            .get_task(&format!("requeue:{target}"))
            .expect("get")
            .unwrap_or_else(|| panic!("missing requeue:{target}"));
        assert_eq!(task.status, TaskStatus::Pending);
    }
}

#[test]
fn assembly_reports_unsupported_path_template() {
    let wildcard_source = r#"use axum::{routing::get, Json, Router};

pub fn build() -> Router {
    Router::new().route("/files/*rest", get(get_file))
}

async fn get_file() -> Json<String> {
    Json("file".to_owned())
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", wildcard_source),
    ]);
    let mut app = App::init(&repo).expect("init");
    let lines: Vec<&str> = wildcard_source.lines().collect();
    let cite = |line: u32| Citation {
        file: "src/server.rs".to_owned(),
        start_line: line,
        end_line: line,
        snippet: lines[line as usize - 1].to_owned(),
    };
    let operation = cite(4);
    let handler = cite(7);
    let response = cite(8);
    let route = RouteFragment {
        task_id: "route:GET /files/*rest".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/files/*rest".to_owned(),
        transport: Transport::Http,
        operation_citation: operation.clone(),
        handler_citation: handler.clone(),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: std::collections::BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                citation: response.clone(),
                description: None,
            },
        )]),
    };
    let input = RouteTaskInput::new(
        Method::Get,
        route.path.clone(),
        Transport::Http,
        DiscoverySource::AdapterStatic,
        operation.clone(),
        Some(handler),
    );
    let task = build_route_task(&input, &[]).expect("build route task");
    seed_verified_route(&mut app, task, route, operation, response);

    let assembled = assemble(&app);
    assert_eq!(assembled.paths, 0, "{assembled:?}");
    assert_eq!(assembled.path_findings.len(), 1, "{assembled:?}");
    assert_eq!(assembled.path_findings[0].kind, "unsupported-path-template");
    let requeue = requeue_payload(&app, "requeue:GET /files/*rest");
    assert_eq!(requeue.reason, "unsupported-path-template");
    assert!(requeue.source_spans.route_span.is_some());
}

#[cfg(unix)]
#[test]
fn check_maps_normalized_surface_findings_to_raw_route_identity() {
    use std::os::unix::fs::PermissionsExt;

    fn write_stub(dir: &std::path::Path, body: &str) -> PathBuf {
        let path = dir.join("vimanam-stub");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("chmod stub");
        path
    }

    let stub_dir = tempdir().expect("tempdir");
    let stub = write_stub(
        stub_dir.path(),
        r#"if [ "$1" = "--version" ]; then echo "vimanam 2.7.0"; exit 0; fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then echo "Usage: vimanam surface <FILE>"; exit 0; fi
if [ "$1" = "surface" ]; then
cat <<'JSON'
{"schema_version":2,"generator":{"name":"vimanam","version":"2.7.0"},"file_sha256":"stub-sha","contract":{"format":"openapi","title":"Stub","version":"1.0.0","entities":[{"id":"op","kind":"operation","name":"/users/{id}","parent":null,"services":[],"native":{"format":"openapi","method":"GET","path":"/users/{id}"},"attributes":{"summary":null,"description":"  "},"references":[]},{"id":"ghost","kind":"operation","name":"/ghost/{id}","parent":null,"services":[],"native":{"format":"openapi","method":"GET","path":"/ghost/{id}"},"attributes":{"summary":null,"description":"  "},"references":[]}]}}
JSON
exit 0
fi
exit 2"#,
    );

    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    let users = route_payload(AXUM_SOURCE, vec![path_parameter(AXUM_SOURCE, true)]);
    app.submit(&batch.claim_id, &users.to_string())
        .expect("submit users route");
    let health = json!({
        "kind": "route",
        "task_id": "route:GET /health",
        "method": "GET",
        "path": "/health",
        "transport": "http",
        "operation_citation": citation(AXUM_SOURCE, "src/server.rs", ".route(\"/health\", get(health))"),
        "handler_citation": citation(AXUM_SOURCE, "src/server.rs", "async fn health(Path(id): Path<String>) -> Json<String> {"),
        "parameters": [{
            "name": "id",
            "in": "path",
            "required": true,
            "schema_type": "string",
            "citation": citation(AXUM_SOURCE, "src/server.rs", "async fn health(Path(id): Path<String>) -> Json<String> {"),
        }],
        "responses": {
            "200": {
                "content_type": "application/json",
                "headers": {},
                "citation": citation(AXUM_SOURCE, "src/server.rs", "    Json(\"healthy\".to_owned())"),
            }
        }
    });
    app.submit(&batch.claim_id, &health.to_string())
        .expect("submit health route");

    let options = VimanamOptions::default().with_binary(&stub);
    let result = app.check(&options).expect("check succeeds");
    assert_eq!(result.status, CheckStatus::Ready);
    let users_finding = result
        .findings
        .iter()
        .find(|finding| finding.kind == "missing-operation-description")
        .expect("surface finding");
    assert_eq!(users_finding.task_id, "route:GET /users/:id");
    assert_eq!(users_finding.target_key, "GET /users/:id");
    assert_eq!(users_finding.pointer, "/paths/GET ~1users~1:id");
    let health_finding = result
        .findings
        .iter()
        .find(|finding| finding.kind == "undeclared-path-parameter")
        .expect("local path finding");
    assert_eq!(health_finding.task_id, "route:GET /health");
    assert_eq!(health_finding.pointer, "/paths/GET ~1health");

    // A surface operation with no stored route task is not requeued: there
    // would be no canonical row or source spans to answer it.
    assert!(
        result
            .findings
            .iter()
            .all(|finding| finding.task_id != "route:GET /ghost/{id}")
    );
    assert!(
        app.store()
            .expect("store")
            .get_task("requeue:GET /ghost/{id}")
            .expect("get")
            .is_none()
    );

    let requeue = requeue_payload(&app, "requeue:GET /users/:id");
    assert_eq!(
        requeue.canonical_task_id.as_deref(),
        Some("route:GET /users/:id")
    );
    assert_eq!(requeue.canonical_kind.as_deref(), Some("route"));
    assert!(requeue.source_spans.route_span.is_some());
    assert_eq!(
        requeue.hygiene_finding.as_deref(),
        Some("missing-operation-description")
    );

    // The requeue is answerable: claim it and submit the raw fragment.
    let requeue_batch = app
        .next(Some(TaskKind::Requeue), 10)
        .expect("claim requeues");
    let submitted = app
        .submit(&requeue_batch.claim_id, &users.to_string())
        .expect("resubmit raw fragment");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");
    assert_eq!(submitted.task_status, "done");
}
