use super::helpers::*;
use super::*;

#[test]
fn next_claims_schema_wave_before_routes_with_spans_and_schema_index() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let schema_task = app
        .store()
        .expect("store")
        .get_task("schema:RunSummary")
        .expect("get schema")
        .expect("schema task");
    let schema_payload =
        TaskPayload::from_json(schema_task.payload_json.as_deref().expect("schema payload"))
            .expect("parse schema payload");
    let TaskPayload::Schema(schema) = schema_payload else {
        panic!("expected schema payload");
    };
    let fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: schema
            .source_spans
            .declaration_span
            .clone()
            .expect("declaration span"),
        description: None,
        properties: BTreeMap::new(),
    });
    let row = verified_fragment_from_draft(
        &fragment,
        schema_evidence_with_kept("RunSummary", &["/components/schemas/RunSummary"]),
        1,
        "2026-01-01T00:00:00Z",
    )
    .expect("verified fragment row");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&row)
        .expect("upsert fragment");

    let first = app.next(None, 10).expect("first next");
    assert_eq!(first.tasks.len(), 1);
    assert_eq!(first.tasks[0].kind, TaskKind::Schema);
    assert_eq!(first.tasks[0].task_id, "schema:RunSummary");
    assert_eq!(first.tasks[0].claim_id, first.claim_id);
    assert!(first.tasks[0].claimed_at.is_some());
    assert_eq!(first.tasks[0].lease_ttl_secs, Some(DEFAULT_LEASE_TTL_SECS));
    assert_eq!(
        first.tasks[0].source_kind,
        Some(SourceKind::DeterministicStatic)
    );
    assert!(
        first.tasks[0]
            .source_spans
            .declaration_span
            .as_ref()
            .expect("declaration span")
            .snippet
            .contains("RunSummary")
    );
    assert_eq!(first.tasks[0].schema_index.len(), 1);
    assert_eq!(first.tasks[0].schema_index[0].name, "RunSummary");
    assert_eq!(first.remaining_counts.schema, 0);
    assert_eq!(first.remaining_counts.route, 1);

    let second = app.next(None, 10).expect("second next");
    assert_eq!(second.tasks.len(), 1);
    assert_eq!(second.tasks[0].kind, TaskKind::Route);
    assert_eq!(second.tasks[0].task_id, "route:GET /api/runs");
    assert_eq!(second.tasks[0].transport, Some(Transport::Http));
    assert_eq!(second.tasks[0].schema_index.len(), 1);
    assert!(
        second.tasks[0]
            .source_spans
            .handler_span
            .as_ref()
            .expect("handler span")
            .snippet
            .contains("get_runs")
    );
    assert_eq!(second.remaining_counts.total, 0);

    let third = app.next(None, 10).expect("third next");
    assert!(third.tasks.is_empty());
    assert_eq!(third.remaining_counts.total, 0);
}

#[test]
fn next_respects_batch_limit_and_kind_filter() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_MULTI_SOURCE),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let routes = app.next(Some(TaskKind::Route), 1).expect("one route");
    assert_eq!(routes.tasks.len(), 1);
    assert_eq!(routes.tasks[0].kind, TaskKind::Route);
    let rest = app
        .next(Some(TaskKind::Route), 10)
        .expect("remaining routes");
    assert_eq!(rest.tasks.len(), 1);
    assert_eq!(rest.tasks[0].kind, TaskKind::Route);
    assert_ne!(routes.tasks[0].task_id, rest.tasks[0].task_id);

    let schema = app.next(Some(TaskKind::Schema), 10).expect("schema");
    assert_eq!(schema.tasks.len(), 1);
    assert_eq!(schema.tasks[0].kind, TaskKind::Schema);

    let requeue = app.next(Some(TaskKind::Requeue), 10).expect("requeue");
    assert!(requeue.tasks.is_empty());
}

#[test]
fn next_reports_malformed_payloads_and_target_mismatches() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
    malformed.payload_json = Some("{not json".to_owned());
    app.store_mut()
        .expect("store")
        .enqueue_task(&malformed)
        .expect("enqueue malformed");
    let err = app
        .next(Some(TaskKind::Route), 1)
        .expect_err("malformed payload");
    assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

    let (_route_dir, route_repo) = axum_repo();
    let mut route_app = App::init(&route_repo).expect("init route workspace");
    let mut mismatch =
        build_route_task(&route_input(Method::Post, "/api/runs"), &[]).expect("build route task");
    mismatch.target_key = "POST /other".to_owned();
    route_app
        .store_mut()
        .expect("store")
        .enqueue_task(&mismatch)
        .expect("enqueue mismatch");
    let err = route_app
        .next(Some(TaskKind::Route), 1)
        .expect_err("target mismatch");
    assert!(matches!(
        err,
        AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
            if reason.contains("target_key")
    ));

    let (_schema_dir, schema_repo) = axum_repo();
    let mut schema_app = App::init(&schema_repo).expect("init schema workspace");
    let mut schema_mismatch =
        build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
    schema_mismatch.target_key = "Other".to_owned();
    schema_app
        .store_mut()
        .expect("store")
        .enqueue_task(&schema_mismatch)
        .expect("enqueue schema mismatch");
    let err = schema_app
        .next(Some(TaskKind::Schema), 1)
        .expect_err("schema target mismatch");
    assert!(matches!(
        err,
        AppError::Payload(PayloadError::InvalidPayload { ref reason, .. })
            if reason.contains("target_key")
    ));
}

#[test]
fn next_concurrent_apps_never_double_claim() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_MULTI_SOURCE),
    ]);
    let mut setup = App::init(&repo).expect("init workspace");
    setup.discover(&[]).expect("discover");
    let total_tasks = setup.store().expect("store").count_tasks().expect("count");
    assert_eq!(total_tasks, 3);

    let app_a = App::open(&repo).expect("open a");
    let app_b = App::open(&repo).expect("open b");
    let barrier = Arc::new(Barrier::new(2));
    let barrier_a = Arc::clone(&barrier);
    let barrier_b = Arc::clone(&barrier);
    let handle_a = thread::spawn(move || {
        let mut app = app_a;
        barrier_a.wait();
        app.next(None, 2)
            .expect("next a")
            .tasks
            .into_iter()
            .map(|task| task.task_id)
            .collect::<Vec<_>>()
    });
    let handle_b = thread::spawn(move || {
        let mut app = app_b;
        barrier_b.wait();
        app.next(None, 2)
            .expect("next b")
            .tasks
            .into_iter()
            .map(|task| task.task_id)
            .collect::<Vec<_>>()
    });
    let claimed_a = handle_a.join().expect("join a");
    let claimed_b = handle_b.join().expect("join b");
    let mut union: std::collections::HashSet<String> = claimed_a.iter().cloned().collect();
    for id in &claimed_b {
        assert!(union.insert(id.clone()), "task {id} was double-claimed");
    }
    assert_eq!(union.len(), total_tasks);
}

#[test]
fn next_at_reclaims_stale_lease() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let first = app
        .next_at(Some(TaskKind::Schema), 1, 300, 1_000)
        .expect("claim");
    assert_eq!(first.tasks.len(), 1);
    let early = app
        .next_at(Some(TaskKind::Schema), 1, 300, 1_299)
        .expect("still leased");
    assert!(early.tasks.is_empty());
    let reclaimed = app
        .next_at(Some(TaskKind::Schema), 1, 300, 1_300)
        .expect("reclaim");
    assert_eq!(reclaimed.tasks.len(), 1);
    assert_eq!(reclaimed.tasks[0].task_id, first.tasks[0].task_id);
    assert_ne!(reclaimed.claim_id, first.claim_id);
}

#[test]
fn next_none_claims_requeue_as_third_wave_with_evidence() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let requeue = RequeuePayload {
        http_status: Some(418),
        response_json: Some("{\"error\":\"teapot\"}".to_owned()),
        hygiene_finding: Some("missing-operation-description".to_owned()),
        ..RequeuePayload::new(
            "requeue:POST /api/runs",
            "POST /api/runs",
            "unexpectedStatus",
        )
    };
    let mut task = Task::pending(
        "requeue:POST /api/runs",
        TaskKind::Requeue,
        "POST /api/runs",
    );
    task.discovery_source = Some("agent_registered".to_owned());
    task.payload_json = Some(
        TaskPayload::Requeue(requeue.clone())
            .to_json()
            .expect("json"),
    );
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue requeue");

    let schema = app.next(None, 10).expect("schema wave");
    assert_eq!(schema.tasks.len(), 1);
    assert_eq!(schema.tasks[0].kind, TaskKind::Schema);
    let route = app.next(None, 10).expect("route wave");
    assert_eq!(route.tasks.len(), 1);
    assert_eq!(route.tasks[0].kind, TaskKind::Route);
    let requeue_batch = app.next(None, 10).expect("requeue wave");
    assert_eq!(requeue_batch.tasks.len(), 1);
    let claim = &requeue_batch.tasks[0];
    assert_eq!(claim.kind, TaskKind::Requeue);
    assert_eq!(claim.task_id, "requeue:POST /api/runs");
    assert_eq!(claim.requeue, Some(requeue));
    let evidence = claim.requeue.as_ref().expect("requeue evidence");
    assert_eq!(evidence.reason, "unexpectedStatus");
    assert_eq!(evidence.http_status, Some(418));
    assert_eq!(
        evidence.response_json.as_deref(),
        Some("{\"error\":\"teapot\"}")
    );
    assert_eq!(
        evidence.hygiene_finding.as_deref(),
        Some("missing-operation-description")
    );
    assert_eq!(
        claim.discovery_source,
        Some(DiscoverySource::AgentRegistered)
    );
    assert_eq!(requeue_batch.remaining_counts.total, 0);

    let json = claim.to_json().expect("claim json");
    assert!(json.contains("\"http_status\":418"));
    assert!(json.contains("missing-operation-description"));

    let route_json = route.tasks[0].to_json().expect("route claim json");
    assert!(!route_json.contains("\"requeue\""));
}

#[test]
fn next_releases_claim_on_malformed_payload_for_immediate_recovery() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");

    let valid = build_route_task(&route_input(Method::Post, "/api/runs"), &[])
        .expect("build valid route task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&valid)
        .expect("enqueue valid");
    let mut malformed = Task::pending("route:GET /bad", TaskKind::Route, "GET /bad");
    malformed.payload_json = Some("{not json".to_owned());
    app.store_mut()
        .expect("store")
        .enqueue_task(&malformed)
        .expect("enqueue malformed");

    let err = app
        .next(Some(TaskKind::Route), 2)
        .expect_err("malformed payload poisons batch");
    assert!(matches!(err, AppError::Payload(PayloadError::Json(_))));

    for task_id in ["route:POST /api/runs", "route:GET /bad"] {
        let task = app
            .store()
            .expect("store")
            .get_task(task_id)
            .expect("get task")
            .expect("task row");
        assert_eq!(task.status, TaskStatus::Pending, "task {task_id}");
        assert_eq!(task.claim_id, None, "task {task_id}");
        assert_eq!(task.claimed_at, None, "task {task_id}");
    }

    let recovered = app
        .next(Some(TaskKind::Route), 1)
        .expect("valid task recoverable immediately");
    assert_eq!(recovered.tasks.len(), 1);
    assert_eq!(recovered.tasks[0].task_id, "route:POST /api/runs");
}

#[test]
fn next_reports_lease_expiry_and_honours_custom_lease() {
    let (_dir, repo) = axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");

    let first = app
        .next_at(Some(TaskKind::Schema), 1, 60, 1_000)
        .expect("claim with 60s lease");
    assert_eq!(first.tasks.len(), 1);
    assert_eq!(first.tasks[0].lease_ttl_secs, Some(60));
    assert_eq!(
        first.tasks[0].lease_expires_at.as_deref(),
        Some(format_timestamp(1_060).as_str())
    );
    assert_eq!(
        first.lease_expires_at.as_deref(),
        Some(format_timestamp(1_060).as_str())
    );

    // A later default-lease claim still uses the persisted 60s lease.
    let early = app
        .next_at(Some(TaskKind::Schema), 1, 300, 1_059)
        .expect("still leased");
    assert!(early.tasks.is_empty());
    assert_eq!(early.lease_expires_at, None);

    let reclaimed = app
        .next_at(Some(TaskKind::Schema), 1, 300, 1_060)
        .expect("stale custom lease reclaimed");
    assert_eq!(reclaimed.tasks.len(), 1);
    assert_ne!(reclaimed.claim_id, first.claim_id);
    assert_eq!(reclaimed.tasks[0].lease_ttl_secs, Some(300));
    assert_eq!(
        reclaimed.tasks[0].lease_expires_at.as_deref(),
        Some(format_timestamp(1_360).as_str())
    );
    assert_eq!(
        reclaimed.lease_expires_at.as_deref(),
        Some(format_timestamp(1_360).as_str())
    );
}

#[test]
fn submit_after_four_minutes_refreshes_lease_and_extends_expiry() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let batch = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_000)
        .expect("claim route");
    let mut bad_response = cite_t43("src/server.rs", "Json(summary)");
    bad_response.snippet = "    not the real line".to_owned();
    let bad = DraftFragment::Route(Box::new(t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        bad_response,
    )));

    let first = app
        .submit_fragment_at(&batch.claim_id, &bad, 1_000)
        .expect("drop-heavy submit");
    assert_eq!(first.task_status, "claimed");
    assert_eq!(first.lease_expires_at, format_timestamp(1_300));
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get task")
        .expect("task row");
    assert_eq!(task.status, TaskStatus::Claimed);
    assert_eq!(
        task.claimed_at.as_deref(),
        Some(format_timestamp(1_000).as_str())
    );

    // Resubmit four minutes later: dropped elements keep the task claimed,
    // but the lease is refreshed from the new submission time.
    let resubmit = app
        .submit_fragment_at(&batch.claim_id, &bad, 1_240)
        .expect("resubmit after 4 minutes");
    assert_eq!(resubmit.task_status, "claimed");
    assert_eq!(resubmit.lease_expires_at, format_timestamp(1_540));
    let task = app
        .store()
        .expect("store")
        .get_task("route:GET /api/runs")
        .expect("get task")
        .expect("task row");
    assert_eq!(task.status, TaskStatus::Claimed);
    assert_eq!(task.claim_id.as_deref(), Some(batch.claim_id.as_str()));
    assert_eq!(
        task.claimed_at.as_deref(),
        Some(format_timestamp(1_240).as_str())
    );

    // Past the original 5-minute expiry but before the refreshed one, no
    // other claimer may take the task.
    let after_original = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_301)
        .expect("after original expiry");
    assert!(
        after_original.tasks.is_empty(),
        "refreshed lease must extend past the original expiry"
    );
    let before_new = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_539)
        .expect("before refreshed expiry");
    assert!(before_new.tasks.is_empty());

    let after_new = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_540)
        .expect("at refreshed expiry");
    assert_eq!(after_new.tasks.len(), 1);
    assert_ne!(after_new.claim_id, batch.claim_id);
}

#[test]
fn renew_at_refreshes_claims_with_optional_lease_and_rejects_inactive() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let batch = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_000)
        .expect("claim route");

    let renewed = app
        .renew_at(&batch.claim_id, Some(120), 1_050)
        .expect("renew with new ttl");
    assert_eq!(renewed.claim_id, batch.claim_id);
    assert_eq!(renewed.task_ids, vec!["route:GET /api/runs".to_owned()]);
    assert_eq!(renewed.lease_ttl_secs, 120);
    assert_eq!(renewed.claimed_at, format_timestamp(1_050));
    assert_eq!(renewed.lease_expires_at, format_timestamp(1_170));

    let kept = app
        .renew_at(&batch.claim_id, None, 1_100)
        .expect("renew keeping ttl");
    assert_eq!(kept.lease_ttl_secs, 120);
    assert_eq!(kept.lease_expires_at, format_timestamp(1_220));

    let before = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_219)
        .expect("before renewed expiry");
    assert!(before.tasks.is_empty());
    let reclaimed = app
        .next_at(Some(TaskKind::Route), 10, 300, 1_220)
        .expect("at renewed expiry");
    assert_eq!(reclaimed.tasks.len(), 1);
    assert_ne!(reclaimed.claim_id, batch.claim_id);

    let err = app
        .renew_at(&batch.claim_id, None, 1_221)
        .expect_err("expired claim cannot renew");
    assert!(matches!(err, AppError::ClaimNotActive { .. }));
    let err = app
        .renew_at("claim-unknown", None, 1_221)
        .expect_err("unknown claim cannot renew");
    assert!(matches!(err, AppError::ClaimNotActive { .. }));
}
