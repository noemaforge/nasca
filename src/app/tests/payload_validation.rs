use super::helpers::*;
use super::*;

#[test]
fn requeue_payload_roundtrips_documented_shape() {
    let full = TaskPayload::Requeue(RequeuePayload {
        http_status: Some(418),
        response_json: Some("{\"error\":\"teapot\"}".to_owned()),
        ..RequeuePayload::new(
            "requeue:POST /api/runs",
            "POST /api/runs",
            "unexpectedStatus",
        )
    });
    let json = full.to_json().expect("serialize");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).expect("json value"),
        serde_json::json!({
            "kind": "requeue",
            "task_id": "requeue:POST /api/runs",
            "target_key": "POST /api/runs",
            "reason": "unexpectedStatus",
            "http_status": 418,
            "response_json": "{\"error\":\"teapot\"}",
        })
    );
    assert_eq!(TaskPayload::from_json(&json).expect("deserialize"), full);
    assert_eq!(full.kind(), TaskKind::Requeue);
    assert_eq!(full.task_id(), "requeue:POST /api/runs");

    // Minimal payload: optional evidence fields are omitted, not null.
    let minimal = TaskPayload::Requeue(RequeuePayload::new(
        "requeue:GET /health",
        "GET /health",
        "missing-operation-description",
    ));
    let json = minimal.to_json().expect("serialize");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).expect("value"),
        serde_json::json!({
            "kind": "requeue",
            "task_id": "requeue:GET /health",
            "target_key": "GET /health",
            "reason": "missing-operation-description",
        })
    );
    assert_eq!(TaskPayload::from_json(&json).expect("parse"), minimal);
}

#[test]
fn requeue_payload_roundtrips_probe_fields_and_accepts_legacy_json() {
    let full = TaskPayload::Requeue(RequeuePayload {
        http_status: Some(200),
        response_json: Some("{\"id\":\"run\"}".to_owned()),
        pointer: Some("/components/schemas/RunSummary/properties/id".to_owned()),
        element_kind: Some("responseField".to_owned()),
        expected: Some("int".to_owned()),
        observed: Some("string".to_owned()),
        canonical_task_id: Some("schema:RunSummary".to_owned()),
        canonical_kind: Some("schema".to_owned()),
        source_kind: Some(SourceKind::LlmDraft),
        ..RequeuePayload::new("requeue:RunSummary", "RunSummary", "typeMismatch")
    });
    let json = full.to_json().expect("serialize");
    let value: serde_json::Value = serde_json::from_str(&json).expect("json value");
    assert_eq!(
        value["pointer"],
        "/components/schemas/RunSummary/properties/id"
    );
    assert_eq!(value["element_kind"], "responseField");
    assert_eq!(value["expected"], "int");
    assert_eq!(value["observed"], "string");
    assert_eq!(value["canonical_task_id"], "schema:RunSummary");
    assert_eq!(value["canonical_kind"], "schema");
    assert_eq!(value["source_kind"], "llm_draft");
    assert_eq!(TaskPayload::from_json(&json).expect("deserialize"), full);

    // A legacy row carrying only the pre-T5.4 fields still deserializes,
    // with every new optional field defaulting to None.
    let legacy = serde_json::json!({
        "kind": "requeue",
        "task_id": "requeue:GET /health",
        "target_key": "GET /health",
        "reason": "missing-operation-description",
        "http_status": 200,
        "response_json": "{}",
    });
    let parsed =
        TaskPayload::from_json(&legacy.to_string()).expect("legacy requeue payload parses");
    let TaskPayload::Requeue(payload) = parsed else {
        panic!("expected requeue payload");
    };
    assert_eq!(payload.pointer, None);
    assert_eq!(payload.element_kind, None);
    assert_eq!(payload.expected, None);
    assert_eq!(payload.observed, None);
    assert_eq!(payload.canonical_task_id, None);
    assert_eq!(payload.canonical_kind, None);
    assert_eq!(payload.source_kind, None);
}

#[test]
fn requeue_payload_maps_probe_requeue_fields() {
    use crate::io::probe_runner::ProbeRequeue;

    let probe = ProbeRequeue {
        task_id: "schema:RunSummary".to_owned(),
        target_key: "RunSummary".to_owned(),
        pointer: Some("/components/schemas/RunSummary/properties/id".to_owned()),
        element_kind: Some("responseField".to_owned()),
        verdict: "typeMismatch".to_owned(),
        expected: Some("int".to_owned()),
        observed: Some("string".to_owned()),
        http_status: Some(200),
        response_json: Some(serde_json::json!({ "id": "run", "token": "secret" })),
    };
    let payload = RequeuePayload::from_probe_requeue(&probe)
        .with_source_kind(SourceKind::DeterministicStatic);
    assert_eq!(payload.task_id, "requeue:RunSummary");
    assert_eq!(payload.target_key, "RunSummary");
    assert_eq!(payload.reason, "typeMismatch");
    assert_eq!(payload.http_status, Some(200));
    let response = payload.response_json.as_deref().expect("response json");
    assert!(response.contains("\"id\":\"run\""), "{response}");
    assert_eq!(
        payload.pointer.as_deref(),
        Some("/components/schemas/RunSummary/properties/id")
    );
    assert_eq!(payload.element_kind.as_deref(), Some("responseField"));
    assert_eq!(payload.expected.as_deref(), Some("int"));
    assert_eq!(payload.observed.as_deref(), Some("string"));
    assert_eq!(
        payload.canonical_task_id.as_deref(),
        Some("schema:RunSummary")
    );
    assert_eq!(payload.canonical_kind.as_deref(), Some("schema"));
    assert_eq!(payload.source_kind, Some(SourceKind::DeterministicStatic));

    // A route-target probe requeue derives canonical_kind route and leaves
    // source_kind unset by default.
    let route_probe = ProbeRequeue {
        task_id: "route:GET /api/runs/{id}".to_owned(),
        target_key: "GET /api/runs/{id}".to_owned(),
        verdict: "unexpectedStatus".to_owned(),
        ..probe
    };
    let route_payload = RequeuePayload::from_probe_requeue(&route_probe);
    assert_eq!(route_payload.task_id, "requeue:GET /api/runs/{id}");
    assert_eq!(
        route_payload.canonical_task_id.as_deref(),
        Some("route:GET /api/runs/{id}")
    );
    assert_eq!(route_payload.canonical_kind.as_deref(), Some("route"));
    assert_eq!(route_payload.source_kind, None);
}

#[test]
fn claim_payload_passes_through_requeue_payload_json() {
    let mut store = Store::open(":memory:").expect("open store");
    let index = schema_index();
    let mut with_payload = Task::pending(
        "requeue:POST /api/runs",
        TaskKind::Requeue,
        "POST /api/runs",
    );
    with_payload.discovery_source = Some("agent_registered".to_owned());
    let requeue = RequeuePayload {
        canonical_task_id: Some("route:POST /api/runs".to_owned()),
        canonical_kind: Some("route".to_owned()),
        source_kind: Some(SourceKind::LlmDraft),
        source_spans: TaskSourceSpans::for_route(
            span(
                "sim/src/server.rs",
                334,
                ".route(\"/api/runs\", post(post_run))",
            ),
            Some(span("sim/src/server.rs", 480, "async fn post_run()")),
            BTreeMap::new(),
        ),
        schema_index: index.clone(),
        ..RequeuePayload::new(
            "requeue:POST /api/runs",
            "POST /api/runs",
            "unexpectedStatus",
        )
    };
    with_payload.payload_json = Some(TaskPayload::Requeue(requeue).to_json().expect("json"));
    store.enqueue_task(&with_payload).expect("enqueue");
    store
        .enqueue_task(&Task::pending(
            "requeue:GET /health",
            TaskKind::Requeue,
            "GET /health",
        ))
        .expect("enqueue bare");

    let batch = store
        .claim_batch_at(Some(TaskKind::Requeue), 2, 300, 1_000)
        .expect("claim requeues");
    assert_eq!(batch.tasks.len(), 2);

    // With a payload: spans, schema index, and transport-free metadata
    // pass through.
    let claim = build_claim_payload(&batch.tasks[0], &batch.claim_id).expect("claim payload");
    assert_eq!(claim.kind, TaskKind::Requeue);
    assert_eq!(claim.target_key, "POST /api/runs");
    assert_eq!(claim.transport, None);
    // The requeue arm surfaces canonical ids and the canonical schema
    // source_kind (when present in the payload).
    assert_eq!(claim.source_kind, Some(SourceKind::LlmDraft));
    assert_eq!(
        claim.canonical_task_id.as_deref(),
        Some("route:POST /api/runs")
    );
    assert_eq!(claim.canonical_kind.as_deref(), Some("route"));
    assert_eq!(
        claim.discovery_source,
        Some(DiscoverySource::AgentRegistered)
    );
    assert_eq!(
        claim.source_spans.route_span,
        Some(span(
            "sim/src/server.rs",
            334,
            ".route(\"/api/runs\", post(post_run))"
        ))
    );
    assert_eq!(claim.schema_index, index);
    assert_eq!(
        claim.requeue,
        Some(RequeuePayload {
            canonical_task_id: Some("route:POST /api/runs".to_owned()),
            canonical_kind: Some("route".to_owned()),
            source_kind: Some(SourceKind::LlmDraft),
            source_spans: TaskSourceSpans::for_route(
                span(
                    "sim/src/server.rs",
                    334,
                    ".route(\"/api/runs\", post(post_run))",
                ),
                Some(span("sim/src/server.rs", 480, "async fn post_run()")),
                BTreeMap::new(),
            ),
            schema_index: index,
            ..RequeuePayload::new(
                "requeue:POST /api/runs",
                "POST /api/runs",
                "unexpectedStatus",
            )
        })
    );

    // Without a payload (legacy requeue rows): empty spans and index.
    let bare = build_claim_payload(&batch.tasks[1], &batch.claim_id).expect("bare claim");
    assert_eq!(bare.kind, TaskKind::Requeue);
    assert_eq!(bare.source_spans, TaskSourceSpans::default());
    assert!(bare.schema_index.is_empty());
    assert_eq!(bare.requeue, None);
    assert_eq!(bare.canonical_task_id, None);
    assert_eq!(bare.canonical_kind, None);
}

#[test]
fn claim_payload_rejects_requeue_target_key_mismatch() {
    let mut task = Task::pending("requeue:POST /api/runs", TaskKind::Requeue, "POST /other");
    task.payload_json = Some(
        TaskPayload::Requeue(RequeuePayload::new(
            "requeue:POST /api/runs",
            "POST /api/runs",
            "unexpectedStatus",
        ))
        .to_json()
        .expect("json"),
    );
    assert!(matches!(
        build_claim_payload(&task, "claim-1"),
        Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("target_key")
    ));
}

#[test]
fn claim_payload_rejects_route_transport_mismatch() {
    let input = route_input(Method::Post, "/api/runs");
    let mut task = build_route_task(&input, &[]).expect("build route");
    task.transport = Some("sse".to_owned());
    assert!(matches!(
        build_claim_payload(&task, "claim-1"),
        Err(PayloadError::InvalidPayload { ref reason, .. }) if reason.contains("transport")
    ));
}

#[test]
fn claim_payload_rejects_missing_invalid_or_mismatched_payloads() {
    let mut task = Task::pending("route:GET /health", TaskKind::Route, "GET /health");
    assert!(matches!(
        build_claim_payload(&task, "claim-1"),
        Err(PayloadError::MissingPayload { .. })
    ));

    task.payload_json = Some("{not json".to_owned());
    assert!(matches!(
        build_claim_payload(&task, "claim-1"),
        Err(PayloadError::Json(_))
    ));

    let schema_task =
        build_schema_task(&schema_input("RunSummary", 120), &[]).expect("build schema task");
    let mut mismatched = task.clone();
    mismatched.payload_json = schema_task.payload_json.clone();
    assert!(matches!(
        build_claim_payload(&mismatched, "claim-1"),
        Err(PayloadError::PayloadKindMismatch { .. })
    ));

    let mut id_mismatch = schema_task.clone();
    id_mismatch.id = "schema:Other".to_owned();
    assert!(matches!(
        build_claim_payload(&id_mismatch, "claim-1"),
        Err(PayloadError::InvalidPayload { .. })
    ));

    let mut bad_transport = schema_task.clone();
    bad_transport.transport = Some("grpc".to_owned());
    assert!(matches!(
        build_claim_payload(&bad_transport, "claim-1"),
        Err(PayloadError::InvalidTransport { .. })
    ));

    let mut bad_discovery = schema_task;
    bad_discovery.discovery_source = Some("fallback".to_owned());
    assert!(matches!(
        build_claim_payload(&bad_discovery, "claim-1"),
        Err(PayloadError::InvalidDiscoverySource { .. })
    ));
}

#[test]
fn route_payload_target_key_must_match_task_row() {
    let input = route_input(Method::Post, "/api/runs");
    let mut task = build_route_task(&input, &[]).expect("build route");
    task.target_key = "POST /other".to_owned();
    assert!(matches!(
        build_claim_payload(&task, "claim-1"),
        Err(PayloadError::InvalidPayload { .. })
    ));
}

#[test]
fn builders_reject_empty_name_and_invalid_path() {
    let bad_schema = SchemaTaskInput::new(
        "   ",
        SourceKind::DeterministicStatic,
        span("sim/src/domain.rs", 1, "struct X;"),
    );
    assert!(matches!(
        build_schema_task(&bad_schema, &[]),
        Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
    ));

    let mut bad_route = route_input(Method::Get, "health");
    bad_route.path = "health".to_owned();
    assert!(matches!(
        build_route_task(&bad_route, &[]),
        Err(PayloadError::Fragment(FragmentError::InvalidPath { .. }))
    ));
}

#[test]
fn builders_reject_invalid_spans() {
    let empty_snippet = SchemaTaskInput::new(
        "RunSummary",
        SourceKind::DeterministicStatic,
        span("sim/src/domain.rs", 120, ""),
    );
    assert!(matches!(
        build_schema_task(&empty_snippet, &[]),
        Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
            if pointer == "declaration_span"
    ));

    let zero_line = SchemaTaskInput::new(
        "RunSummary",
        SourceKind::DeterministicStatic,
        span("sim/src/domain.rs", 0, "pub struct RunSummary {"),
    );
    assert!(matches!(
        build_schema_task(&zero_line, &[]),
        Err(PayloadError::Fragment(
            FragmentError::InvalidCitation { .. }
        ))
    ));

    let bad_property = schema_input("RunSummary", 120).with_property_span(
        "id",
        SourceSpan {
            file: "sim/src/domain.rs".to_owned(),
            start_line: 122,
            end_line: 121,
            snippet: "    pub id: String,".to_owned(),
        },
    );
    assert!(matches!(
        build_schema_task(&bad_property, &[]),
        Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
            if pointer == "property_spans.id"
    ));

    let mut bad_handler = route_input(Method::Post, "/api/runs");
    bad_handler.handler_citation = Some(span("sim/src/server.rs", 480, ""));
    assert!(matches!(
        build_route_task(&bad_handler, &[]),
        Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
            if pointer == "handler_citation"
    ));

    // A route task without a handler citation is valid and carries no
    // fabricated handler span.
    let mut no_handler = route_input(Method::Post, "/api/runs");
    no_handler.handler_citation = None;
    let task = build_route_task(&no_handler, &[]).expect("build without handler");
    let payload = TaskPayload::from_json(task.payload_json.as_deref().expect("payload"))
        .expect("parse payload");
    assert_eq!(payload.source_spans().handler_span, None);
    assert!(payload.source_spans().route_span.is_some());

    let mut bad_nearby = route_input(Method::Post, "/api/runs");
    bad_nearby.nearby_schema_spans.insert(
        "CreateRunRequest".to_owned(),
        span("", 90, "pub struct CreateRunRequest {}"),
    );
    assert!(matches!(
        build_route_task(&bad_nearby, &[]),
        Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
            if pointer == "nearby_schema_spans.CreateRunRequest"
    ));
}

#[test]
fn builders_reject_property_metadata_key_mismatch() {
    let mut input = schema_input("RunSummary", 120);
    let mut metadata = BTreeMap::new();
    metadata.insert(
        "runId".to_owned(),
        AdapterProperty::new("run_id", "differentWire", SchemaType::String, true),
    );
    input.property_metadata = metadata;
    assert!(matches!(
        build_schema_task(&input, &[]),
        Err(PayloadError::Fragment(FragmentError::MissingField { ref field }))
            if field.contains("must equal wire_name")
    ));
}

#[test]
fn builders_reject_invalid_schema_index_entries() {
    let input = schema_input("RunSummary", 120);
    let empty_name = vec![SchemaIndexEntry::new("   ")];
    assert!(matches!(
        build_schema_task(&input, &empty_name),
        Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
    ));

    let bad_citation = vec![SchemaIndexEntry::new("RunSummary").with_citation(span(
        "sim/src/domain.rs",
        0,
        "pub struct RunSummary {",
    ))];
    assert!(matches!(
        build_schema_task(&input, &bad_citation),
        Err(PayloadError::Fragment(FragmentError::InvalidCitation { ref pointer, .. }))
            if pointer == "schema_index[0].citation"
    ));

    let route = route_input(Method::Post, "/api/runs");
    assert!(matches!(
        build_route_task(&route, &empty_name),
        Err(PayloadError::Fragment(FragmentError::MissingField { .. }))
    ));
    assert!(matches!(
        build_route_task(&route, &bad_citation),
        Err(PayloadError::Fragment(
            FragmentError::InvalidCitation { .. }
        ))
    ));
}

#[test]
fn schema_index_from_verified_fragments_extracts_names_and_spans() {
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
    let schema_json = serde_json::to_string(&schema_fragment).expect("schema json");
    let fragments = vec![
        VerifiedFragment {
            task_id: "schema:RunSummary".to_owned(),
            kind: "schema".to_owned(),
            target_key: "RunSummary".to_owned(),
            fragment_json: schema_json,
            evidence_json: schema_evidence_with_kept(
                "RunSummary",
                &["/components/schemas/RunSummary"],
            ),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
        VerifiedFragment {
            task_id: "schema:CreateRunRequest".to_owned(),
            kind: "schema".to_owned(),
            target_key: "CreateRunRequest".to_owned(),
            fragment_json: "{}".to_owned(),
            evidence_json: schema_evidence_with_kept(
                "CreateRunRequest",
                &["/components/schemas/CreateRunRequest"],
            ),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
        VerifiedFragment {
            task_id: "route:GET /health".to_owned(),
            kind: "route".to_owned(),
            target_key: "GET /health".to_owned(),
            fragment_json: "{}".to_owned(),
            evidence_json: "{}".to_owned(),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
    ];
    let index = schema_index_from_verified_fragments(&fragments);
    assert_eq!(
        index
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["CreateRunRequest", "RunSummary"]
    );
    assert_eq!(index[0].task_id.as_deref(), Some("schema:CreateRunRequest"));
    assert_eq!(index[0].citation, None);
    assert_eq!(index[1].task_id.as_deref(), Some("schema:RunSummary"));
    assert_eq!(
        index[1].citation,
        Some(span("sim/src/domain.rs", 120, "pub struct RunSummary {"))
    );
    assert_eq!(index[1].source_kind, Some(SourceKind::DeterministicStatic));
}

#[test]
fn schema_index_excludes_schema_whose_declaration_was_dropped() {
    // LlmDraft schema whose declaration citation failed: only the
    // property pointer was kept, so the schema must not be advertised.
    let dropped_declaration = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:LlmDraft".to_owned(),
        name: "LlmDraft".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: span("sim/src/domain.rs", 1, "pub struct LlmDraft {"),
        description: None,
        properties: BTreeMap::new(),
    });
    let kept_schema = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Kept".to_owned(),
        name: "Kept".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: span("sim/src/domain.rs", 10, "pub struct Kept {"),
        description: None,
        properties: BTreeMap::new(),
    });
    let fragments = vec![
        VerifiedFragment {
            task_id: "schema:LlmDraft".to_owned(),
            kind: "schema".to_owned(),
            target_key: "LlmDraft".to_owned(),
            fragment_json: serde_json::to_string(&dropped_declaration).expect("json"),
            evidence_json: schema_evidence_with_kept(
                "LlmDraft",
                &["/components/schemas/LlmDraft/properties/id"],
            ),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
        VerifiedFragment {
            task_id: "schema:Kept".to_owned(),
            kind: "schema".to_owned(),
            target_key: "Kept".to_owned(),
            fragment_json: serde_json::to_string(&kept_schema).expect("json"),
            evidence_json: schema_evidence_with_kept("Kept", &["/components/schemas/Kept"]),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
        // Malformed evidence fails closed: not advertised.
        VerifiedFragment {
            task_id: "schema:Broken".to_owned(),
            kind: "schema".to_owned(),
            target_key: "Broken".to_owned(),
            fragment_json: "{}".to_owned(),
            evidence_json: "not json".to_owned(),
            kept_element_count: 1,
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            verified_commit: String::new(),
            nasca_version: String::new(),
            verified_at: String::new(),
        },
    ];
    let index = schema_index_from_verified_fragments(&fragments);
    assert_eq!(
        index
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Kept"]
    );
}
