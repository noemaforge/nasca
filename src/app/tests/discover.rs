use super::helpers::*;
use super::*;

#[test]
fn discover_enqueues_schema_then_routes_and_records_exclusions() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");

    assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
    assert_eq!(summary.schemas_enqueued, 1);
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 1);
    assert_eq!(
        summary.tasks_total,
        app.store().expect("store").count_tasks().expect("count")
    );
    assert_eq!(summary.tasks_total, 3);

    let tasks = app
        .store()
        .expect("store")
        .list_tasks(None, None)
        .expect("list tasks");
    assert_eq!(
        tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "schema:RunSummary",
            "route:GET /api/runs",
            "exclude:GET /operator",
        ]
    );
    let schema_task = &tasks[0];
    assert_eq!(schema_task.kind, TaskKind::Schema);
    assert_eq!(schema_task.target_key, "RunSummary");
    assert_eq!(schema_task.status, TaskStatus::Pending);
    assert_eq!(
        schema_task.discovery_source.as_deref(),
        Some("adapter_static")
    );
    assert_eq!(schema_task.transport, None);

    let route_task = &tasks[1];
    assert_eq!(route_task.kind, TaskKind::Route);
    assert_eq!(route_task.target_key, "GET /api/runs");
    assert_eq!(route_task.transport.as_deref(), Some("http"));
    assert_eq!(
        route_task.discovery_source.as_deref(),
        Some("adapter_static")
    );

    let schema_payload =
        TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
            .expect("parse schema payload");
    let TaskPayload::Schema(schema) = schema_payload else {
        panic!("expected schema payload");
    };
    assert_eq!(schema.schema_name, "RunSummary");
    assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
    assert!(
        schema
            .source_spans
            .declaration_span
            .as_ref()
            .expect("declaration span")
            .snippet
            .contains("struct RunSummary")
    );
    assert!(schema.source_spans.property_spans.contains_key("id"));
    assert!(schema.schema_index.is_empty());

    let route_payload =
        TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
            .expect("parse route payload");
    let TaskPayload::Route(route) = route_payload else {
        panic!("expected route payload");
    };
    assert_eq!(route.method, Method::Get);
    assert_eq!(route.path, "/api/runs");
    assert_eq!(route.transport, Transport::Http);
    let route_span = route.source_spans.route_span.expect("route span");
    assert!(route_span.snippet.contains("/api/runs"));
    let handler_span = route.source_spans.handler_span.expect("handler span");
    assert!(handler_span.snippet.contains("get_runs"));

    let excluded = app
        .store()
        .expect("store")
        .list_tasks(None, Some(TaskStatus::Excluded))
        .expect("list excluded");
    assert_eq!(excluded.len(), 1);
    assert_eq!(excluded[0].id, "exclude:GET /operator");
    assert_eq!(excluded[0].target_key, "GET /operator");
    assert_eq!(excluded[0].status, TaskStatus::Excluded);
    let payload = TaskPayload::from_json(
        excluded[0]
            .payload_json
            .as_deref()
            .expect("exclusion payload"),
    )
    .expect("parse exclusion payload");
    let TaskPayload::Requeue(requeue) = payload else {
        panic!("expected requeue-shaped exclusion payload");
    };
    assert_eq!(requeue.reason, "route_service");
    assert_eq!(requeue.target_key, "GET /operator");
}

#[test]
fn discover_persists_adapter_declared_title_and_version() {
    let (_dir, repo) = fastapi_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.title.as_deref(), Some("Poocha API"));
    assert_eq!(summary.version.as_deref(), Some("0.5.0"));
    // The hidden route is a recorded exclusion, not a task.
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 1);
    assert_eq!(
        summary.exclusions_by_reason.get("hidden_from_schema"),
        Some(&1)
    );

    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(meta.spec_title.as_deref(), Some("Poocha API"));
    assert_eq!(meta.spec_version.as_deref(), Some("0.5.0"));

    let assembled = app.assemble(false).expect("assemble");
    assert_eq!(assembled.title, "Poocha API");
    assert_eq!(assembled.api_version, "0.5.0");
}

#[test]
fn assemble_flags_override_adapter_declared_metadata() {
    let (_dir, repo) = fastapi_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let assembled = app
        .assemble_with_options(&AssembleOptions {
            title: Some("Flag API".to_owned()),
            api_version: Some("9.9.9".to_owned()),
            ..AssembleOptions::default()
        })
        .expect("assemble with flags");
    assert_eq!(assembled.title, "Flag API");
    assert_eq!(assembled.api_version, "9.9.9");
}

#[test]
fn rediscovery_does_not_clobber_persisted_metadata() {
    let (_dir, repo) = fastapi_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    // An assemble flag persists its override into meta...
    app.assemble_with_options(&AssembleOptions {
        title: Some("Flag API".to_owned()),
        ..AssembleOptions::default()
    })
    .expect("assemble with flag");
    // ...and a later discovery leaves the persisted value alone.
    let summary = app.discover(&[]).expect("discover again");
    assert_eq!(summary.title.as_deref(), Some("Poocha API"));
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(meta.spec_title.as_deref(), Some("Flag API"));
    let assembled = app.assemble(false).expect("assemble again");
    assert_eq!(assembled.title, "Flag API");
}

#[test]
fn blank_app_metadata_seed_does_not_poison_the_workspace() {
    let (_dir, repo) = write_repo(&[(
        "proxy/app.py",
        "from fastapi import FastAPI\n\napp = FastAPI(title=\"\", version=\"\")\n",
    )]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.title, None);
    assert_eq!(summary.version, None);
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(meta.spec_title, None);
    assert_eq!(meta.spec_version, None);
    // A blank seed must not make assemble fail validation or emit blanks.
    let assembled = app.assemble(false).expect("assemble");
    assert!(!assembled.title.trim().is_empty(), "{assembled:?}");
    assert_eq!(assembled.api_version, "0.1.0");
}

#[test]
fn discovery_repairs_blank_persisted_metadata() {
    let (_dir, repo) = fastapi_repo();
    let mut app = App::init(&repo).expect("init workspace");
    {
        let store = app.store_mut().expect("store");
        let mut meta = store.get_meta().expect("meta").expect("row");
        meta.spec_title = Some(String::new());
        meta.spec_version = Some("   ".to_owned());
        store.set_meta(&meta).expect("set blank meta");
    }
    app.discover(&[]).expect("discover");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(meta.spec_title.as_deref(), Some("Poocha API"));
    assert_eq!(meta.spec_version.as_deref(), Some("0.5.0"));
    let assembled = app.assemble(false).expect("assemble");
    assert_eq!(assembled.title, "Poocha API");
    assert_eq!(assembled.api_version, "0.5.0");
}

#[test]
fn discover_supports_python_ha_fixture_and_route_metadata() {
    let (_dir, repo) = python_ha_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("row");
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&meta.adapters_json).expect("adapters"),
        vec!["python-ha".to_owned()]
    );

    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.adapters_used, vec!["python-ha".to_owned()]);
    assert_eq!(summary.schemas_enqueued, 1);
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 0);

    let schema_task = app
        .store()
        .expect("store")
        .get_task("schema:RunSummary")
        .expect("get schema")
        .expect("schema task");
    assert_eq!(schema_task.kind, TaskKind::Schema);
    let route_task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/status")
        .expect("get route")
        .expect("route task");
    let payload =
        TaskPayload::from_json(route_task.payload_json.as_deref().expect("route payload"))
            .expect("parse route payload");
    let TaskPayload::Route(route) = payload else {
        panic!("expected route payload");
    };
    assert_eq!(
        route.security,
        Some(SecurityHint {
            requires_auth: false
        })
    );
    assert_eq!(route.view_name.as_deref(), Some("api:status"));
    assert!(
        route
            .source_spans
            .handler_span
            .expect("handler span")
            .snippet
            .contains("async def get")
    );
}

#[test]
fn discover_is_idempotent_and_preserves_existing_status() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let first = app.discover(&[]).expect("discover");
    let claimed = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
    let claim_id = claimed.claim_id;
    let task_id = claimed.tasks[0].task_id.clone();

    let second = app.discover(&[]).expect("discover again");
    assert_eq!(second.adapters_used, first.adapters_used);
    assert_eq!(second.schemas_enqueued, first.schemas_enqueued);
    assert_eq!(second.routes_enqueued, first.routes_enqueued);
    assert_eq!(second.exclusions, first.exclusions);
    assert_eq!(second.tasks_total, first.tasks_total);
    assert_eq!(
        app.store().expect("store").count_tasks().expect("count"),
        first.tasks_total
    );

    let task = app
        .store()
        .expect("store")
        .get_task(&task_id)
        .expect("get task")
        .expect("task");
    assert_eq!(task.status, TaskStatus::Claimed);
    assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
    let excluded = app
        .store()
        .expect("store")
        .list_tasks(None, Some(TaskStatus::Excluded))
        .expect("excluded");
    assert_eq!(excluded.len(), 1);
}

#[test]
fn discover_rejects_invalid_include_patterns() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");

    let empty = app
        .discover(&["   ".to_owned()])
        .expect_err("empty include");
    assert!(matches!(
        empty,
        AppError::InvalidGlobPattern { ref pattern, .. } if pattern == "   "
    ));
    let control = app
        .discover(&["src/**\n".to_owned()])
        .expect_err("control include");
    assert!(matches!(control, AppError::InvalidGlobPattern { .. }));
    let pathological = format!("{}/x.rs", "{a,b}".repeat(15));
    let too_many = app
        .discover(std::slice::from_ref(&pathological))
        .expect_err("brace overflow");
    assert!(matches!(too_many, AppError::InvalidGlobPattern { .. }));

    // Valid includes still work and are forwarded to adapters.
    let summary = app.discover(&["src/**".to_owned()]).expect("valid include");
    assert_eq!(summary.routes_enqueued, 1);
    let none = App::init(&repo)
        .expect("init")
        .discover(&["docs/**".to_owned()])
        .expect("non-matching include");
    assert_eq!(none.schemas_enqueued, 0);
    assert_eq!(none.routes_enqueued, 0);
}

#[test]
fn discover_excludes_test_code_by_default_and_records_exclusions() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        (
            "tests/route_test.rs",
            r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-only", get(test_route))
}
async fn test_route() {}
"#,
        ),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.routes_enqueued, 1);
    assert_eq!(summary.exclusions, 2);
    assert_eq!(summary.exclusions_by_reason.get("test_code"), Some(&1));
    assert_eq!(summary.exclusions_by_reason.get("route_service"), Some(&1));
    assert_eq!(
        summary.exclusions,
        summary.exclusions_by_reason.values().sum::<usize>(),
        "exclusion count must agree with the per-reason breakdown"
    );
    assert!(
        app.store()
            .expect("store")
            .get_task("route:GET /api/test-only")
            .expect("get task")
            .is_none(),
        "test route must not be enqueued"
    );
    let excluded = app
        .store()
        .expect("store")
        .list_tasks(None, Some(TaskStatus::Excluded))
        .expect("excluded tasks");
    assert_eq!(excluded.len(), 1);
    assert_eq!(excluded[0].id, "exclude:GET /operator");

    let (_dir2, repo2) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        (
            "tests/route_test.rs",
            r#"use axum::{Router, routing::get};
fn build() -> Router {
    Router::new().route("/api/test-only", get(test_route))
}
async fn test_route() {}
"#,
        ),
    ]);
    let mut included_app = App::init(&repo2).expect("init workspace");
    let included = included_app
        .discover_with_options(&[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    assert_eq!(included.routes_enqueued, 2);
    assert_eq!(included.exclusions, 1);
    assert!(
        !included.exclusions_by_reason.contains_key("test_code"),
        "{:?}",
        included.exclusions_by_reason
    );
    assert!(
        included_app
            .store()
            .expect("store")
            .get_task("route:GET /api/test-only")
            .expect("get task")
            .is_some()
    );
}
