use super::helpers::*;
use super::*;

#[test]
fn app_tracks_repo_root() {
    let app = App::new("/tmp/repo");
    assert_eq!(app.repo_root(), Some(Path::new("/tmp/repo")));
}

#[test]
fn build_schema_task_embeds_spans_and_schema_index() {
    let input = schema_input("RunSummary", 120);
    let index = schema_index();
    let task = build_schema_task(&input, &index).expect("build schema task");

    assert_eq!(task.id, "schema:RunSummary");
    assert_eq!(task.kind, TaskKind::Schema);
    assert_eq!(task.target_key, "RunSummary");
    assert_eq!(task.transport, None);
    assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
        .expect("parse payload");
    assert_eq!(payload.kind(), TaskKind::Schema);
    assert_eq!(payload.task_id(), "schema:RunSummary");
    assert_eq!(payload.schema_index(), index.as_slice());
    let TaskPayload::Schema(schema) = payload else {
        panic!("expected schema payload");
    };
    assert_eq!(schema.schema_name, "RunSummary");
    assert_eq!(schema.source_kind, SourceKind::DeterministicStatic);
    assert_eq!(
        schema.source_spans.declaration_span,
        Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
    );
    assert_eq!(
        schema.source_spans.property_spans["id"],
        span("sim/src/domain.rs", 121, "    pub id: String,")
    );
}

#[test]
fn build_schema_task_and_claim_payload_carry_property_metadata() {
    let input = schema_input("RunSummary", 120).with_property_metadata(
        "runId",
        AdapterProperty::new("run_id", "runId", SchemaType::String, true),
    );
    let task = build_schema_task(&input, &[]).expect("build schema task");
    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
        .expect("parse payload");
    let TaskPayload::Schema(schema) = payload else {
        panic!("expected schema payload");
    };
    let metadata = &schema.source_spans.property_metadata["runId"];
    assert_eq!(metadata.rust_name, "run_id");
    assert_eq!(metadata.wire_name, "runId");
    assert_eq!(metadata.schema_type, SchemaType::String);
    assert!(metadata.required);

    let claim = ClaimPayload::from_task(&task, "claim-meta").expect("schema claim payload");
    assert_eq!(
        claim.source_spans.property_metadata["runId"],
        AdapterProperty::new("run_id", "runId", SchemaType::String, true)
    );
    let json = claim.to_json().expect("claim json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("claim json value");
    assert_eq!(
        value["source_spans"]["property_metadata"]["runId"]["rust_name"],
        "run_id"
    );
    assert_eq!(
        value["source_spans"]["property_metadata"]["runId"]["wire_name"],
        "runId"
    );
}

#[test]
fn build_schema_task_rejects_empty_property_metadata_names() {
    let missing_rust = schema_input("RunSummary", 120).with_property_metadata(
        "runId",
        AdapterProperty::new(" ", "runId", SchemaType::String, true),
    );
    let err = build_schema_task(&missing_rust, &[]).expect_err("empty rust_name rejected");
    assert!(matches!(
        err,
        PayloadError::Fragment(FragmentError::MissingField { ref field })
            if field.contains("property_metadata.runId.rust_name")
    ));

    let missing_wire = schema_input("RunSummary", 120).with_property_metadata(
        "runId",
        AdapterProperty::new("run_id", "", SchemaType::String, true),
    );
    let err = build_schema_task(&missing_wire, &[]).expect_err("empty wire_name rejected");
    assert!(matches!(
        err,
        PayloadError::Fragment(FragmentError::MissingField { ref field })
            if field.contains("property_metadata.runId.wire_name")
    ));
}

#[test]
fn build_route_task_embeds_route_handler_and_nearby_spans() {
    let input = route_input(Method::Post, "/api/runs");
    let index = schema_index();
    let task = build_route_task(&input, &index).expect("build route task");

    assert_eq!(task.id, "route:POST /api/runs");
    assert_eq!(task.kind, TaskKind::Route);
    assert_eq!(task.target_key, "POST /api/runs");
    assert_eq!(task.transport.as_deref(), Some("http"));
    assert_eq!(task.discovery_source.as_deref(), Some("adapter_static"));

    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
        .expect("parse payload");
    assert_eq!(payload.kind(), TaskKind::Route);
    assert_eq!(payload.schema_index(), index.as_slice());
    let TaskPayload::Route(route) = payload else {
        panic!("expected route payload");
    };
    assert_eq!(route.method, Method::Post);
    assert_eq!(route.path, "/api/runs");
    assert_eq!(route.transport, Transport::Http);
    assert_eq!(
        route.source_spans.route_span,
        Some(span(
            "sim/src/server.rs",
            334,
            ".route(\"/api/runs\", get(get_runs).post(post_run))"
        ))
    );
    assert_eq!(
        route.source_spans.handler_span,
        Some(span(
            "sim/src/server.rs",
            480,
            "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
        ))
    );
    assert_eq!(
        route.source_spans.nearby_schema_spans["CreateRunRequest"],
        span(
            "sim/src/domain.rs",
            90,
            "pub struct CreateRunRequest { pub seed: u64 }"
        )
    );
}

#[test]
fn task_payload_roundtrips_both_variants() {
    let index = schema_index();
    let schema_payload = TaskPayload::Schema(SchemaTaskPayload {
        task_id: "schema:RunSummary".to_owned(),
        schema_name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans::for_schema(
            span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
            BTreeMap::from([(
                "id".to_owned(),
                span("sim/src/domain.rs", 121, "    pub id: String,"),
            )]),
        ),
        schema_index: index.clone(),
        excluded_reason: None,
    });
    let route_payload = TaskPayload::Route(RouteTaskPayload {
        task_id: "route:POST /api/runs".to_owned(),
        method: Method::Post,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        discovery_source: DiscoverySource::AdapterStatic,
        source_spans: TaskSourceSpans::for_route(
            span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", post(post_run))",
            ),
            Some(span("sim/src/server.rs", 480, "async fn post_run()")),
            BTreeMap::from([(
                "CreateRunRequest".to_owned(),
                span("sim/src/domain.rs", 90, "pub struct CreateRunRequest {}"),
            )]),
        ),
        schema_index: index,
        security: None,
        view_name: None,
        path_constraints: BTreeMap::new(),
        schema_seeds: vec!["RunSummary".to_owned()],
        schema_seed_unknown: Some(false),
        excluded_reason: None,
    });
    for payload in [&schema_payload, &route_payload] {
        let json = payload.to_json().expect("serialize");
        let parsed = TaskPayload::from_json(&json).expect("deserialize");
        assert_eq!(&parsed, payload);
    }

    // Route payloads written before issue #102 carry no handler seed
    // fields; they still parse, and completeness treats the missing
    // analysis as unknown rather than claiming the seeds are complete.
    let mut legacy: serde_json::Value =
        serde_json::from_str(&route_payload.to_json().expect("route json"))
            .expect("route payload value");
    let object = legacy.as_object_mut().expect("route payload object");
    assert!(object.remove("schema_seeds").is_some());
    assert!(object.remove("schema_seed_unknown").is_some());
    let parsed = TaskPayload::from_json(&legacy.to_string()).expect("legacy route payload");
    let TaskPayload::Route(route) = parsed else {
        panic!("expected route payload");
    };
    assert!(route.schema_seeds.is_empty());
    assert_eq!(route.schema_seed_unknown, None);
}

#[test]
fn legacy_schema_payload_without_property_metadata_still_parses() {
    let legacy = serde_json::json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "schema_name": "RunSummary",
        "source_kind": "llm_draft",
        "discovery_source": "adapter_static",
        "source_spans": {
            "declaration_span": {
                "file": "sim/src/domain.rs",
                "start_line": 120,
                "end_line": 120,
                "snippet": "pub struct RunSummary {"
            },
            "property_spans": {
                "id": {
                    "file": "sim/src/domain.rs",
                    "start_line": 121,
                    "end_line": 121,
                    "snippet": "    pub id: String,"
                }
            }
        },
        "schema_index": []
    });
    let payload = TaskPayload::from_json(&legacy.to_string())
        .expect("legacy schema payload without property_metadata parses");
    let TaskPayload::Schema(schema) = payload else {
        panic!("expected schema payload");
    };
    assert!(schema.source_spans.property_metadata.is_empty());
    assert_eq!(
        schema.source_spans.property_spans["id"],
        span("sim/src/domain.rs", 121, "    pub id: String,")
    );
}

#[test]
fn enqueue_writes_schema_tasks_before_route_tasks() {
    let mut store = Store::open(":memory:").expect("open store");
    let schemas = vec![
        schema_input("RunSummary", 120),
        schema_input("CreateRunRequest", 90),
    ];
    let routes = vec![
        route_input(Method::Post, "/api/runs"),
        route_input(Method::Get, "/health"),
    ];
    let index = schema_index();
    let tasks = enqueue_discovery_tasks(&mut store, &schemas, &routes, &index)
        .expect("enqueue discovery tasks");
    assert_eq!(
        tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
        vec![
            TaskKind::Schema,
            TaskKind::Schema,
            TaskKind::Route,
            TaskKind::Route
        ]
    );

    let listed = store
        .list_tasks(None, Some(TaskStatus::Pending))
        .expect("list tasks");
    assert_eq!(
        listed
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "schema:RunSummary",
            "schema:CreateRunRequest",
            "route:POST /api/runs",
            "route:GET /health"
        ]
    );

    // Unfiltered claims follow insertion order, so schemas come first.
    let batch = store
        .claim_batch_at(None, 4, 300, 1_000)
        .expect("claim all");
    assert_eq!(
        batch.tasks.iter().map(|task| task.kind).collect::<Vec<_>>(),
        vec![
            TaskKind::Schema,
            TaskKind::Schema,
            TaskKind::Route,
            TaskKind::Route
        ]
    );
}

#[test]
fn kind_filtered_claims_can_prioritise_schema_then_route() {
    let mut store = Store::open(":memory:").expect("open store");
    let index = schema_index();
    enqueue_discovery_tasks(
        &mut store,
        &[schema_input("RunSummary", 120)],
        &[route_input(Method::Post, "/api/runs")],
        &index,
    )
    .expect("enqueue");

    let schema_batch = store
        .claim_batch_at(Some(TaskKind::Schema), 10, 300, 1_000)
        .expect("claim schemas");
    assert_eq!(schema_batch.tasks.len(), 1);
    assert_eq!(schema_batch.tasks[0].kind, TaskKind::Schema);
    let route_batch = store
        .claim_batch_at(Some(TaskKind::Route), 10, 300, 1_001)
        .expect("claim routes");
    assert_eq!(route_batch.tasks.len(), 1);
    assert_eq!(route_batch.tasks[0].kind, TaskKind::Route);
}

#[test]
fn claim_payload_carries_handler_source_and_nearby_structs() {
    let mut store = Store::open(":memory:").expect("open store");
    let index = schema_index();
    enqueue_discovery_tasks(
        &mut store,
        &[schema_input("RunSummary", 120)],
        &[route_input(Method::Post, "/api/runs")],
        &index,
    )
    .expect("enqueue");
    let batch = store
        .claim_batch_at(Some(TaskKind::Route), 1, 300, 1_000)
        .expect("claim route");
    let task = &batch.tasks[0];
    let claim = build_claim_payload(task, &batch.claim_id).expect("claim payload");

    assert_eq!(claim.task_id, "route:POST /api/runs");
    assert_eq!(claim.kind, TaskKind::Route);
    assert_eq!(claim.target_key, "POST /api/runs");
    assert_eq!(claim.transport, Some(Transport::Http));
    assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
    assert_eq!(claim.claim_id, batch.claim_id);
    assert_eq!(claim.schema_index, index);
    assert_eq!(claim.source_kind, None, "route tasks carry no source kind");
    assert_eq!(
        claim.source_spans.handler_span,
        Some(span(
            "sim/src/server.rs",
            480,
            "async fn post_run(Json(req): Json<CreateRunRequest>) -> Json<RunSummary>"
        ))
    );
    assert_eq!(
        claim.source_spans.nearby_schema_spans["CreateRunRequest"],
        span(
            "sim/src/domain.rs",
            90,
            "pub struct CreateRunRequest { pub seed: u64 }"
        )
    );

    let json = claim.to_json().expect("claim json");
    assert!(json.contains("async fn post_run"));
    assert!(json.contains("pub struct CreateRunRequest"));
    assert!(json.contains("CreateRunRequest"));
    assert!(json.contains("RunSummary"));
}

#[test]
fn claim_payload_for_schema_task_carries_declaration_and_fields() {
    let mut store = Store::open(":memory:").expect("open store");
    let index = schema_index();
    enqueue_discovery_tasks(&mut store, &[schema_input("RunSummary", 120)], &[], &index)
        .expect("enqueue");
    let batch = store
        .claim_batch_at(Some(TaskKind::Schema), 1, 300, 1_000)
        .expect("claim schema");
    let claim =
        ClaimPayload::from_task(&batch.tasks[0], &batch.claim_id).expect("schema claim payload");

    assert_eq!(claim.kind, TaskKind::Schema);
    assert_eq!(claim.transport, None);
    assert_eq!(claim.discovery_source, Some(DiscoverySource::AdapterStatic));
    assert_eq!(claim.source_kind, Some(SourceKind::DeterministicStatic));
    assert_eq!(
        claim.source_spans.declaration_span,
        Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
    );
    assert_eq!(
        claim.source_spans.property_spans["id"],
        span("sim/src/domain.rs", 121, "    pub id: String,")
    );
    assert_eq!(claim.schema_index, index);
}

#[test]
fn claim_payload_can_override_schema_index_at_claim_time() {
    let index = schema_index();
    let input = schema_input("RunSummary", 120);
    let task = build_schema_task(&input, &index).expect("build");
    let fresh = vec![SchemaIndexEntry::new("FreshSchema")];
    let claim = build_claim_payload_with_schema_index(&task, "claim-9", Some(&fresh))
        .expect("claim payload");
    assert_eq!(claim.schema_index, fresh);
    assert_eq!(claim.claim_id, "claim-9");
}

#[test]
fn task_kind_serde_matches_store_spellings() {
    for kind in [TaskKind::Schema, TaskKind::Route, TaskKind::Requeue] {
        let json = serde_json::to_string(&kind).expect("serialize kind");
        assert_eq!(json, format!("\"{}\"", kind.as_str()));
        assert_eq!(
            serde_json::from_str::<TaskKind>(&json).expect("deserialize kind"),
            kind
        );
    }
    assert!(serde_json::from_str::<TaskKind>("\"bogus\"").is_err());
}

#[test]
fn route_payload_carries_security_hint_and_view_name() {
    let input = route_input(Method::Get, "/api/status")
        .with_security_hint(SecurityHint {
            requires_auth: false,
        })
        .with_view_name("api:status");
    let task = build_route_task(&input, &[]).expect("build route task");
    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload_json"))
        .expect("parse payload");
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

    let json = task.payload_json.expect("payload json");
    assert!(json.contains("\"requires_auth\":false"));
    assert!(json.contains("\"view_name\":\"api:status\""));

    // Absent metadata is omitted from the wire shape.
    let plain =
        build_route_task(&route_input(Method::Get, "/health"), &[]).expect("build plain route");
    let plain_json = plain.payload_json.expect("payload json");
    assert!(!plain_json.contains("requires_auth"));
    assert!(!plain_json.contains("view_name"));
}

#[test]
fn verified_fragment_from_draft_sets_kind_target_and_count() {
    let schema_fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: span("sim/src/domain.rs", 120, "pub struct RunSummary {"),
        description: None,
        properties: BTreeMap::new(),
    });
    let row = verified_fragment_from_draft(&schema_fragment, "{}", 3, "2026-01-01T00:00:00Z")
        .expect("verified fragment row");
    assert_eq!(row.task_id, "schema:RunSummary");
    assert_eq!(row.kind, FragmentKind::Schema.as_str());
    assert_eq!(row.target_key, "RunSummary");
    assert_eq!(row.kept_element_count, 3);
    assert_eq!(row.evidence_json, "{}");
    assert_eq!(row.updated_at, "2026-01-01T00:00:00Z");
    assert_eq!(
        serde_json::from_str::<DraftFragment>(&row.fragment_json).expect("roundtrip"),
        schema_fragment
    );
}
