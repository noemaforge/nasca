use super::helpers::*;
use super::*;

#[test]
fn submit_route_inline_pointer_coverage_keeps_nested_fields_and_items() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    assert_eq!(route_batch.tasks.len(), 1);

    let mut response_properties = BTreeMap::new();
    response_properties.insert(
        "ok".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Boolean,
            format: None,
            schema_ref: None,
            required: true,
            citation: cite_t43("src/server.rs", "let ok = true;"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    response_properties.insert(
        "tags".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Array,
            format: None,
            schema_ref: None,
            required: false,
            citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
            description: None,
            properties: BTreeMap::new(),
            items: Some(Box::new(PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: false,
                citation: cite_t43("src/server.rs", "let tags = vec![\"a\"];"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            })),
        },
    );
    let mut nested = BTreeMap::new();
    nested.insert(
        "value".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: cite_t43("src/server.rs", "let value = 1u64;"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    response_properties.insert(
        "summary".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: None,
            required: false,
            citation: cite_t43("src/server.rs", "let summary = RunSummary"),
            description: None,
            properties: nested.clone(),
            items: None,
        },
    );

    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Request-Id".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: None,
            required: false,
            citation: cite_t43("src/server.rs", "\"X-Request-Id\": {}"),
            description: None,
            properties: BTreeMap::from([(
                "value".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: cite_t43("src/server.rs", "let value = 1u64;"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            items: None,
        },
    );
    let mut request_properties = BTreeMap::new();
    request_properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: cite_t43("src/server.rs", "    pub seed: u64,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /api/runs".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        handler_citation: cite_t43("src/server.rs", "async fn get_runs()"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: None,
            properties: request_properties,
            citation: cite_t43("src/server.rs", "let ok = true;"),
            description: None,
        }),
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: response_properties,
                headers,
                citation: cite_t43("src/server.rs", "Json(summary)"),
                description: None,
                sse: None,
            },
        )]),
    };
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit inline route");
    assert_eq!(result.dropped, 0);
    assert_conservation(&result);
    let pointers = result
        .kept_elements
        .iter()
        .map(|element| element.pointer.as_str())
        .collect::<Vec<_>>();
    let base = "/paths/GET ~1api~1runs";
    assert_eq!(
        pointers,
        [
            base.to_owned(),
            format!("{base}/requestBody"),
            format!("{base}/requestBody/properties/seed"),
            format!("{base}/responses/200"),
            format!("{base}/responses/200/headers/X-Request-Id"),
            format!("{base}/responses/200/headers/X-Request-Id/properties/value"),
            format!("{base}/responses/200/properties/ok"),
            format!("{base}/responses/200/properties/summary"),
            format!("{base}/responses/200/properties/summary/properties/value"),
            format!("{base}/responses/200/properties/tags"),
            format!("{base}/responses/200/properties/tags/items"),
        ]
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
    );
    let kinds = result
        .kept_elements
        .iter()
        .map(|element| element.element_kind.as_str())
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"requestField"));
    assert!(kinds.contains(&"responseField"));
    assert!(kinds.contains(&"header"));
    assert!(kinds.contains(&"statusCode"));
}

#[test]
fn submit_drops_wrong_snippet_and_logs_exact_drop_reason() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
    response_citation.snippet = "    not the real line".to_owned();
    let route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        response_citation,
    );
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with bad snippet");
    assert_eq!(result.proposed, 2);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 1);
    assert_conservation(&result);
    assert_eq!(result.drops.len(), 1);
    assert_eq!(
        result.drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/200"
    );
    assert_eq!(result.drops[0].element_kind, "statusCode");
    assert_eq!(result.drops[0].drop_reason, "snippetMismatch");
    assert!(result.drops[0].citation.is_some());

    let stored_drops = app
        .store()
        .expect("store")
        .list_drops_for_task("route:GET /api/runs")
        .expect("list drops");
    assert_eq!(stored_drops.len(), 1);
    assert_eq!(stored_drops[0].drop_reason, "snippetMismatch");
    assert_eq!(
        stored_drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/200"
    );
    let row = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("get fragment")
        .expect("fragment row");
    assert_eq!(row.kept_element_count, 1);
}

#[test]
fn submit_drop_heavy_task_stays_claimed_for_same_claim_resubmit() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

    // First submission drops one element: the partial fragment + drop are
    // stored, but the lease is NOT completed.
    let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
    response_citation.snippet = "    not the real line".to_owned();
    let bad = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        response_citation,
    );
    let partial = app
        .submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
        .expect("drop-heavy submit");
    assert_eq!(partial.dropped, 1);
    assert_eq!(partial.task_status, "claimed");
    {
        let store = app.store().expect("store");
        // Evidence is not lost: the partial fragment row and drop row are
        // stored even though the task stays claimed.
        assert!(
            store
                .get_verified_fragment("route:GET /api/runs")
                .expect("get fragment")
                .is_some()
        );
        assert_eq!(store.count_drops().expect("drops"), 1);
        let task = store
            .get_task("route:GET /api/runs")
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(
            task.claim_id.as_deref(),
            Some(route_batch.claim_id.as_str())
        );
    }

    // The retry loop the MCP prompt/skill describe: resubmit the
    // corrected fragment for the same claimed task with the SAME
    // claim_id — no re-claim needed, no TaskNotClaimed.
    let corrected = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    let done = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(corrected)),
        )
        .expect("corrected resubmit under the same claim");
    assert_eq!(done.dropped, 0);
    assert_eq!(done.kept, 2);
    assert_eq!(done.task_status, "done");
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get task")
        .expect("task row");
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(task.claim_id, None);
    // The drop audit trail survives the corrected resubmit.
    assert_eq!(app.store().expect("store").count_drops().expect("drops"), 1);
}

#[test]
fn submit_drop_heavy_task_is_recovered_by_stale_lease_reclaim() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
    response_citation.snippet = "    not the real line".to_owned();
    let bad = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        response_citation,
    );
    let partial = app
        .submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
        .expect("drop-heavy submit");
    assert_eq!(partial.task_status, "claimed");

    // Simulate the agent dying mid-retry: the lease ages out and the
    // ordinary stale-lease reclaim resets the drop-heavy task to pending
    // (a far-future clock makes the current claimed_at stale).
    let now = unix_now() + 10_000;
    let reclaimed = app
        .store_mut()
        .expect("store")
        .reclaim_stale_claims_at(300, now)
        .expect("reclaim stale claims");
    assert_eq!(reclaimed, 1);
    {
        let task = app
            .store()
            .expect("store")
            .get_task("route:GET /api/runs")
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Pending);
        assert_eq!(task.claim_id, None);
    }

    // The next claimer leases the recovered task and completes it.
    let second_batch = app
        .next(Some(TaskKind::Route), 10)
        .expect("re-claim recovered task");
    assert_eq!(second_batch.tasks.len(), 1);
    assert_eq!(second_batch.tasks[0].task_id, "route:GET /api/runs");
    let done = app
        .submit_fragment(
            &second_batch.claim_id,
            &DraftFragment::Route(Box::new(t43_minimal_route(
                cite_t43("src/server.rs", "        .route(\"/api/runs\""),
                cite_t43("src/server.rs", "Json(summary)"),
            ))),
        )
        .expect("complete recovered task");
    assert_eq!(done.dropped, 0);
    assert_eq!(done.task_status, "done");
}

#[test]
fn submit_drop_heavy_resubmit_with_wrong_claim_is_rejected() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut response_citation = cite_t43("src/server.rs", "Json(summary)");
    response_citation.snippet = "    not the real line".to_owned();
    let bad = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        response_citation,
    );
    app.submit_fragment(&route_batch.claim_id, &DraftFragment::Route(Box::new(bad)))
        .expect("drop-heavy submit");
    let (fragments_before, drops_before) = {
        let store = app.store().expect("store");
        (
            store.count_verified_fragments().expect("fragments"),
            store.count_drops().expect("drops"),
        )
    };

    // A stale/wrong claim cannot stage even a partial fragment: the lease
    // check runs in the same transaction, so nothing persists.
    let corrected = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    let err = app
        .submit_fragment("wrong-claim", &DraftFragment::Route(Box::new(corrected)))
        .expect_err("wrong claim must not stage");
    assert!(matches!(
        err,
        AppError::TaskNotClaimed { ref status, .. } if status == "claimed"
    ));
    let store = app.store().expect("store");
    assert_eq!(
        store.count_verified_fragments().expect("fragments"),
        fragments_before
    );
    assert_eq!(store.count_drops().expect("drops"), drops_before);
}

#[test]
fn submit_drops_comment_only_anchor_and_description_without_parent() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let input = SchemaTaskInput::new(
        "RunSummary",
        SourceKind::LlmDraft,
        cite_t43("src/server.rs", "pub struct RunSummary {"),
    )
    .with_property_span("seed", cite_t43("src/server.rs", "// pub seed: u64,"));
    let task = build_schema_task(&input, &[]).expect("build llm schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: cite_t43("src/server.rs", "pub struct RunSummary {"),
        description: None,
        properties: BTreeMap::from([(
            "seed".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Integer,
                format: None,
                schema_ref: None,
                required: true,
                // A comment-only mention of `seed` must not anchor.
                citation: cite_t43("src/server.rs", "// pub seed: u64,"),
                description: Some("Stale inferred description.".to_owned()),
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    };
    let result = app
        .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
        .expect("submit schema with comment-only anchor");
    assert_eq!(result.proposed, 3);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 2);
    assert_conservation(&result);
    let reasons: Vec<(&str, &str)> = result
        .drops
        .iter()
        .map(|drop| (drop.pointer.as_str(), drop.drop_reason.as_str()))
        .collect();
    assert_eq!(
        reasons,
        vec![
            (
                "/components/schemas/RunSummary/properties/seed",
                "anchorMismatch"
            ),
            (
                "/components/schemas/RunSummary/properties/seed/description",
                "anchorMismatch"
            ),
        ]
    );
    assert_eq!(result.drops[0].element_kind, "requestField");
    assert_eq!(result.drops[1].element_kind, "description");
    assert_eq!(result.kept_elements[0].evidence, "cited");
}

#[test]
fn submit_drops_non_200_implicit_ok_marker() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    // `Json(` is an implicit-200 marker only; status 201 needs an
    // explicit 201 literal or StatusCode::CREATED.
    route.responses = BTreeMap::from([t43_response(
        "201",
        cite_t43("src/server.rs", "Json(summary)"),
    )]);
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with non-200 marker");
    assert_eq!(result.proposed, 2);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 1);
    assert_conservation(&result);
    assert_eq!(
        result.drops[0].pointer,
        "/paths/GET ~1api~1runs/responses/201"
    );
    assert_eq!(result.drops[0].element_kind, "statusCode");
    assert_eq!(result.drops[0].drop_reason, "anchorMismatch");

    // A line with an explicit 201 literal anchors the same response.
    let (_dir2, repo2) = t43_axum_repo();
    let mut app2 = App::init(&repo2).expect("init workspace");
    app2.discover(&[]).expect("discover");
    let route_batch2 = app2.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut route2 = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    route2.responses = BTreeMap::from([t43_response(
        "201",
        cite_t43("src/server.rs", "let created: u16 = 201;"),
    )]);
    let result2 = app2
        .submit_fragment(
            &route_batch2.claim_id,
            &DraftFragment::Route(Box::new(route2)),
        )
        .expect("submit route with explicit 201");
    assert_eq!(result2.proposed, 2);
    assert_eq!(result2.kept, 2);
    assert_eq!(result2.dropped, 0);
    assert_conservation(&result2);
}

#[test]
fn submit_drops_route_description_when_parent_operation_fails() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut bad_operation = cite_t43("src/server.rs", "        .route(\"/api/runs\"");
    bad_operation.snippet = "not the route line".to_owned();
    let mut route = t43_minimal_route(bad_operation, cite_t43("src/server.rs", "Json(summary)"));
    route.summary = Some("Should be dropped with parent.".to_owned());
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with bad operation");
    assert_eq!(result.proposed, 3);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 2);
    assert_conservation(&result);
    let drops: Vec<(&str, &str, &str)> = result
        .drops
        .iter()
        .map(|drop| {
            (
                drop.pointer.as_str(),
                drop.drop_reason.as_str(),
                drop.element_kind.as_str(),
            )
        })
        .collect();
    assert_eq!(
        drops,
        vec![
            ("/paths/GET ~1api~1runs", "snippetMismatch", "operation"),
            (
                "/paths/GET ~1api~1runs/summary",
                "anchorMismatch",
                "description"
            ),
        ]
    );
    assert_eq!(
        result
            .kept_elements
            .iter()
            .map(|element| element.pointer.as_str())
            .collect::<Vec<_>>(),
        vec!["/paths/GET ~1api~1runs/responses/200"]
    );
}

#[test]
fn submit_wrong_claim_and_task_not_claimed_persist_nothing() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    let fragment = DraftFragment::Schema(t43_schema_fragment());

    let err = app
        .submit_fragment("wrong-claim", &fragment)
        .expect_err("wrong claim must fail");
    assert!(matches!(
        err,
        AppError::TaskNotClaimed {
            ref task_id,
            ref claim_id,
            ref status,
        } if task_id == "schema:RunSummary"
            && claim_id == "wrong-claim"
            && status == "claimed"
    ));
    {
        let store = app.store().expect("store");
        assert_eq!(store.count_verified_fragments().expect("count"), 0);
        assert_eq!(store.count_kept_elements().expect("count"), 0);
        assert_eq!(store.count_drops().expect("count"), 0);
        let task = store
            .get_task("schema:RunSummary")
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Claimed);
        assert_eq!(
            task.claim_id.as_deref(),
            Some(schema_batch.claim_id.as_str())
        );
    }

    // Invalid JSON also fails before mutating anything.
    let err = app
        .submit(&schema_batch.claim_id, "{not json")
        .expect_err("invalid json");
    assert!(matches!(err, AppError::Json(_)));
    assert_eq!(
        app.store()
            .expect("store")
            .count_verified_fragments()
            .expect("count"),
        0
    );

    // The correct claim still completes cleanly afterwards.
    let result = app
        .submit_fragment(&schema_batch.claim_id, &fragment)
        .expect("correct claim succeeds");
    assert_eq!(result.kept, 5);
    let (count_before, drops_before) = {
        let store = app.store().expect("store");
        (
            store.count_verified_fragments().expect("count"),
            store.count_drops().expect("count"),
        )
    };

    // Submitting again after the task is done is rejected with the
    // current status and changes nothing.
    let err = app
        .submit_fragment("another-claim", &fragment)
        .expect_err("done task is not claimed");
    assert!(matches!(
        err,
        AppError::TaskNotClaimed { ref status, .. } if status == "done"
    ));
    let store = app.store().expect("store");
    assert_eq!(
        store.count_verified_fragments().expect("count"),
        count_before
    );
    assert_eq!(store.count_drops().expect("count"), drops_before);
}
