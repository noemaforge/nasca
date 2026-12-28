use super::helpers::*;
use super::*;

#[test]
fn probe_upgrades_route_and_shared_schema_evidence_across_runs() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|_| (200, r#"{"id":"run-1"}"#.to_owned()));
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    seed_canonical_route(&mut app);
    seed_canonical_schema(&mut app);

    let schema = schema_fragment(&[("id", SchemaType::String, true)]);
    let route = route_fragment(Some("RunSummary"), &[]);
    let schema_draft = DraftFragment::Schema(schema.clone());
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    seed_row(
        &mut app,
        verified_row(
            "schema:RunSummary",
            &schema_draft,
            schema_kept_records(&schema, &["id"]),
        ),
    );
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &[]),
        ),
    );

    let first = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("first probe");
    assert_eq!(first.probe_run_id, 1);
    assert_eq!(first.base_url, server.base_url);
    assert_eq!(first.steps.len(), 1);
    assert_eq!(first.steps[0].status, Some(200));
    assert!(first.steps[0].status_matched);
    assert_eq!(first.confirmed, 2);
    assert_eq!(first.mismatched, 0);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.updates_applied, 2);
    assert_eq!(first.updates_skipped, 0);
    assert_eq!(first.requeues_enqueued, 0);

    let runs = app.store().expect("store").list_probe_runs().expect("runs");
    assert_eq!(runs.len(), 1);
    let summary_json = runs[0].summary_json.as_deref().expect("summary");
    assert!(runs[0].started_at.ends_with('Z'));
    assert!(runs[0].finished_at.is_some());
    assert!(!summary_json.contains("run-1"), "{summary_json}");
    assert!(summary_json.contains("get-run"), "{summary_json}");
    assert!(
        summary_json.contains("\"auth_configured\":false"),
        "{summary_json}"
    );

    let route_row = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let route_evidence: FragmentEvidence =
        serde_json::from_str(&route_row.evidence_json).expect("evidence");
    let status_pointer = append_token(
        &append_token(&route_pointer("GET", "/api/runs"), "responses"),
        "200",
    );
    let status_record = route_evidence
        .kept
        .iter()
        .find(|record| record.pointer == status_pointer)
        .expect("status record");
    assert_eq!(status_record.evidence, "observed:1");
    assert_eq!(status_record.element_kind, "statusCode");
    assert_eq!(status_record.citation, Some(citation()));
    assert_eq!(
        route_evidence
            .kept
            .iter()
            .map(|r| r.pointer.clone())
            .collect::<Vec<_>>(),
        vec![route_pointer("GET", "/api/runs"), status_pointer.clone()]
    );

    let schema_row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("row")
        .expect("exists");
    let schema_evidence: FragmentEvidence =
        serde_json::from_str(&schema_row.evidence_json).expect("evidence");
    let id_pointer = append_token(
        &append_token(&schema_pointer("RunSummary"), "properties"),
        "id",
    );
    let id_record = schema_evidence
        .kept
        .iter()
        .find(|record| record.pointer == id_pointer)
        .expect("id record");
    assert_eq!(id_record.evidence, "observed:1");
    assert_eq!(id_record.element_kind, "requestField");
    assert_eq!(id_record.citation, Some(citation()));

    let second = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("second probe");
    assert_eq!(second.probe_run_id, 2);
    assert_eq!(second.confirmed, 2);
    assert_eq!(second.updates_applied, 2);
    assert_eq!(
        app.store()
            .expect("store")
            .list_probe_runs()
            .expect("runs")
            .len(),
        2
    );

    let route_row = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let route_evidence: FragmentEvidence =
        serde_json::from_str(&route_row.evidence_json).expect("evidence");
    assert_eq!(
        route_evidence
            .kept
            .iter()
            .find(|record| record.pointer == status_pointer)
            .expect("status")
            .evidence,
        "observed:2"
    );
    let schema_row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("row")
        .expect("exists");
    let schema_evidence: FragmentEvidence =
        serde_json::from_str(&schema_row.evidence_json).expect("evidence");
    assert_eq!(
        schema_evidence
            .kept
            .iter()
            .find(|record| record.pointer == id_pointer)
            .expect("id")
            .evidence,
        "observed:2"
    );

    let requests = server.finish();
    assert_eq!(
        requests,
        vec!["GET /api/runs HTTP/1.1", "GET /api/runs HTTP/1.1"]
    );
}

#[test]
fn probe_refuses_remote_without_both_flags_and_records_preflight_failure() {
    let dir = tempdir().expect("tempdir");
    let mut app = App::init(dir.path()).expect("init");
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
    );

    let err = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect_err("remote must be refused");
    match err {
        AppError::Probe(ProbeError::RemoteNotAllowed { host }) => {
            assert_eq!(host, "example.com");
        }
        other => panic!("expected RemoteNotAllowed, got {other:?}"),
    }
    assert!(
        app.store()
            .expect("store")
            .list_probe_runs()
            .expect("runs")
            .is_empty(),
        "refused remote plan must not persist a probe run"
    );

    let allow_only = ProbeOptions {
        run: RunOptions::default(),
        policy: BaseUrlPolicy::new(true, false),
        capture_examples: false,
    };
    let err = app
        .probe(Path::new("nasca.probe.toml"), &allow_only)
        .expect_err("remote without confirmation");
    assert!(matches!(
        err,
        AppError::Probe(ProbeError::RemoteConfirmationRequired { .. })
    ));
    assert!(
        app.store()
            .expect("store")
            .list_probe_runs()
            .expect("runs")
            .is_empty()
    );

    // A loaded plan is rechecked against the caller's policy too.
    let loaded = ProbePlan::from_toml_str_with_policy(
        "base_url = \"http://example.com:8080\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
        BaseUrlPolicy::new(true, true),
    )
    .expect("remote plan under permissive policy");
    let err = app
        .probe(&loaded, &ProbeOptions::default())
        .expect_err("options policy still refuses remote");
    assert!(matches!(
        err,
        AppError::Probe(ProbeError::RemoteNotAllowed { .. })
    ));
    assert!(
        app.store()
            .expect("store")
            .list_probe_runs()
            .expect("runs")
            .is_empty()
    );

    // Preflight failure after plan acceptance still persists a run row.
    let auth_plan = ProbePlan::from_toml_str_with_policy(
        "base_url = \"http://127.0.0.1:9\"\n[auth]\nheader = \"Authorization\"\nvalue = \"Bearer ${NASCA_TEST_MISSING_TOKEN}\"\n[[steps]]\nname = \"get\"\nmethod = \"GET\"\npath = \"/\"\n",
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .expect("local auth plan");
    let err = app
        .probe_plan_with_env(&auth_plan, &ProbeOptions::default(), &|_| None)
        .expect_err("missing env");
    match err {
        AppError::ProbeRun(ProbeRunError::MissingEnvVar { var }) => {
            assert_eq!(var, "NASCA_TEST_MISSING_TOKEN");
        }
        other => panic!("expected MissingEnvVar, got {other:?}"),
    }
    let runs = app.store().expect("store").list_probe_runs().expect("runs");
    assert_eq!(runs.len(), 1);
    assert!(runs[0].finished_at.is_some());
    let summary = runs[0].summary_json.as_deref().expect("failure summary");
    assert!(summary.contains("missing_env_var"), "{summary}");
    assert!(summary.contains("NASCA_TEST_MISSING_TOKEN"), "{summary}");
    assert!(!summary.contains("Bearer "), "{summary}");
}

#[test]
fn probe_mismatch_collisions_enqueue_one_requeue_with_first_payload_and_sanitized_body() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|_| {
        (
            200,
            r#"{"alpha":"wrong","beta":42,"token":"supersecret-value"}"#.to_owned(),
        )
    });
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    seed_canonical_route(&mut app);

    let route = route_fragment(
        None,
        &[
            ("alpha", SchemaType::Integer, true),
            ("beta", SchemaType::String, true),
        ],
    );
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &["alpha", "beta"]),
        ),
    );

    let result = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("probe completes despite mismatches");
    assert_eq!(result.mismatched, 3);
    assert_eq!(result.confirmed, 1);
    assert_eq!(result.updates_applied, 1);
    assert_eq!(result.requeues_enqueued, 1);

    let tasks = app
        .store()
        .expect("store")
        .list_tasks(Some(TaskKind::Requeue), None)
        .expect("requeues");
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.id, "requeue:GET /api/runs");
    assert_eq!(task.kind, TaskKind::Requeue);
    assert_eq!(task.target_key, "GET /api/runs");
    assert_eq!(task.status, TaskStatus::Pending);
    assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));
    assert_eq!(task.transport.as_deref(), Some("http"));

    let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    };
    let base = route_pointer("GET", "/api/runs");
    let alpha_pointer = append_token(
        &append_token(
            &append_token(&append_token(&base, "responses"), "200"),
            "properties",
        ),
        "alpha",
    );
    assert_eq!(payload.task_id, "requeue:GET /api/runs");
    assert_eq!(payload.target_key, "GET /api/runs");
    assert_eq!(payload.reason, "typeMismatch");
    assert_eq!(payload.pointer.as_deref(), Some(alpha_pointer.as_str()));
    assert_eq!(payload.element_kind.as_deref(), Some("responseField"));
    assert_eq!(payload.expected.as_deref(), Some("int"));
    assert_eq!(payload.observed.as_deref(), Some("string"));
    assert_eq!(payload.http_status, Some(200));
    let response_json = payload.response_json.as_deref().expect("response json");
    assert!(response_json.contains("[redacted]"), "{response_json}");
    assert!(
        !response_json.contains("supersecret-value"),
        "{response_json}"
    );
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("route:GET /api/runs")
    );
    assert_eq!(payload.canonical_kind.as_deref(), Some("route"));
    assert!(payload.source_kind.is_none());
    assert!(payload.source_spans.route_span.is_some());
    assert!(payload.source_spans.handler_span.is_some());
    assert_eq!(payload.schema_index.len(), 1);
    assert_eq!(payload.schema_index[0].name, "RunSummary");

    let route_row = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    let route_evidence: FragmentEvidence =
        serde_json::from_str(&route_row.evidence_json).expect("evidence");
    let status_pointer = append_token(&append_token(&base, "responses"), "200");
    assert_eq!(
        route_evidence
            .kept
            .iter()
            .find(|record| record.pointer == status_pointer)
            .expect("status")
            .evidence,
        "observed:1"
    );
    for record in &route_evidence.kept {
        if record.pointer.contains("/properties/") {
            assert_eq!(record.evidence, "cited");
        }
    }
    let run_summary = app.store().expect("store").list_probe_runs().expect("runs")[0]
        .summary_json
        .clone()
        .expect("summary");
    assert!(!run_summary.contains("supersecret-value"), "{run_summary}");
    let _ = server.finish();
}

#[test]
fn probe_dropped_schema_property_is_pruned_and_requeue_carries_schema_source_kind() {
    let dir = tempdir().expect("tempdir");
    let server = TestServer::start(|_| (200, r#"{"id":"ok","ghost":5}"#.to_owned()));
    write_plan(
        dir.path(),
        "nasca.probe.toml",
        &single_step_plan(&server.base_url),
    );
    let mut app = App::init(dir.path()).expect("init");
    seed_canonical_schema(&mut app);

    let schema = schema_fragment(&[
        ("id", SchemaType::String, true),
        ("ghost", SchemaType::Integer, true),
    ]);
    // `ghost` is present in the stored draft but NOT in kept evidence:
    // assembly/probing must prune it, never upgrade it.
    let schema_draft = DraftFragment::Schema(schema.clone());
    seed_row(
        &mut app,
        verified_row(
            "schema:RunSummary",
            &schema_draft,
            schema_kept_records(&schema, &["id"]),
        ),
    );
    let route = route_fragment(Some("RunSummary"), &[]);
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    seed_row(
        &mut app,
        verified_row(
            "route:GET /api/runs",
            &route_draft,
            route_kept_records(&route, &[]),
        ),
    );

    let result = app
        .probe(Path::new("nasca.probe.toml"), &ProbeOptions::default())
        .expect("probe");
    assert_eq!(result.confirmed, 2);
    assert_eq!(result.mismatched, 1);
    assert_eq!(result.updates_applied, 2);
    assert_eq!(result.updates_skipped, 0);
    assert_eq!(result.requeues_enqueued, 1);

    let schema_row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("row")
        .expect("exists");
    let schema_evidence: FragmentEvidence =
        serde_json::from_str(&schema_row.evidence_json).expect("evidence");
    let base = schema_pointer("RunSummary");
    let ghost_pointer = append_token(&append_token(&base, "properties"), "ghost");
    assert!(
        schema_evidence
            .kept
            .iter()
            .all(|record| record.pointer != ghost_pointer),
        "dropped pointer must never be appended"
    );
    assert_eq!(schema_evidence.kept.len(), 2);
    let id_pointer = append_token(&append_token(&base, "properties"), "id");
    assert_eq!(
        schema_evidence
            .kept
            .iter()
            .find(|record| record.pointer == id_pointer)
            .expect("id")
            .evidence,
        "observed:1"
    );

    let task = app
        .store()
        .expect("store")
        .get_task("requeue:RunSummary")
        .expect("get task")
        .expect("requeue exists");
    assert_eq!(task.status, TaskStatus::Pending);
    let payload = match TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload")
    {
        TaskPayload::Requeue(payload) => payload,
        other => panic!("expected requeue payload, got {other:?}"),
    };
    assert_eq!(payload.reason, "undocumentedField");
    assert_eq!(payload.pointer.as_deref(), Some(ghost_pointer.as_str()));
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("schema:RunSummary")
    );
    assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
    assert_eq!(payload.source_kind, Some(SourceKind::LlmDraft));
    assert!(payload.source_spans.declaration_span.is_some());
    assert_eq!(payload.schema_index.len(), 1);
    let _ = server.finish();
}

#[test]
fn probe_update_skips_missing_row_and_pointer_without_appending() {
    let dir = tempdir().expect("tempdir");
    let mut app = App::init(dir.path()).expect("init");
    let route = route_fragment(None, &[]);
    let route_draft = DraftFragment::Route(Box::new(route.clone()));
    let row = verified_row(
        "route:GET /api/runs",
        &route_draft,
        route_kept_records(&route, &[]),
    );
    let original_evidence = row.evidence_json.clone();
    seed_row(&mut app, row);

    let updates = vec![
        EvidenceUpdate {
            task_id: "route:GET /api/runs".to_owned(),
            pointer: "/paths/GET ~1api~1runs/responses/200/properties/missing".to_owned(),
            element_kind: "responseField".to_owned(),
            evidence: "observed:1".to_owned(),
            citation: Some(citation()),
        },
        EvidenceUpdate {
            task_id: "route:missing".to_owned(),
            pointer: "/paths/GET ~1missing".to_owned(),
            element_kind: "operation".to_owned(),
            evidence: "observed:1".to_owned(),
            citation: None,
        },
    ];

    let mut evidence = FragmentEvidence {
        task_id: "route:GET /api/runs".to_owned(),
        kind: "route".to_owned(),
        target_key: "GET /api/runs".to_owned(),
        kept: route_kept_records(&route, &[]),
    };
    let before = evidence.clone();
    assert!(!apply_evidence_update(&mut evidence, &updates[0]));
    assert_eq!(evidence, before);

    let (applied, skipped) = app
        .store_mut()
        .expect("store")
        .with_transaction(|tx| apply_probe_updates_tx(tx, &updates, "2026-01-01T00:00:00Z"))
        .expect("apply updates");
    assert_eq!((applied, skipped), (0, 2));
    let stored = app
        .store()
        .expect("store")
        .get_verified_fragment("route:GET /api/runs")
        .expect("row")
        .expect("exists");
    assert_eq!(stored.evidence_json, original_evidence);
}
