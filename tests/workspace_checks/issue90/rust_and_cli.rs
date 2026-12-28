//! End-to-end tests for issue #90: reachable-only schema discovery.

use std::path::PathBuf;

use clap::Parser;
use nasca::adapters::SchemaSelection;
use nasca::app::{App, DiscoverOptions, SchemaCoverage, TaskPayload};
use nasca::cli::commands::SchemasArg;
use nasca::cli::{Cli, Command as CliCommand};
use nasca::io::store::{TaskKind, TaskStatus};

pub(super) use crate::harness::write_repo;

pub(super) const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

pub(super) fn rust_repo(source: &str) -> (tempfile::TempDir, PathBuf) {
    write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", ROUTES_SOURCE),
    ])
}

pub(super) const ROUTES_SOURCE: &str = r#"use axum::{Router, routing::get};

pub fn build() -> Router {
    Router::new().route("/root", get(get_root))
}

pub(super) async fn get_root() -> axum::Json<Root> {
    todo!()
}
"#;

pub(super) const REACHABLE_SOURCE: &str = r#"use serde::{Serialize, Deserialize};
use std::collections::HashMap;

#[derive(Serialize, Deserialize)]
pub struct Root {
    pub children: Vec<Child>,
    pub nested: Option<Vec<Grand>>,
    pub by_name: HashMap<String, Child>,
    pub cycle: Option<Box<CycleA>>,
}

#[derive(Serialize, Deserialize)]
pub struct Child {
    pub leaf: Option<Leaf>,
}

#[derive(Serialize, Deserialize)]
pub struct Grand {
    pub value: String,
}

#[derive(Serialize, Deserialize)]
pub struct Leaf {
    pub value: String,
}

#[derive(Serialize, Deserialize)]
pub struct CycleA {
    pub b: Option<CycleB>,
}

#[derive(Serialize, Deserialize)]
pub struct CycleB {
    pub a: Option<CycleA>,
}

#[derive(Serialize, Deserialize)]
pub struct Unused {
    pub value: String,
}
"#;

#[test]
pub(super) fn reachable_discover_parks_unreachable_with_transitive_refs_and_all_re_enables() {
    let (_dir, repo) = rust_repo(REACHABLE_SOURCE);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover reachable");

    assert_eq!(summary.schema_selection, SchemaSelection::Reachable);
    assert_eq!(summary.schemas_discovered, 7);
    assert_eq!(summary.schemas_reachable, 6);
    assert_eq!(summary.schemas_enqueued, 6);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());

    let store = app.store().expect("store");
    for name in ["Root", "Child", "Grand", "Leaf", "CycleA", "CycleB"] {
        let task = store
            .get_task(&format!("schema:{name}"))
            .expect("get schema")
            .unwrap_or_else(|| panic!("missing schema task {name}"));
        assert_eq!(task.status, TaskStatus::Pending, "{name}");
    }
    let unused = store
        .get_task("schema:Unused")
        .expect("get schema")
        .expect("Unused task row is visible");
    assert_eq!(unused.status, TaskStatus::Excluded);
    let TaskPayload::Schema(payload) =
        TaskPayload::from_json(unused.payload_json.as_deref().expect("payload")).expect("parse")
    else {
        panic!("expected schema payload");
    };
    assert_eq!(
        payload.excluded_reason.as_deref(),
        Some("unreachable_schema")
    );
    assert_eq!(
        payload.source_spans.property_metadata["value"].type_refs,
        Vec::<String>::new()
    );
    let root = store
        .get_task("schema:Root")
        .expect("get root")
        .expect("root");
    let TaskPayload::Schema(root_payload) =
        TaskPayload::from_json(root.payload_json.as_deref().expect("payload")).expect("parse")
    else {
        panic!("expected schema payload");
    };
    let metadata = &root_payload.source_spans.property_metadata;
    assert!(metadata["children"].type_refs.contains(&"Child".to_owned()));
    assert!(metadata["nested"].type_refs.contains(&"Grand".to_owned()));
    assert!(metadata["by_name"].type_refs.contains(&"Child".to_owned()));
    assert!(metadata["cycle"].type_refs.contains(&"CycleA".to_owned()));

    let report = app.report().expect("report");
    assert_eq!(
        report.schema_coverage,
        SchemaCoverage {
            total: 7,
            done: 0,
            pending: 6,
            claimed: 0,
            excluded: 1,
            reachable: 6,
            parked: 1,
            excluded_reasons: std::collections::BTreeMap::from([(
                "unreachable_schema".to_owned(),
                1
            )]),
        }
    );

    let all = app
        .discover_with_options(
            &[],
            DiscoverOptions::new().with_schemas(SchemaSelection::All),
        )
        .expect("discover all");
    assert_eq!(all.schema_selection, SchemaSelection::All);
    assert_eq!(all.schemas_discovered, 7);
    assert_eq!(all.schemas_reachable, 7);
    assert_eq!(all.schemas_enqueued, 7);
    assert_eq!(all.schemas_parked, 0);
    assert_eq!(
        app.store()
            .expect("store")
            .list_tasks(Some(TaskKind::Schema), Some(TaskStatus::Pending))
            .expect("pending")
            .len(),
        7
    );

    let reachable_again = app.discover(&[]).expect("discover reachable again");
    assert_eq!(reachable_again.schemas_reachable, 6);
    assert_eq!(reachable_again.schemas_parked, 1);
    let report_all = app.report().expect("report");
    assert_eq!(report_all.schema_coverage.parked, 1);
    assert_eq!(report_all.schema_coverage.reachable, 6);
}

pub(super) const UNKNOWN_SEED_SOURCE: &str = r#"use serde::Serialize;

#[derive(Serialize)]
pub struct OnlySchema {
    pub value: String,
}
"#;

#[test]
pub(super) fn unknown_handler_seed_falls_back_to_all_schemas_and_reports_warning() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", UNKNOWN_SEED_SOURCE),
        (
            "src/server.rs",
            r#"use axum::{Router, routing::get};
pub fn build() -> Router {
    Router::new().route("/mystery", get(missing_handler))
}
"#,
        ),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 1);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 0);
    assert!(summary.schema_fallback_all);
    assert_eq!(summary.unknown_seed_routes, vec!["route:GET /mystery"]);
    let task = app
        .store()
        .expect("store")
        .get_task("schema:OnlySchema")
        .expect("get schema")
        .expect("schema task");
    assert_eq!(task.status, TaskStatus::Pending);
}

#[test]
pub(super) fn known_handler_without_schema_seeds_parks_unreferenced_schemas() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", UNKNOWN_SEED_SOURCE),
        (
            "src/server.rs",
            r#"use axum::{Router, routing::get, Json, response::IntoResponse, http::StatusCode};
use serde_json::json;
pub fn build() -> Router {
    Router::new().route("/health", get(health))
}
pub(super) async fn health() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({"status": "ok"})))
}
"#,
        ),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 1);
    assert_eq!(summary.schemas_reachable, 0);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    let task = app
        .store()
        .expect("store")
        .get_task("schema:OnlySchema")
        .expect("get schema")
        .expect("schema task");
    assert_eq!(task.status, TaskStatus::Excluded);
}

pub(super) const PYTHON_REACHABLE_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class Child(TypedDict):
    value: str


class Grand(TypedDict):
    value: str


class Leaf(TypedDict):
    value: str


class RunSummary(TypedDict):
    child: Child
    items: list[Grand]
    mapping: dict[str, Leaf]


class Unused(TypedDict):
    value: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"

    async def get(self, request) -> RunSummary:
        return self.json({"ok": True})
"#;

pub(super) const PYTHON_UNKNOWN_SOURCE: &str = r#"from typing import TypedDict

from homeassistant.components.http import HomeAssistantView


class RunSummary(TypedDict):
    id: str


class ApiStatusView(HomeAssistantView):
    url = "/api/status"
    name = "api:status"

    async def get(self, request):
        return self.json({"ok": True})
"#;

#[test]
pub(super) fn python_handler_annotations_seed_reachable_schemas() {
    let (_dir, repo) = write_repo(&[(
        "homeassistant/components/api/views.py",
        PYTHON_REACHABLE_SOURCE,
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 5);
    assert_eq!(summary.schemas_reachable, 4);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all);
    assert!(summary.unknown_seed_routes.is_empty());
    let store = app.store().expect("store");
    for name in ["RunSummary", "Child", "Grand", "Leaf"] {
        assert_eq!(
            store
                .get_task(&format!("schema:{name}"))
                .expect("get")
                .expect("row")
                .status,
            TaskStatus::Pending,
            "{name}"
        );
    }
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );
}

#[test]
pub(super) fn python_unannotated_view_handler_falls_back_to_all_schemas() {
    let (_dir, repo) = write_repo(&[(
        "homeassistant/components/api/views.py",
        PYTHON_UNKNOWN_SOURCE,
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 1);
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 0);
    assert!(summary.schema_fallback_all);
    assert_eq!(summary.unknown_seed_routes, vec!["route:GET /api/status"]);
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:RunSummary")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
}

#[test]
pub(super) fn cli_discover_schemas_flag_defaults_reachable_and_accepts_all() {
    let cli = Cli::try_parse_from(["nasca", "discover"]).expect("default discover");
    match cli.command {
        CliCommand::Discover(args) => assert_eq!(args.schemas, SchemasArg::Reachable),
        other => panic!("expected discover, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["nasca", "discover", "--schemas", "all"])
        .expect("discover --schemas all");
    match cli.command {
        CliCommand::Discover(args) => assert_eq!(args.schemas, SchemasArg::All),
        other => panic!("expected discover, got {other:?}"),
    }
    let cli = Cli::try_parse_from(["nasca", "discover", "--schemas", "reachable"])
        .expect("discover --schemas reachable");
    match cli.command {
        CliCommand::Discover(args) => assert_eq!(args.schemas, SchemasArg::Reachable),
        other => panic!("expected discover, got {other:?}"),
    }
    let err = Cli::try_parse_from(["nasca", "discover", "--schemas", "everything"])
        .expect_err("invalid schemas value is a clap usage error");
    assert_eq!(err.kind(), clap::error::ErrorKind::InvalidValue);
}

#[test]
pub(super) fn cli_binary_reports_usage_error_for_invalid_schemas_value() {
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_nasca"))
        .args(["discover", "--schemas", "everything", "--json"])
        .output()
        .expect("spawn nasca");
    assert_eq!(status.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&status.stderr);
    assert!(stderr.contains("usage_error"), "{stderr}");
}

#[test]
pub(super) fn rust_body_inspection_collects_impl_and_response_schema_seeds() {
    let source = r#"use serde::Serialize;

#[derive(Serialize)]
pub struct Foo { pub value: String }
#[derive(Serialize)]
pub struct Bar { pub value: String }
#[derive(Serialize)]
pub struct Baz { pub value: String }
#[derive(Serialize)]
pub struct Qux { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let routes = r#"use axum::{Router, routing::get, Json, response::{IntoResponse, Response}, http::StatusCode};
pub fn build() -> Router {
    Router::new()
        .route("/impl-struct", get(impl_struct))
        .route("/response-unit", get(response_unit))
        .route("/response-let", get(response_let))
        .route("/impl-turbofish", get(impl_turbofish))
}
pub(super) async fn impl_struct() -> impl IntoResponse {
    Json(Foo { value: String::new() })
}
pub(super) async fn response_unit() -> Response {
    (StatusCode::OK, Json(Bar)).into_response()
}
pub(super) async fn response_let() -> axum::response::Response {
    let baz: Baz = todo!();
    Json(baz).into_response()
}
pub(super) async fn impl_turbofish() -> impl IntoResponse {
    Json::<Qux>(todo!())
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_discovered, 5);
    assert_eq!(summary.schemas_reachable, 4);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all, "{summary:?}");
    assert!(summary.unknown_seed_routes.is_empty(), "{summary:?}");
    let store = app.store().expect("store");
    for name in ["Foo", "Bar", "Baz", "Qux"] {
        assert_eq!(
            store
                .get_task(&format!("schema:{name}"))
                .expect("get")
                .expect("row")
                .status,
            TaskStatus::Pending,
            "{name}"
        );
    }
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );
}

#[test]
pub(super) fn rust_resolvable_impl_helper_does_not_fail_open_and_unresolved_helper_does() {
    let source = r#"use serde::Serialize;
#[derive(Serialize)]
pub struct Used { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let ok_routes = r#"use axum::{Router, routing::get, Json, response::IntoResponse};
use serde_json::json;
pub fn build() -> Router {
    Router::new().route("/ok", get(ok_handler))
}
pub(super) async fn ok_handler() -> Json<Used> {
    let _ = ok().await;
    todo!()
}
pub(super) async fn ok() -> impl IntoResponse {
    Json(json!({"ok": true}))
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", ok_routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.schemas_reachable, 1);
    assert_eq!(summary.schemas_parked, 1);
    assert!(!summary.schema_fallback_all, "{summary:?}");
    assert!(summary.unknown_seed_routes.is_empty(), "{summary:?}");
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Used")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
    assert_eq!(
        app.store()
            .expect("store")
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Excluded
    );

    let bad_routes = r#"use axum::{Router, routing::get, Json, response::IntoResponse};
pub fn build() -> Router {
    Router::new().route("/bad", get(bad_handler))
}
pub(super) async fn bad_handler() -> Json<Used> {
    let _ = bad().await;
    todo!()
}
pub(super) async fn bad() -> impl IntoResponse {
    Json(some_unknown_value())
}
"#;
    let (_dir2, repo2) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", bad_routes),
    ]);
    let mut bad_app = App::init(&repo2).expect("init workspace");
    let bad_summary = bad_app.discover(&[]).expect("discover");
    assert!(bad_summary.schema_fallback_all, "{bad_summary:?}");
    assert_eq!(bad_summary.schemas_parked, 0);
    assert_eq!(bad_summary.schemas_reachable, 2);
    assert_eq!(bad_summary.unknown_seed_routes, vec!["route:GET /bad"]);
    assert_eq!(
        bad_app
            .store()
            .expect("store")
            .get_task("schema:Unused")
            .expect("get")
            .expect("row")
            .status,
        TaskStatus::Pending
    );
}

#[test]
pub(super) fn reachable_park_preserves_claimed_and_done_schema_rows_and_counts_storage() {
    let source = r#"use serde::Serialize;
#[derive(Serialize)]
pub struct Claimed { pub value: String }
#[derive(Serialize)]
pub struct Done { pub value: String }
#[derive(Serialize)]
pub struct Root { pub value: String }
#[derive(Serialize)]
pub struct Unused { pub value: String }
"#;
    let routes = r#"use axum::{Router, routing::get};
pub fn build() -> Router {
    Router::new().route("/root", get(get_root))
}
pub(super) async fn get_root() -> axum::Json<Root> { todo!() }
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/domain.rs", source),
        ("src/server.rs", routes),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let all = app
        .discover_with_options(
            &[],
            DiscoverOptions::new().with_schemas(SchemaSelection::All),
        )
        .expect("discover all");
    assert_eq!(all.schemas_reachable, 4);

    // Sorted schema order is Claimed, Done, Root, Unused; claim Claimed and
    // mark Done terminal through the store before switching to reachable.
    let claimed_batch = app
        .next(Some(TaskKind::Schema), 1)
        .expect("claim Claimed schema");
    assert_eq!(claimed_batch.tasks[0].task_id, "schema:Claimed");
    let claim_id = claimed_batch.claim_id;
    app.store_mut()
        .expect("store")
        .set_task_status("schema:Done", TaskStatus::Done)
        .expect("mark Done");

    let reachable = app.discover(&[]).expect("discover reachable");
    assert_eq!(reachable.schemas_discovered, 4);
    assert_eq!(reachable.schemas_parked, 1, "{reachable:?}");
    assert_eq!(reachable.schemas_reachable, 3, "{reachable:?}");
    assert_eq!(reachable.schemas_enqueued, 3, "{reachable:?}");
    let store = app.store().expect("store");
    let claimed = store
        .get_task("schema:Claimed")
        .expect("get")
        .expect("claimed row");
    assert_eq!(claimed.status, TaskStatus::Claimed);
    assert_eq!(claimed.claim_id.as_deref(), Some(claim_id.as_str()));
    let done = store
        .get_task("schema:Done")
        .expect("get")
        .expect("done row");
    assert_eq!(done.status, TaskStatus::Done);
    for task in [&claimed, &done] {
        let TaskPayload::Schema(payload) =
            TaskPayload::from_json(task.payload_json.as_deref().expect("payload")).expect("parse")
        else {
            panic!("expected schema payload");
        };
        assert_eq!(
            payload.excluded_reason, None,
            "preserved {} row must not carry excluded_reason",
            task.id
        );
    }
    let unused = store
        .get_task("schema:Unused")
        .expect("get")
        .expect("unused row");
    assert_eq!(unused.status, TaskStatus::Excluded);
    let TaskPayload::Schema(unused_payload) =
        TaskPayload::from_json(unused.payload_json.as_deref().expect("payload")).expect("parse")
    else {
        panic!("expected schema payload");
    };
    assert_eq!(
        unused_payload.excluded_reason.as_deref(),
        Some("unreachable_schema")
    );
    let report = app.report().expect("report");
    assert_eq!(report.schema_coverage.total, 4);
    assert_eq!(report.schema_coverage.done, 1);
    assert_eq!(report.schema_coverage.claimed, 1);
    assert_eq!(report.schema_coverage.pending, 1);
    assert_eq!(report.schema_coverage.excluded, 1);
    assert_eq!(report.schema_coverage.parked, 1);
    assert_eq!(report.schema_coverage.reachable, 3);

    let all_again = app
        .discover_with_options(
            &[],
            DiscoverOptions::new().with_schemas(SchemaSelection::All),
        )
        .expect("discover all again");
    assert_eq!(all_again.schemas_parked, 0);
    assert_eq!(all_again.schemas_reachable, 4);
    assert_eq!(all_again.schemas_enqueued, 4);
    let store = app.store().expect("store");
    let claimed_again = store
        .get_task("schema:Claimed")
        .expect("get")
        .expect("claimed row");
    assert_eq!(claimed_again.status, TaskStatus::Claimed);
    assert_eq!(claimed_again.claim_id.as_deref(), Some(claim_id.as_str()));
    assert_eq!(
        store
            .get_task("schema:Done")
            .expect("get")
            .expect("done row")
            .status,
        TaskStatus::Done
    );
    assert_eq!(
        store
            .get_task("schema:Unused")
            .expect("get")
            .expect("unused row")
            .status,
        TaskStatus::Pending
    );
}
