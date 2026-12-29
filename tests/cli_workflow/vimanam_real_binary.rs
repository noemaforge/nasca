//! Real-binary integration test for `App::check`.
//!
//! Vimanam is an external CLI dependency, so this test is opt-in: it reads the
//! binary path from `NASCA_TEST_VIMANAM_BIN` and returns early (a skipped
//! pass) when the variable is unset or blank. Set it to a real `vimanam`
//! binary to exercise capability probing, `surface` ingestion, hygiene finding
//! derivation, and requeue enqueueing end to end:
//!
//! ```sh
//! NASCA_TEST_VIMANAM_BIN=/path/to/vimanam cargo test --locked --test vimanam_real_binary
//! ```
//!
//! The test does not hardcode a binary path or expected version; it asserts
//! only that the dynamically parsed version is non-empty.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use nasca::app::{
    App, CheckStatus, FragmentEvidence, KeptElementRecord, RouteTaskInput, build_route_task,
    verified_fragment_from_draft,
};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::evidence::{ElementKind, Evidence};
use nasca::core::fragment::{Citation, DraftFragment, ResponseDraft, RouteFragment};
use nasca::io::pointer::{append_token, route_pointer};
use nasca::io::store::{TaskKind, TaskStatus, VerifiedFragment, format_timestamp};
use nasca::io::vimanam::{FINDING_MISSING_OPERATION_DESCRIPTION, VimanamOptions};
use tempfile::tempdir;

/// A real axum registration: the operation anchor is the `.route(...)` line
/// and the 200 status anchor is the `Json(...)` line, so assembly keeps both
/// elements instead of dropping them as `anchorMismatch`.
const SERVER_SOURCE: &str = r#"use axum::{routing::get, Json, Router};

pub fn build() -> Router {
    Router::new().route("/api/runs", get(list_runs))
}

async fn list_runs() -> Json<&'static str> {
    Json("[]")
}
"#;

fn seed_bare_route(repo: &Path) -> App {
    fs::create_dir_all(repo.join("src")).expect("create src dir");
    fs::write(repo.join("src/server.rs"), SERVER_SOURCE).expect("write source fixture");

    // Line 4 registers GET /api/runs; line 8 returns the implicit-OK `Json`.
    let route_cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 4,
        end_line: 4,
        snippet: r#"    Router::new().route("/api/runs", get(list_runs))"#.to_owned(),
    };
    let response_cite = Citation {
        file: "src/server.rs".to_owned(),
        start_line: 8,
        end_line: 8,
        snippet: r#"    Json("[]")"#.to_owned(),
    };
    let input = RouteTaskInput::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        DiscoverySource::AdapterStatic,
        route_cite.clone(),
        Some(route_cite.clone()),
    );
    let task = build_route_task(&input, &[]).expect("build route task");

    // A bare operation: no summary/description and a 200 response without a
    // schema, so the real surface yields hygiene findings.
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: route_cite.clone(),
        handler_citation: route_cite.clone(),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: response_cite.clone(),
                description: None,
                sse: None,
            },
        )]),
    };
    let draft = DraftFragment::Route(Box::new(route));
    let base = route_pointer("GET", "/api/runs");
    let records = vec![
        KeptElementRecord {
            pointer: base.clone(),
            element_kind: ElementKind::Operation.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(route_cite),
            depends_on: Vec::new(),
            gate_verified: false,
            dependency_status: None,
        },
        KeptElementRecord {
            pointer: append_token(&append_token(&base, "responses"), "200"),
            element_kind: ElementKind::StatusCode.as_str().to_owned(),
            evidence: Evidence::Cited.as_str(),
            citation: Some(response_cite),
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
        serde_json::to_string(&evidence).expect("evidence json"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("verified fragment");

    let mut app = App::init(repo).expect("init workspace");
    let store = app.store_mut().expect("store");
    store.enqueue_task(&task).expect("enqueue route task");
    store
        .upsert_verified_fragment(&row)
        .expect("seed verified fragment");
    app
}

#[test]
fn app_check_runs_against_real_vimanam_binary() {
    let binary = match std::env::var_os("NASCA_TEST_VIMANAM_BIN") {
        Some(value) if !value.to_string_lossy().trim().is_empty() => PathBuf::from(value),
        _ => {
            eprintln!("skipping real vimanam integration test: NASCA_TEST_VIMANAM_BIN is not set");
            return;
        }
    };

    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let app = seed_bare_route(repo);
    assert!(!repo.join("openapi.yaml").exists());

    let options = VimanamOptions::default().with_binary(&binary);
    let result = app.check(&options).expect("check succeeds");

    assert!(
        matches!(result.status, CheckStatus::Ready),
        "expected Ready from real vimanam at {}; got {:?}",
        binary.display(),
        result.status
    );
    assert!(
        result
            .version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty()),
        "expected non-empty dynamically parsed version, got {:?}",
        result.version
    );
    assert!(repo.join("openapi.yaml").is_file());
    assert!(!result.findings.is_empty());
    assert!(
        result.findings.iter().any(
            |finding| finding.kind == FINDING_MISSING_OPERATION_DESCRIPTION
                && finding.task_id == "route:GET /api/runs"
        ),
        "expected {FINDING_MISSING_OPERATION_DESCRIPTION} finding for bare operation, got {:?}",
        result.findings
    );
    assert!(
        result.requeues_enqueued >= 1,
        "expected hygiene requeue tasks, got {}",
        result.requeues_enqueued
    );

    let store = app.store().expect("store");
    let requeues = store
        .list_tasks(Some(TaskKind::Requeue), None)
        .expect("list requeues");
    assert!(!requeues.is_empty());
    let route_requeue = store
        .get_task("requeue:GET /api/runs")
        .expect("get requeue")
        .expect("route requeue task");
    assert_eq!(route_requeue.status, TaskStatus::Pending);
}
