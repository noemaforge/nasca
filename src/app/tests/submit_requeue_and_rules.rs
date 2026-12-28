use super::helpers::*;
use super::*;

#[test]
fn submit_requeue_updates_canonical_fragment_and_completes_requeue_task() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    // The full route fixture deliberately reuses the response schema as a
    // request body; drop it here so the submission is semantically clean
    // and this test stays about requeue completion.
    let mut route = t43_full_route();
    route.request_body = None;
    let first = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route.clone())),
        )
        .expect("first route submit");
    assert_eq!(first.dropped, 0);

    let mut requeue = Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
    requeue.payload_json = Some(
        TaskPayload::Requeue(RequeuePayload::new(
            "requeue:GET /api/runs",
            "GET /api/runs",
            "unexpectedStatus",
        ))
        .to_json()
        .expect("requeue payload"),
    );
    app.store_mut()
        .expect("store")
        .enqueue_task(&requeue)
        .expect("enqueue requeue");
    let requeue_batch = app
        .next(Some(TaskKind::Requeue), 10)
        .expect("claim requeue");
    assert_eq!(requeue_batch.tasks.len(), 1);
    assert_eq!(requeue_batch.tasks[0].task_id, "requeue:GET /api/runs");

    route.description = Some("Updated after probe mismatch.".to_owned());
    let updated = app
        .submit_fragment(
            &requeue_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("requeue submit");
    assert_eq!(updated.task_id, "route:GET /api/runs");
    assert_eq!(updated.claim_id, requeue_batch.claim_id);
    assert_conservation(&updated);

    let store = app.store().expect("store");
    let canonical = store
        .get_verified_fragment("route:GET /api/runs")
        .expect("get canonical")
        .expect("canonical row");
    assert!(
        canonical
            .fragment_json
            .contains("Updated after probe mismatch.")
    );
    let requeue_row = store
        .get_task("requeue:GET /api/runs")
        .expect("get requeue")
        .expect("requeue row");
    assert_eq!(requeue_row.status, TaskStatus::Done);
    let canonical_row = store
        .get_task("route:GET /api/runs")
        .expect("get canonical task")
        .expect("canonical task row");
    assert_eq!(canonical_row.status, TaskStatus::Done);
}

#[test]
fn submit_unsupported_framework_uses_empty_fail_closed_anchor_rules() {
    let (_dir, repo) = write_repo(&[("src/server.rs", T43_UNSUPPORTED_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");
    let meta = app
        .store()
        .expect("store")
        .get_meta()
        .expect("meta")
        .expect("meta row");
    assert_eq!(meta.adapters_json, "[]");
    let operation_citation = cite_in_source(
        T43_UNSUPPORTED_SOURCE,
        "src/server.rs",
        "router.route(\"/api/runs\"",
    );
    let input = RouteTaskInput::new(
        Method::Get,
        "/api/runs",
        Transport::Http,
        DiscoverySource::AdapterStatic,
        operation_citation,
        None,
    );
    let task = build_route_task(&input, &[]).expect("build route task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue route");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let route = t43_minimal_route(
        cite_in_source(
            T43_UNSUPPORTED_SOURCE,
            "src/server.rs",
            "router.route(\"/api/runs\"",
        ),
        cite_in_source(
            T43_UNSUPPORTED_SOURCE,
            "src/server.rs",
            "let response = Json(summary);",
        ),
    );
    let result = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect("submit unsupported route");
    assert_eq!(result.proposed, 2);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 1);
    assert_eq!(result.drops[0].drop_reason, "anchorMismatch");
    assert_eq!(
        result.drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/200"
    );
}

#[test]
fn dependency_derivation_treats_explicitly_incomplete_seed_analysis_as_unknown() {
    let route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    let index = schema_index();
    let payload = TaskPayload::Route(RouteTaskPayload {
        task_id: route.task_id.clone(),
        method: route.method,
        path: route.path.clone(),
        transport: route.transport,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans::for_route(
            route.operation_citation.clone(),
            Some(route.handler_citation.clone()),
            BTreeMap::new(),
        ),
        schema_index: index.clone(),
        security: None,
        view_name: None,
        path_constraints: BTreeMap::new(),
        schema_seeds: vec!["RunSummary".to_owned()],
        schema_seed_unknown: Some(true),
        excluded_reason: None,
    });
    let derived = derive_dependencies(
        &DraftFragment::Route(Box::new(route)),
        Some(&payload),
        &index,
    );
    let operation = derived
        .get(&route_pointer("GET", "/api/runs"))
        .expect("operation dependencies");
    // An explicitly incomplete seed analysis is unknown even though one
    // seed was found (review M1); the found seed is still recorded.
    assert_eq!(operation.status, DependencyStatus::Unknown);
    assert!(
        operation
            .depends_on
            .iter()
            .any(|dependency| dependency.name.as_deref() == Some("RunSummary")),
        "{operation:?}"
    );
}

#[test]
fn submit_rejects_schema_source_kind_mismatch_without_mutating() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let input = SchemaTaskInput::new(
        "RunSummary",
        SourceKind::LlmDraft,
        cite_t43("src/server.rs", "pub struct RunSummary {"),
    );
    let task = build_schema_task(&input, &[]).expect("build llm schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    assert_eq!(
        batch.tasks[0].source_kind,
        Some(SourceKind::LlmDraft),
        "task payload records llm_draft"
    );

    // The task was claimed as llm_draft; the fragment must not be able to
    // self-declare deterministic_static and bypass the citation gate.
    let mut fragment = t43_schema_fragment();
    assert_eq!(fragment.source_kind, SourceKind::DeterministicStatic);
    let err = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment.clone()))
        .expect_err("source_kind mismatch must be rejected");
    assert!(matches!(
        err,
        AppError::SourceKindMismatch {
            ref task_id,
            expected: SourceKind::LlmDraft,
            submitted: SourceKind::DeterministicStatic,
        } if task_id == "schema:RunSummary"
    ));
    {
        let store = app.store().expect("store");
        assert_eq!(store.count_verified_fragments().expect("count"), 0);
        assert_eq!(store.count_kept_elements().expect("count"), 0);
        assert_eq!(store.count_drops().expect("count"), 0);
        let row = store
            .get_task("schema:RunSummary")
            .expect("get task")
            .expect("task row");
        assert_eq!(row.status, TaskStatus::Claimed);
        assert_eq!(row.claim_id.as_deref(), Some(batch.claim_id.as_str()));
    }

    // A matching llm_draft fragment still completes normally.
    fragment.source_kind = SourceKind::LlmDraft;
    let result = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment))
        .expect("matching source_kind accepted");
    assert_eq!(result.dropped, 0);
    assert_eq!(result.kept, 5);
}

#[test]
fn anchor_identifier_from_pointer_handles_items_names_and_nested_arrays() {
    // Real names called `items` under every structural parent keep their
    // own identifier.
    assert_eq!(
        anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/items"),
        "items"
    );
    assert_eq!(
        anchor_identifier_from_pointer("/components/schemas/items"),
        "items"
    );
    assert_eq!(
        anchor_identifier_from_pointer("/paths/GET ~1api/responses/200/headers/items"),
        "items"
    );
    assert_eq!(
        anchor_identifier_from_pointer("/paths/GET ~1api/responses/200/properties/items"),
        "items"
    );
    // Item markers (including nested multi-dimensional arrays) walk back
    // to the owning property/header/schema identifier.
    assert_eq!(
        anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/tags/items"),
        "tags"
    );
    assert_eq!(
        anchor_identifier_from_pointer(
            "/components/schemas/RunSummary/properties/tags/items/items"
        ),
        "tags"
    );
    assert_eq!(
        anchor_identifier_from_pointer("/components/schemas/RunSummary/properties/items/items"),
        "items"
    );
    assert_eq!(
        anchor_identifier_from_pointer("/paths/GET ~1api/requestBody/properties/tags/items/items"),
        "tags"
    );
}

#[test]
fn submit_requeue_drops_are_attributed_to_canonical_task() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    app.submit_fragment(
        &route_batch.claim_id,
        &DraftFragment::Route(Box::new(t43_full_route())),
    )
    .expect("first route submit");

    let mut requeue = Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
    requeue.payload_json = Some(
        TaskPayload::Requeue(RequeuePayload::new(
            "requeue:GET /api/runs",
            "GET /api/runs",
            "unexpectedStatus",
        ))
        .to_json()
        .expect("requeue payload"),
    );
    app.store_mut()
        .expect("store")
        .enqueue_task(&requeue)
        .expect("enqueue requeue");
    let requeue_batch = app
        .next(Some(TaskKind::Requeue), 10)
        .expect("claim requeue");

    let mut bad_response = cite_t43("src/server.rs", "Json(summary)");
    bad_response.snippet = "not the real response line".to_owned();
    let route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        bad_response,
    );
    let result = app
        .submit_fragment(
            &requeue_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("requeue submit with drop");
    assert_eq!(result.task_id, "route:GET /api/runs");
    assert_eq!(result.dropped, 1);
    assert_eq!(
        result.drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/200"
    );

    let store = app.store().expect("store");
    let canonical_drops = store
        .list_drops_for_task("route:GET /api/runs")
        .expect("canonical drops");
    assert_eq!(canonical_drops.len(), 1);
    assert_eq!(
        canonical_drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/200"
    );
    assert!(
        store
            .list_drops_for_task("requeue:GET /api/runs")
            .expect("requeue drops")
            .is_empty()
    );
    let requeue_row = store
        .get_task("requeue:GET /api/runs")
        .expect("get requeue")
        .expect("requeue row");
    // The drop-heavy submission stored the partial fragment and drops but
    // did NOT complete the requeue lease, so the agent can resubmit the
    // corrected fragment under the same claim_id.
    assert_eq!(requeue_row.status, TaskStatus::Claimed);
    assert_eq!(
        requeue_row.claim_id.as_deref(),
        Some(requeue_batch.claim_id.as_str())
    );
}

#[test]
fn submit_requeue_requires_canonical_task_row() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let mut requeue = Task::pending("requeue:GET /api/runs", TaskKind::Requeue, "GET /api/runs");
    requeue.payload_json = Some(
        TaskPayload::Requeue(RequeuePayload::new(
            "requeue:GET /api/runs",
            "GET /api/runs",
            "unexpectedStatus",
        ))
        .to_json()
        .expect("requeue payload"),
    );
    app.store_mut()
        .expect("store")
        .enqueue_task(&requeue)
        .expect("enqueue requeue");
    let batch = app
        .next(Some(TaskKind::Requeue), 10)
        .expect("claim requeue");
    let route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    let err = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect_err("missing canonical task must be rejected");
    assert!(matches!(
        err,
        AppError::TaskNotFound { ref task_id } if task_id == "route:GET /api/runs"
    ));
    let store = app.store().expect("store");
    assert_eq!(store.count_verified_fragments().expect("count"), 0);
    assert_eq!(store.count_drops().expect("count"), 0);
    let row = store
        .get_task("requeue:GET /api/runs")
        .expect("get requeue")
        .expect("requeue row");
    assert_eq!(row.status, TaskStatus::Claimed);
}
