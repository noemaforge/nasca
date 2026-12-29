use super::helpers::*;
use super::*;

#[test]
fn submit_type_mismatch_requeue_commit_failure_rolls_back_canonical_submission() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let schema_batch = app
        .next(Some(TaskKind::Schema), 10)
        .expect("claim schema task");
    let claim_id = schema_batch.claim_id.clone();
    let fragment = DraftFragment::Schema(t43_mismatched_schema_fragment());

    crate::io::store::fail_next_commit();
    let err = app
        .submit_fragment(&claim_id, &fragment)
        .expect_err("injected commit failure must fail submit");
    assert!(
        err.to_string().contains("injected commit failure"),
        "unexpected error: {err}"
    );
    {
        let store = app.store().expect("store");
        let task = store
            .get_task("schema:RunSummary")
            .expect("get task")
            .expect("schema task");
        assert_eq!(
            task.status,
            TaskStatus::Claimed,
            "canonical task must stay claimed after rollback"
        );
        assert_eq!(task.claim_id.as_deref(), Some(claim_id.as_str()));
        assert!(
            store
                .get_verified_fragment("schema:RunSummary")
                .expect("get fragment")
                .is_none(),
            "fragment row must roll back with the failed commit"
        );
        assert!(
            store
                .get_task("requeue:RunSummary")
                .expect("get requeue")
                .is_none(),
            "type-mismatch requeue must roll back with the failed commit"
        );
        assert!(
            store.list_drops().expect("list drops").is_empty(),
            "drops must roll back with the failed commit"
        );
    }

    // Retrying under the same claim succeeds and commits both the
    // fragment/done status and the type-mismatch requeue.
    let submitted = app
        .submit_fragment(&claim_id, &fragment)
        .expect("retry must succeed");
    assert_eq!(submitted.task_status, "done");
    assert_eq!(submitted.type_mismatches.len(), 1);
    let store = app.store().expect("store");
    assert_eq!(
        store
            .get_task("schema:RunSummary")
            .expect("get")
            .expect("schema task")
            .status,
        TaskStatus::Done
    );
    assert!(
        store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .is_some()
    );
    let requeue = store
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue task");
    assert_eq!(requeue.status, TaskStatus::Pending);
}

#[test]
fn submit_type_mismatch_requeue_commit_failure_rolls_back_requeue_completion() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let schema_batch = app
        .next(Some(TaskKind::Schema), 10)
        .expect("claim schema task");
    let first_fragment = DraftFragment::Schema(t43_mismatched_schema_fragment());
    let first = app
        .submit_fragment(&schema_batch.claim_id, &first_fragment)
        .expect("first submit");
    assert_eq!(first.type_mismatches.len(), 1);
    let old_row = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("get")
        .expect("row");

    let requeue_batch = app
        .next(Some(TaskKind::Requeue), 1)
        .expect("claim requeue task");
    assert_eq!(requeue_batch.tasks.len(), 1);
    assert_eq!(requeue_batch.tasks[0].task_id, "requeue:RunSummary");
    let requeue_claim = requeue_batch.claim_id.clone();

    let mut changed_schema = t43_mismatched_schema_fragment();
    changed_schema.description = Some("Changed mismatch description.".to_owned());
    let changed = DraftFragment::Schema(changed_schema);
    crate::io::store::fail_next_commit();
    let err = app
        .submit_fragment(&requeue_claim, &changed)
        .expect_err("injected commit failure must fail requeue completion");
    assert!(
        err.to_string().contains("injected commit failure"),
        "unexpected error: {err}"
    );
    {
        let store = app.store().expect("store");
        let requeue = store
            .get_task("requeue:RunSummary")
            .expect("get")
            .expect("requeue task");
        assert_eq!(
            requeue.status,
            TaskStatus::Claimed,
            "requeue task must stay claimed after rollback"
        );
        assert_eq!(requeue.claim_id.as_deref(), Some(requeue_claim.as_str()));
        let row = store
            .get_verified_fragment("schema:RunSummary")
            .expect("get")
            .expect("row");
        assert_eq!(
            row.fragment_json, old_row.fragment_json,
            "canonical fragment must roll back with the failed commit"
        );
        assert_eq!(row.evidence_json, old_row.evidence_json);
    }

    let submitted = app
        .submit_fragment(&requeue_claim, &changed)
        .expect("requeue retry must succeed");
    assert_eq!(submitted.task_status, "done");
    assert_eq!(submitted.type_mismatches.len(), 1);
    let store = app.store().expect("store");
    let new_row = store
        .get_verified_fragment("schema:RunSummary")
        .expect("get")
        .expect("row");
    assert_ne!(new_row.fragment_json, old_row.fragment_json);
    assert!(
        new_row
            .fragment_json
            .contains("Changed mismatch description.")
    );
    // The still-mismatched resubmission reopens the requeue task so the
    // schema can be corrected again.
    let requeue = store
        .get_task("requeue:RunSummary")
        .expect("get")
        .expect("requeue task");
    assert_eq!(requeue.status, TaskStatus::Pending);
    assert_eq!(requeue.claim_id, None);
}

#[test]
fn submit_and_assemble_axum_end_to_end_with_yaml_and_sidecar() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);
    assert_eq!(summary.schemas_enqueued, 1);
    assert_eq!(summary.routes_enqueued, 1);

    // Schema submission through the JSON-string API accepts the blueprint
    // payload and keeps every element (structural + inferred descriptions).
    let schema_batch = app
        .next(Some(TaskKind::Schema), 10)
        .expect("claim schema task");
    assert_eq!(schema_batch.tasks[0].task_id, "schema:RunSummary");
    let schema_fragment = DraftFragment::Schema(t43_schema_fragment());
    let schema_json = serde_json::to_string(&schema_fragment).expect("serialize schema");
    let schema_result = app
        .submit(&schema_batch.claim_id, &schema_json)
        .expect("submit schema json");
    assert_eq!(schema_result.task_id, "schema:RunSummary");
    assert_eq!(schema_result.claim_id, schema_batch.claim_id);
    assert_eq!(schema_result.proposed, 5);
    assert_eq!(schema_result.kept, 5);
    assert_eq!(schema_result.dropped, 0);
    assert!(schema_result.drops.is_empty());
    assert_conservation(&schema_result);
    let schema_kept = schema_result
        .kept_elements
        .iter()
        .map(|element| (element.pointer.as_str(), element.evidence.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        schema_kept,
        vec![
            ("/components/schemas/RunSummary", "static"),
            ("/components/schemas/RunSummary/properties/id", "static"),
            ("/components/schemas/RunSummary/properties/seed", "static"),
            ("/components/schemas/RunSummary/description", "inferred"),
            (
                "/components/schemas/RunSummary/properties/id/description",
                "inferred"
            ),
        ]
    );

    let stored_schema = app
        .store()
        .expect("store")
        .get_verified_fragment("schema:RunSummary")
        .expect("get verified schema")
        .expect("schema row");
    assert_eq!(stored_schema.kind, "schema");
    assert_eq!(stored_schema.target_key, "RunSummary");
    assert_eq!(stored_schema.kept_element_count, 5);
    let stored_schema_json: serde_json::Value =
        serde_json::from_str(&stored_schema.evidence_json).expect("evidence json");
    assert_eq!(stored_schema_json["kept"].as_array().map(Vec::len), Some(5));

    // Route submission references the verified schema and carries every
    // route element kind with canonical pointers.
    let route_batch = app
        .next(Some(TaskKind::Route), 10)
        .expect("claim route task");
    assert_eq!(route_batch.tasks.len(), 1);
    let claim = &route_batch.tasks[0];
    assert_eq!(claim.task_id, "route:GET /api/runs");
    assert!(
        claim
            .schema_index
            .iter()
            .any(|entry| entry.name == "RunSummary"),
        "fresh schema index should include verified RunSummary"
    );
    let route_result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(t43_full_route())),
        )
        .expect("submit route");
    assert_eq!(route_result.task_id, "route:GET /api/runs");
    assert_eq!(route_result.proposed, 11);
    assert_eq!(route_result.kept, 11);
    assert_eq!(route_result.dropped, 0);
    assert_conservation(&route_result);
    let route_pointers = route_result
        .kept_elements
        .iter()
        .map(|element| element.pointer.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        route_pointers,
        vec![
            "/paths/GET ~1api~1runs",
            "/paths/GET ~1api~1runs/parameters/0",
            "/paths/GET ~1api~1runs/requestBody",
            "/paths/GET ~1api~1runs/responses/200",
            "/paths/GET ~1api~1runs/responses/200/headers/X-Request-Id",
            "/paths/GET ~1api~1runs/security",
            "/paths/GET ~1api~1runs/summary",
            "/paths/GET ~1api~1runs/description",
            "/paths/GET ~1api~1runs/parameters/0/description",
            "/paths/GET ~1api~1runs/requestBody/description",
            "/paths/GET ~1api~1runs/responses/200/description",
        ]
    );
    let evidence_for = |pointer: &str| {
        route_result
            .kept_elements
            .iter()
            .find(|element| element.pointer == pointer)
            .map(|element| element.evidence.as_str())
            .expect("kept pointer")
    };
    assert_eq!(evidence_for("/paths/GET ~1api~1runs"), "cited");
    assert_eq!(evidence_for("/paths/GET ~1api~1runs/summary"), "inferred");
    assert_eq!(
        evidence_for("/paths/GET ~1api~1runs/responses/200"),
        "cited"
    );

    let assembled = app.assemble(false).expect("assemble");
    assert_eq!(assembled.paths, 1);
    assert_eq!(assembled.routes, 1);
    assert_eq!(assembled.schemas, 1);
    assert_eq!(assembled.counts.paths, 1);
    assert_eq!(assembled.counts.operations, 1);
    assert_eq!(assembled.counts.schemas, 1);
    assert!(assembled.counts.evidence_elements >= 15);
    assert_eq!(assembled.openapi_path, repo.join("openapi.yaml"));
    assert_eq!(assembled.evidence_path, repo.join("evidence.json"));
    assert_eq!(
        fs::read_to_string(repo.join("openapi.yaml")).expect("read yaml"),
        assembled.yaml
    );
    assert_eq!(
        fs::read_to_string(repo.join("evidence.json")).expect("read sidecar"),
        assembled.evidence_json
    );

    assert!(assembled.yaml.contains("openapi: \"3.1.0\""));
    assert!(assembled.yaml.contains("\"/api/runs\":"));
    assert!(assembled.yaml.contains("summary: \"List runs.\""));
    assert!(
        assembled
            .yaml
            .contains("description: \"Returns all runs.\"")
    );
    assert!(
        assembled
            .yaml
            .contains("      security:\n        - operatorPasscode: []")
    );
    assert!(assembled.yaml.contains("X-Request-Id:"));
    assert!(
        assembled
            .yaml
            .contains("$ref: \"#/components/schemas/RunSummary\"")
    );
    assert!(
        assembled
            .yaml
            .contains("operatorPasscode:\n      type: \"http\"\n      scheme: \"bearer\"")
    );
    assert!(
            assembled
                .yaml
                .contains("RunSummary:\n      type: \"object\"\n      description: \"Summary metadata for a simulation run.\"")
        );

    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    assert_eq!(sidecar["openapi"], "3.1.0");
    let elements = sidecar["elements"].as_object().expect("elements object");
    assert_eq!(
        elements["/components/schemas/RunSummary"]["evidence"],
        "static"
    );
    assert_eq!(
        elements["/components/schemas/RunSummary/properties/id"]["evidence"],
        "static"
    );
    assert_eq!(
        elements["/components/schemas/RunSummary/description"]["evidence"],
        "inferred"
    );
    assert_eq!(elements["/paths/GET ~1api~1runs"]["evidence"], "cited");
    assert_eq!(
        elements["/paths/GET ~1api~1runs/summary"]["evidence"],
        "inferred"
    );
    assert_eq!(
        elements["/paths/GET ~1api~1runs/responses/200/headers/X-Request-Id"]["evidence"],
        "cited"
    );
    assert_eq!(
        elements["/components/securitySchemes/operatorPasscode"]["evidence"],
        "cited"
    );
    assert_eq!(
        elements["/paths/GET ~1api~1runs"]["citation"]["file"],
        "src/server.rs"
    );
}

#[test]
fn rename_all_schema_property_is_anchored_on_rust_field_and_kept_end_to_end() {
    let (_dir, repo) = rename_all_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.adapters_used, vec!["rust-axum".to_owned()]);

    // Force the claimed schema task to `llm_draft` so the citation gate
    // runs rule 5 instead of the deterministic-static exemption.
    let claim = force_llm_draft_and_claim_schema(&mut app, "schema:RunSummary");
    assert_eq!(claim.source_kind, Some(SourceKind::LlmDraft));
    let metadata = &claim.source_spans.property_metadata["runId"];
    assert_eq!(metadata.rust_name, "run_id");
    assert_eq!(metadata.wire_name, "runId");
    assert_eq!(metadata.schema_type, SchemaType::String);
    assert!(metadata.required);

    let declaration = cite_in_source(
        RENAME_ALL_AXUM_SOURCE,
        "src/server.rs",
        "pub struct RunSummary {",
    );
    // The property key is the WIRE name (`runId`), but its citation is
    // the Rust field declaration line (`pub run_id: String,`).
    let run_id = cite_in_source(
        RENAME_ALL_AXUM_SOURCE,
        "src/server.rs",
        "    pub run_id: String,",
    );
    let fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: declaration,
        description: None,
        properties: BTreeMap::from([(
            "runId".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: run_id,
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    });
    let result = app
        .submit_fragment(&claim.claim_id, &fragment)
        .expect("submit rename_all schema");
    assert_eq!(result.proposed, 2);
    assert_eq!(result.kept, 2);
    assert_eq!(result.dropped, 0);
    assert!(result.drops.is_empty());
    assert_conservation(&result);
    let kept_property = result
        .kept_elements
        .iter()
        .find(|element| element.pointer == "/components/schemas/RunSummary/properties/runId")
        .expect("wire-named property kept");
    assert_eq!(kept_property.evidence, "cited");

    let assembled = app.assemble(false).expect("assemble rename_all schema");
    assert!(assembled.yaml.contains("runId:"), "{}", assembled.yaml);
    assert!(
        !assembled.yaml.contains("run_id:"),
        "emitted OpenAPI property must keep the wire name: {}",
        assembled.yaml
    );
}

#[test]
fn rename_all_schema_property_still_drops_when_cited_identifier_is_wrong() {
    let (_dir, repo) = rename_all_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let claim = force_llm_draft_and_claim_schema(&mut app, "schema:RunSummary");

    let declaration = cite_in_source(
        RENAME_ALL_AXUM_SOURCE,
        "src/server.rs",
        "pub struct RunSummary {",
    );
    // Citing the `seed` field line does not contain the Rust field
    // identifier `run_id` the wire name `runId` anchors on.
    let wrong = cite_in_source(
        RENAME_ALL_AXUM_SOURCE,
        "src/server.rs",
        "    pub seed: u64,",
    );
    let fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: declaration,
        description: None,
        properties: BTreeMap::from([(
            "runId".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: wrong,
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    });
    let result = app
        .submit_fragment(&claim.claim_id, &fragment)
        .expect("submit with wrong identifier");
    assert_eq!(result.kept, 1, "declaration stays kept");
    assert_eq!(result.dropped, 1);
    let drop_row = result
        .drops
        .iter()
        .find(|drop| drop.pointer == "/components/schemas/RunSummary/properties/runId")
        .expect("property drop record");
    assert_eq!(drop_row.drop_reason, "anchorMismatch");
    assert_eq!(result.task_status, "claimed");
}

#[test]
fn submit_python_ha_route_uses_python_language_and_anchor_rules() {
    let (_dir, repo) = write_repo(&[("homeassistant/components/api/views.py", T43_PYTHON_SOURCE)]);
    let mut app = App::init(&repo).expect("init workspace");
    let summary = app.discover(&[]).expect("discover");
    assert_eq!(summary.adapters_used, vec!["python-ha".to_owned()]);

    let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");
    assert_eq!(schema_batch.tasks.len(), 1);
    let schema_claim = &schema_batch.tasks[0];
    let declaration = schema_claim
        .source_spans
        .declaration_span
        .clone()
        .expect("declaration span");
    let id_span = schema_claim
        .source_spans
        .property_spans
        .get("id")
        .cloned()
        .expect("id property span");
    let schema_fragment = DraftFragment::Schema(SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: schema_claim
            .source_kind
            .unwrap_or(SourceKind::DeterministicStatic),
        citation: declaration,
        description: None,
        properties: BTreeMap::from([(
            "id".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                citation: id_span,
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
    });
    let schema_result = app
        .submit_fragment(&schema_batch.claim_id, &schema_fragment)
        .expect("submit python schema");
    assert_eq!(schema_result.dropped, 0);
    assert_conservation(&schema_result);

    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    assert_eq!(route_batch.tasks.len(), 1);
    let route_claim = &route_batch.tasks[0];
    assert_eq!(route_claim.task_id, "route:GET /api/status");
    let operation_citation = route_claim
        .source_spans
        .route_span
        .clone()
        .expect("route span");
    let handler_citation = route_claim
        .source_spans
        .handler_span
        .clone()
        .unwrap_or_else(|| operation_citation.clone());
    let route_fragment = RouteFragment {
        task_id: "route:GET /api/status".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/status".to_owned(),
        transport: Transport::Http,
        operation_citation,
        handler_citation,
        summary: Some("API status.".to_owned()),
        description: None,
        security: Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: cite_t43_python(
                "homeassistant/components/api/views.py",
                "requires_auth = True",
            ),
            location: None,
            cookie_name: None,
        }),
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
                citation: cite_t43_python(
                    "homeassistant/components/api/views.py",
                    "        return self.json(",
                ),
                description: None,
                sse: None,
            },
        )]),
    };
    let route_result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route_fragment)),
        )
        .expect("submit python route");
    assert_eq!(route_result.dropped, 0);
    assert_eq!(route_result.kept, 4);
    assert_conservation(&route_result);
    // The implicit-200 `self.json(` marker comes from the detected
    // python-ha adapter, not from a Rust table.
    let response = route_result
        .kept_elements
        .iter()
        .find(|element| element.pointer.ends_with("/responses/200"))
        .expect("kept python response");
    assert_eq!(response.evidence, "cited");
    assert_eq!(response.element_kind, "statusCode");

    let assembled = app.assemble(false).expect("assemble python route");
    assert!(assembled.yaml.contains("\"/api/status\":"));
    assert!(assembled.yaml.contains("summary: \"API status.\""));
    assert!(assembled.yaml.contains("operatorPasscode:"));
    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    assert_eq!(
        sidecar["elements"]["/paths/GET ~1api~1status/responses/200"]["citation"]["file"],
        "homeassistant/components/api/views.py"
    );
}
