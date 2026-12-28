use super::helpers::*;
use super::*;

const UNSUPPORTED_ROUTE_SOURCE: &str = "pub struct Note {\n    pub id: String,\n}\n\npub fn register() {\n    let router = make();\n    router.route(\"/api/notes\", get(list_notes));\n}\n\nasync fn list_notes() -> Json<Vec<Note>> {\n    todo!()\n}\n";

#[test]
fn register_route_enqueues_pending_agent_task_with_payload_and_schema_index() {
    let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");

    // Seed one verified schema fragment so the route payload's schema
    // index is populated from verified fragments.
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Note".to_owned(),
        name: "Note".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: cite_in_source(
            UNSUPPORTED_ROUTE_SOURCE,
            "src/routes.rs",
            "pub struct Note {",
        ),
        description: None,
        properties: BTreeMap::new(),
    };
    let row = verified_fragment_from_draft(
        &DraftFragment::Schema(schema),
        schema_evidence_with_kept("Note", &["/components/schemas/Note"]),
        1,
        "2026-01-01T00:00:00Z",
    )
    .expect("verified fragment row");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("upsert schema fragment");

    let operation = cite_in_source(
        UNSUPPORTED_ROUTE_SOURCE,
        "src/routes.rs",
        "router.route(\"/api/notes\"",
    );
    let handler = cite_in_source(
        UNSUPPORTED_ROUTE_SOURCE,
        "src/routes.rs",
        "async fn list_notes",
    );
    let input = RegisterRouteInput::new("get", "/api/notes", operation.clone())
        .with_handler_citation(handler.clone());
    let result = app.register_route(&input).expect("register fallback route");

    assert_eq!(result.task_id, "route:GET /api/notes");
    assert_eq!(result.method, Method::Get);
    assert_eq!(result.path, "/api/notes");
    assert_eq!(result.transport, Transport::Http);
    assert_eq!(result.operation_citation, operation);
    assert_eq!(result.handler_citation, Some(handler.clone()));
    assert_eq!(result.discovery_source, DiscoverySource::AgentRegistered);
    assert_eq!(result.status, TaskStatus::Pending);

    let store = app.store().expect("store");
    let tasks = store
        .list_tasks(Some(TaskKind::Route), None)
        .expect("route tasks");
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.id, "route:GET /api/notes");
    assert_eq!(task.kind, TaskKind::Route);
    assert_eq!(task.target_key, "GET /api/notes");
    assert_eq!(task.transport.as_deref(), Some("http"));
    assert_eq!(task.discovery_source.as_deref(), Some("agent_registered"));
    assert_eq!(task.status, TaskStatus::Pending);
    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse route payload");
    let TaskPayload::Route(route) = payload else {
        panic!("expected route payload");
    };
    assert_eq!(route.method, Method::Get);
    assert_eq!(route.path, "/api/notes");
    assert_eq!(route.discovery_source, DiscoverySource::AgentRegistered);
    assert_eq!(route.source_spans.route_span, Some(operation));
    assert_eq!(route.source_spans.handler_span, Some(handler));
    assert_eq!(route.schema_index.len(), 1);
    assert_eq!(route.schema_index[0].name, "Note");
    assert_eq!(
        route.schema_index[0].task_id.as_deref(),
        Some("schema:Note")
    );
}

#[test]
fn register_route_rejects_bad_method_path_and_citations_without_enqueuing() {
    let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");
    let valid = cite_in_source(
        UNSUPPORTED_ROUTE_SOURCE,
        "src/routes.rs",
        "router.route(\"/api/notes\"",
    );
    let mut bad_snippet = valid.clone();
    bad_snippet.snippet = "router.route(\"/api/notes\", get(other))".to_owned();

    let err = app
        .register_route(&RegisterRouteInput::new(
            "GET",
            "/api/notes",
            bad_snippet.clone(),
        ))
        .expect_err("snippet mismatch must fail");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::CitationFailed {
                which: crate::adapters::fallback::CitedElement::Operation,
                drop_reason: DropReason::SnippetMismatch,
                ..
            }
        )
    ));

    let err = app
        .register_route(&RegisterRouteInput::new(
            "FETCH",
            "/api/notes",
            valid.clone(),
        ))
        .expect_err("invalid method must fail");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::InvalidMethod { ref value }
        ) if value == "FETCH"
    ));

    let err = app
        .register_route(&RegisterRouteInput::new("GET", "api/notes", valid.clone()))
        .expect_err("invalid path must fail");
    assert!(matches!(
        err,
        AppError::RegisterRoute(crate::adapters::fallback::RegisterRouteError::InvalidPath { .. })
    ));

    let err = app
        .register_route(
            &RegisterRouteInput::new("GET", "/api/notes", valid).with_handler_citation(bad_snippet),
        )
        .expect_err("handler citation failure must fail");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::CitationFailed {
                which: crate::adapters::fallback::CitedElement::Handler,
                drop_reason: DropReason::SnippetMismatch,
                ..
            }
        )
    ));

    let tasks = app
        .store()
        .expect("store")
        .list_tasks(None, None)
        .expect("tasks");
    assert!(
        tasks.is_empty(),
        "no task may be enqueued on failure: {tasks:?}"
    );
}

#[test]
fn register_route_refuses_to_override_deterministic_discovered_route() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let citation = cite_in_source(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\"");
    let err = app
        .register_route(&RegisterRouteInput::new("GET", "/api/runs", citation))
        .expect_err("deterministic route cannot be overridden");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::OverridesDeterministicRoute {
                method: Method::Get,
                ref path,
                existing_transport: Transport::Http,
            }
        ) if path == "/api/runs"
    ));
    let tasks = app
        .store()
        .expect("store")
        .list_tasks(Some(TaskKind::Route), None)
        .expect("route tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].discovery_source.as_deref(), Some("adapter_static"));
}

#[test]
fn register_route_refuses_override_without_prior_discover() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let citation = cite_in_source(AXUM_SOURCE, "src/server.rs", ".route(\"/api/runs\"");
    let err = app
        .register_route(&RegisterRouteInput::new("GET", "/api/runs", citation))
        .expect_err("fresh adapter discovery must still detect the override");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::OverridesDeterministicRoute {
                method: Method::Get,
                ref path,
                ..
            }
        ) if path == "/api/runs"
    ));
    let tasks = app
        .store()
        .expect("store")
        .list_tasks(Some(TaskKind::Route), None)
        .expect("route tasks");
    assert!(tasks.is_empty(), "nothing must be enqueued: {tasks:?}");
}

#[test]
fn register_route_rejects_duplicate_agent_route_and_keeps_single_task() {
    let (_dir, repo) = write_repo(&[("src/routes.rs", UNSUPPORTED_ROUTE_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");
    let citation = cite_in_source(
        UNSUPPORTED_ROUTE_SOURCE,
        "src/routes.rs",
        "router.route(\"/api/notes\"",
    );
    let input = RegisterRouteInput::new("GET", "/api/notes", citation);
    app.register_route(&input)
        .expect("first registration succeeds");
    let err = app
        .register_route(&input)
        .expect_err("second registration is a duplicate error");
    assert!(matches!(
        err,
        AppError::RegisterRoute(
            crate::adapters::fallback::RegisterRouteError::DuplicateAgentRegisteredRoute {
                method: Method::Get,
                ref path,
            }
        ) if path == "/api/notes"
    ));
    let tasks = app
        .store()
        .expect("store")
        .list_tasks(Some(TaskKind::Route), None)
        .expect("route tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0].discovery_source.as_deref(),
        Some("agent_registered")
    );
}
