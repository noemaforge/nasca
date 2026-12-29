use super::helpers::*;
use super::*;

#[test]
fn assemble_rejects_dangling_ref_without_writing_files() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    route.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("MissingSchema".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: cite_t43("src/server.rs", "Json(summary)"),
            description: None,
            sse: None,
        },
    )]);
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with dangling ref");
    assert_eq!(result.dropped, 0);

    let err = app.assemble(false).expect_err("dangling ref must fail");
    assert!(matches!(
        err,
        AppError::Emit(EmitError::DanglingRef {
            ref pointer,
            ref target,
        }) if pointer == "/paths/GET ~1api~1runs/responses/200"
            && target == "MissingSchema"
    ));
    assert!(!repo.join(OPENAPI_FILENAME).exists());
    assert!(!repo.join(EVIDENCE_FILENAME).exists());
}

#[test]
fn assemble_inline_evidence_and_repeated_runs_are_deterministic() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let (schema_result, route_result) = submit_t43_schema_and_route(&mut app);
    assert_eq!(schema_result.dropped, 0);
    assert_eq!(route_result.dropped, 0);

    let stable_sidecar = |evidence_json: &str| -> serde_json::Value {
        let mut sidecar: serde_json::Value =
            serde_json::from_str(evidence_json).expect("parse sidecar");
        let generated_at = sidecar["provenance"]["generated_at"]
            .as_str()
            .expect("generated_at")
            .to_owned();
        assert!(
            generated_at.ends_with('Z') && generated_at.len() == 20,
            "unexpected generated_at {generated_at:?}"
        );
        sidecar["provenance"]
            .as_object_mut()
            .expect("provenance object")
            .remove("generated_at");
        sidecar
    };

    let first = app.assemble(false).expect("first assemble");
    let yaml_first = fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read yaml");
    let sidecar_first = fs::read_to_string(repo.join(EVIDENCE_FILENAME)).expect("read sidecar");
    assert_eq!(yaml_first, first.yaml);
    assert_eq!(sidecar_first, first.evidence_json);
    let second = app.assemble(false).expect("second assemble");
    assert_eq!(first.yaml, second.yaml);
    assert_eq!(
        stable_sidecar(&first.evidence_json),
        stable_sidecar(&second.evidence_json)
    );
    assert_eq!(first.counts, second.counts);
    assert_eq!(
        yaml_first,
        fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read yaml again")
    );
    assert_eq!(
        second.evidence_json,
        fs::read_to_string(repo.join(EVIDENCE_FILENAME)).expect("read sidecar again")
    );
    assert!(!first.yaml.contains("x-evidence"));

    let inline = app.assemble(true).expect("inline assemble");
    assert!(inline.yaml.contains("x-evidence:"));
    assert!(inline.yaml.contains("evidence: \"cited\""));
    assert_eq!(
        stable_sidecar(&inline.evidence_json),
        stable_sidecar(&first.evidence_json)
    );
    assert_eq!(inline.counts, first.counts);
    assert_eq!(
        fs::read_to_string(repo.join(OPENAPI_FILENAME)).expect("read inline yaml"),
        inline.yaml
    );
}

#[test]
fn assemble_empty_workspace_and_partial_schema_only_workspace() {
    let (_dir, repo) = t43_axum_repo();
    let app = App::init(&repo).expect("init workspace");
    let empty = app.assemble(false).expect("assemble empty workspace");
    assert_eq!(empty.paths, 0);
    assert_eq!(empty.routes, 0);
    assert_eq!(empty.schemas, 0);
    assert!(empty.yaml.contains("paths: {}"));
    assert!(empty.yaml.contains("openapi: \"3.1.0\""));

    let (_dir2, repo2) = t43_axum_repo();
    let mut app2 = App::init(&repo2).expect("init workspace");
    app2.discover(&[]).expect("discover");
    let schema_batch = app2.next(Some(TaskKind::Schema), 10).expect("claim schema");
    app2.submit_fragment(
        &schema_batch.claim_id,
        &DraftFragment::Schema(t43_schema_fragment()),
    )
    .expect("submit schema");
    let schema_only = app2.assemble(false).expect("assemble schema only");
    assert_eq!(schema_only.paths, 0);
    assert_eq!(schema_only.routes, 0);
    assert_eq!(schema_only.schemas, 1);
    assert!(schema_only.yaml.contains("paths: {}"));
    assert!(schema_only.yaml.contains("components:"));
    assert!(schema_only.yaml.contains("RunSummary:"));
    assert!(!schema_only.yaml.contains("\"/api/runs\""));
}

#[test]
fn assemble_remaps_dropped_route_parameter_evidence_indices() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

    let mut bad_limit = cite_t43("src/server.rs", "let limit = 10u64;");
    bad_limit.snippet = "not the real line".to_owned();
    let value_citation = cite_t43("src/server.rs", "let value = 1u64;");
    let tags_citation = cite_t43("src/server.rs", "let tags = vec![\"a\"];");
    let mut route = t43_minimal_route(
        cite_t43("src/server.rs", "        .route(\"/api/runs\""),
        cite_t43("src/server.rs", "Json(summary)"),
    );
    route.parameters = vec![
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "limit".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: bad_limit,
            description: None,
        },
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "value".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: value_citation.clone(),
            description: Some("Surviving first parameter.".to_owned()),
        },
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "tags".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Array,
            format: None,
            pattern: None,
            citation: tags_citation.clone(),
            description: Some("Surviving second parameter.".to_owned()),
        },
    ];
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with dropped parameter 0");
    assert_eq!(result.dropped, 1);
    assert_eq!(
        result.drops[0].pointer,
        "/paths/GET ~1api~1runs/parameters/0"
    );
    assert_conservation(&result);

    let assembled = app.assemble(false).expect("assemble compacted route");
    assert_eq!(assembled.paths, 1);
    assert_eq!(assembled.routes, 1);
    assert!(assembled.yaml.contains("name: \"value\""));
    assert!(assembled.yaml.contains("name: \"tags\""));
    assert!(!assembled.yaml.contains("name: \"limit\""));

    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    let elements = sidecar["elements"].as_object().expect("elements object");
    let base = "/paths/GET ~1api~1runs";
    let p0 = format!("{base}/parameters/0");
    let p1 = format!("{base}/parameters/1");
    assert_eq!(
        elements[p0.as_str()]["citation"]["start_line"],
        serde_json::json!(value_citation.start_line)
    );
    assert_eq!(
        elements[p1.as_str()]["citation"]["start_line"],
        serde_json::json!(tags_citation.start_line)
    );
    assert_eq!(
        elements[format!("{base}/parameters/0/description").as_str()]["evidence"],
        "inferred"
    );
    assert_eq!(
        elements[format!("{base}/parameters/1/description").as_str()]["evidence"],
        "inferred"
    );
    assert!(!elements.contains_key(&format!("{base}/parameters/2")));
    assert!(!elements.contains_key(&format!("{base}/parameters/2/description")));
}

#[test]
fn assemble_omits_route_whose_operation_was_dropped() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");
    let mut bad_operation = cite_t43("src/server.rs", "        .route(\"/api/runs\"");
    bad_operation.snippet = "not the route line".to_owned();
    let route = t43_minimal_route(bad_operation, cite_t43("src/server.rs", "Json(summary)"));
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit route with dropped operation");
    assert_eq!(result.proposed, 2);
    assert_eq!(result.kept, 1);
    assert_eq!(result.dropped, 1);
    assert_conservation(&result);

    let assembled = app.assemble(false).expect("assemble omitted operation");
    assert_eq!(assembled.paths, 0);
    assert_eq!(assembled.routes, 0);
    assert!(assembled.yaml.contains("paths: {}"));
    assert!(!assembled.yaml.contains("/api/runs"));
    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    assert_eq!(
        sidecar["elements"].as_object().map(serde_json::Map::len),
        Some(0)
    );
}

#[test]
fn assemble_schema_with_dropped_properties_has_complete_evidence() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let declaration = cite_t43("src/server.rs", "pub struct RunSummary {");
    let input = SchemaTaskInput::new("RunSummary", SourceKind::LlmDraft, declaration.clone())
        .with_property_span("id", cite_t43("src/server.rs", "pub id: String,"));
    let task = build_schema_task(&input, &[]).expect("build llm schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let schema_batch = app.next(Some(TaskKind::Schema), 10).expect("claim schema");

    let mut bad_seed = cite_t43("src/server.rs", "    pub seed: u64,");
    bad_seed.snippet = "not the real field line".to_owned();
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: declaration,
        description: Some("Summary metadata for a simulation run.".to_owned()),
        properties: BTreeMap::from([
            (
                "id".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::String,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: cite_t43("src/server.rs", "pub id: String,"),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
            (
                "seed".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: true,
                    citation: bad_seed,
                    description: Some("Dropped child description.".to_owned()),
                    properties: BTreeMap::new(),
                    items: None,
                },
            ),
        ]),
    };
    let result = app
        .submit_fragment(&schema_batch.claim_id, &DraftFragment::Schema(schema))
        .expect("submit schema with dropped property");
    assert_eq!(result.proposed, 5);
    assert_eq!(result.kept, 3);
    assert_eq!(result.dropped, 2);
    assert_conservation(&result);

    let assembled = app.assemble(false).expect("assemble pruned schema");
    assert_eq!(assembled.schemas, 1);
    assert!(assembled.yaml.contains("RunSummary:"));
    assert!(assembled.yaml.contains("id:"));
    assert!(!assembled.yaml.contains("seed:"));
    assert!(!assembled.yaml.contains("Dropped child description."));

    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    let elements = sidecar["elements"].as_object().expect("elements object");
    let keys: Vec<&str> = elements.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "/components/schemas/RunSummary",
            "/components/schemas/RunSummary/description",
            "/components/schemas/RunSummary/properties/id",
        ]
    );
    assert_eq!(
        elements["/components/schemas/RunSummary"]["evidence"],
        "cited"
    );
    assert_eq!(
        elements["/components/schemas/RunSummary/description"]["evidence"],
        "inferred"
    );
    assert_eq!(
        elements["/components/schemas/RunSummary/properties/id"]["evidence"],
        "cited"
    );
    assert_eq!(assembled.counts.evidence_elements, 3);
}

#[test]
fn assemble_rejects_malformed_stored_fragment_and_evidence_json() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    let fragment = DraftFragment::Schema(t43_schema_fragment());
    let mut bad_fragment =
        verified_fragment_from_draft(&fragment, "{}", 0, "2026-01-01T00:00:00Z").expect("row");
    bad_fragment.fragment_json = "{not json".to_owned();
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&bad_fragment)
        .expect("upsert bad fragment");
    let err = app.assemble(false).expect_err("malformed fragment_json");
    assert!(matches!(
        err,
        AppError::InvalidStoredFragment { ref reason, .. }
            if reason.contains("fragment_json")
    ));

    let bad_evidence =
        verified_fragment_from_draft(&fragment, "{not json", 0, "2026-01-01T00:00:00Z")
            .expect("row");
    app.store_mut()
        .expect("store")
        .upsert_verified_fragment(&bad_evidence)
        .expect("upsert bad evidence");
    let err = app.assemble(false).expect_err("malformed evidence_json");
    assert!(matches!(
        err,
        AppError::InvalidStoredFragment { ref reason, .. }
            if reason.contains("evidence_json")
    ));
    assert!(!repo.join(OPENAPI_FILENAME).exists());
    assert!(!repo.join(EVIDENCE_FILENAME).exists());
}

#[test]
fn assemble_validates_stored_row_metadata_against_fragment_and_evidence() {
    type Mutation = (
        &'static str,
        Box<dyn Fn(&mut VerifiedFragment, &mut FragmentEvidence)>,
    );
    let cases: Vec<Mutation> = vec![
        (
            "row kind",
            Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                row.kind = "route".to_owned();
            }),
        ),
        (
            "row task_id",
            Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                row.task_id = "schema:Other".to_owned();
            }),
        ),
        (
            "row target_key",
            Box::new(|row: &mut VerifiedFragment, _: &mut FragmentEvidence| {
                row.target_key = "Other".to_owned();
            }),
        ),
        (
            "evidence task_id",
            Box::new(
                |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                    evidence.task_id = "schema:Other".to_owned();
                },
            ),
        ),
        (
            "evidence kind",
            Box::new(
                |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                    evidence.kind = "route".to_owned();
                },
            ),
        ),
        (
            "evidence target_key",
            Box::new(
                |_: &mut VerifiedFragment, evidence: &mut FragmentEvidence| {
                    evidence.target_key = "Other".to_owned();
                },
            ),
        ),
    ];
    for (needle, mutate) in cases {
        let (_dir, repo) = t43_axum_repo();
        let mut app = App::init(&repo).expect("init workspace");
        let fragment = DraftFragment::Schema(t43_schema_fragment());
        let mut evidence = FragmentEvidence {
            task_id: fragment.task_id().to_owned(),
            kind: fragment.kind().as_str().to_owned(),
            target_key: fragment.target_key(),
            kept: Vec::new(),
        };
        let mut row =
            verified_fragment_from_draft(&fragment, "{}", 0, "2026-01-01T00:00:00Z").expect("row");
        mutate(&mut row, &mut evidence);
        row.evidence_json = serde_json::to_string(&evidence).expect("evidence json");
        app.store_mut()
            .expect("store")
            .upsert_verified_fragment(&row)
            .expect("upsert mutated row");
        let err = app
            .assemble(false)
            .expect_err("mismatched stored metadata must be rejected");
        assert!(
            matches!(
                err,
                AppError::InvalidStoredFragment { ref reason, .. }
                    if reason.contains(needle)
            ),
            "expected InvalidStoredFragment mentioning {needle:?}, got {err:?}"
        );
    }
}

#[test]
fn assemble_rejects_conflicting_security_scheme() {
    const CONFLICT_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

pub fn build() -> Router {
    Router::new()
        .route("/api/a", get(get_a))
        .route("/api/b", get(get_b))
}

async fn get_a() -> Json<String> {
    Json("a".to_owned())
}

async fn get_b() -> Json<String> {
    Json("b".to_owned())
}

fn require_write_gate() -> bool {
    true
}
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", CONFLICT_SOURCE),
    ]);
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    assert_eq!(batch.tasks.len(), 2);

    let specs = [
        ("/api/a", "async fn get_a()", "Json(\"a\"", "bearer", None),
        (
            "/api/b",
            "async fn get_b()",
            "Json(\"b\"",
            "api_key",
            Some("X-API-Key"),
        ),
    ];
    for (path, handler_needle, response_needle, scheme, header_name) in specs {
        let mut responses = BTreeMap::new();
        responses.insert(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: cite_in_source(CONFLICT_SOURCE, "src/server.rs", response_needle),
                description: None,
                sse: None,
            },
        );
        let route = RouteFragment {
            task_id: format!("route:GET {path}"),
            method: Method::Get,
            operation_id: None,
            path: path.to_owned(),
            transport: Transport::Http,
            operation_citation: cite_in_source(
                CONFLICT_SOURCE,
                "src/server.rs",
                &format!(".route(\"{path}\""),
            ),
            handler_citation: cite_in_source(CONFLICT_SOURCE, "src/server.rs", handler_needle),
            summary: None,
            description: None,
            security: Some(SecurityDraft {
                scheme: scheme.to_owned(),
                name: "sharedAuth".to_owned(),
                header_name: header_name.map(str::to_owned),
                citation: cite_in_source(
                    CONFLICT_SOURCE,
                    "src/server.rs",
                    "fn require_write_gate()",
                ),
                location: None,
                cookie_name: None,
            }),
            security_alternatives: Vec::new(),
            parameters: Vec::new(),
            request_body: None,
            responses,
        };
        let result = app
            .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
            .expect("submit route");
        assert_eq!(result.dropped, 0);
        assert_eq!(result.kept, 3);
    }

    let err = app
        .assemble(false)
        .expect_err("conflicting scheme must fail");
    assert!(matches!(
        err,
        AppError::Emit(EmitError::ConflictingSecurityScheme { ref name })
            if name == "sharedAuth"
    ));
    assert!(!repo.join(OPENAPI_FILENAME).exists());
    assert!(!repo.join(EVIDENCE_FILENAME).exists());
}

#[test]
fn assemble_end_to_end_inline_route_emits_nested_fields_and_evidence() {
    let (_dir, repo) = t43_axum_repo();
    let mut app = App::init(&repo).expect("init workspace");
    app.discover(&[]).expect("discover");
    let route_batch = app.next(Some(TaskKind::Route), 10).expect("claim route");

    let request_body = RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: false,
        schema_ref: None,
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
                citation: cite_t43("src/server.rs", "    pub seed: u64,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
        citation: cite_t43("src/server.rs", "let ok = true;"),
        description: None,
    };
    let response = ResponseDraft {
        items: None,
        content_type: Some("application/json".to_owned()),
        schema_ref: None,
        properties: BTreeMap::from([
            (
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
            ),
            (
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
            ),
        ]),
        headers: BTreeMap::new(),
        citation: cite_t43("src/server.rs", "Json(summary)"),
        description: None,
        sse: None,
    };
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
        request_body: Some(request_body),
        responses: BTreeMap::from([("200".to_owned(), response)]),
    };
    let result = app
        .submit_fragment(
            &route_batch.claim_id,
            &DraftFragment::Route(Box::new(route)),
        )
        .expect("submit inline route");
    assert_eq!(result.dropped, 0);
    assert_conservation(&result);
    assert_eq!(result.kept, 7);

    let assembled = app.assemble(false).expect("assemble inline route");
    assert_eq!(assembled.paths, 1);
    assert_eq!(assembled.routes, 1);
    assert_eq!(assembled.schemas, 0);
    assert!(assembled.yaml.contains("\"/api/runs\":"));
    assert!(assembled.yaml.contains("requestBody:"));
    assert!(assembled.yaml.contains("seed:"));
    assert!(assembled.yaml.contains("ok:"));
    assert!(assembled.yaml.contains("tags:"));
    assert!(assembled.yaml.contains("items:"));

    let sidecar: serde_json::Value =
        serde_json::from_str(&assembled.evidence_json).expect("sidecar json");
    let elements = sidecar["elements"].as_object().expect("elements object");
    let base = "/paths/GET ~1api~1runs";
    let expected = [
        format!("{base}/requestBody"),
        format!("{base}/requestBody/properties/seed"),
        format!("{base}/responses/200"),
        format!("{base}/responses/200/properties/ok"),
        format!("{base}/responses/200/properties/tags"),
        format!("{base}/responses/200/properties/tags/items"),
    ];
    for pointer in &expected {
        let entry = elements
            .get(pointer.as_str())
            .unwrap_or_else(|| panic!("missing evidence for {pointer}"));
        assert_eq!(entry["citation"]["file"], "src/server.rs");
    }
    for kept in &result.kept_elements {
        assert!(
            elements.contains_key(kept.pointer.as_str()),
            "kept pointer {} missing from sidecar",
            kept.pointer
        );
    }
}

#[test]
fn dual_auth_pruning_collapses_surviving_alternative_and_unmaps_pointer() {
    use crate::app::assemble_plan::RouteParameterRemap;
    use crate::app::prune::prune_fragment_to_kept;
    use std::collections::BTreeSet;

    let cite = cite_in_source("fn ok() {}", "src/auth.rs", "fn ok()");
    let s0 = SecurityDraft {
        scheme: "api_key".to_owned(),
        name: "sessionCookie".to_owned(),
        location: Some(crate::core::fragment::ApiKeyLocation::Cookie),
        header_name: None,
        cookie_name: Some("identity_session".to_owned()),
        citation: cite.clone(),
    };
    let s1 = SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "bearerAuth".to_owned(),
        location: None,
        header_name: None,
        cookie_name: None,
        citation: cite.clone(),
    };
    let route = RouteFragment {
        task_id: "route:GET /me".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/me".to_owned(),
        transport: Transport::Http,
        operation_citation: cite.clone(),
        handler_citation: cite.clone(),
        summary: None,
        description: None,
        security: None,
        security_alternatives: vec![s0.clone(), s1.clone()],
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: None,
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: cite,
                description: None,
                sse: None,
            },
        )]),
    };
    let base = route_fragment_pointer(&route);
    let fragment = DraftFragment::Route(Box::new(route.clone()));

    // Case 1: security/0 dropped, security/1 survives -> collapses to /security.
    let kept_only_second: BTreeSet<String> = [
        base.clone(),
        append_token(&append_token(&base, "responses"), "200"),
        append_token(&append_token(&base, "security"), "1"),
    ]
    .into_iter()
    .collect();
    let remap = RouteParameterRemap::from_kept(&route, &kept_only_second);
    let sec1 = append_token(&append_token(&base, "security"), "1");
    let sec = append_token(&base, "security");
    assert_eq!(remap.remap_pointer(&base, &sec1), sec);
    assert_eq!(remap.unmap_pointer(&base, &sec), sec1);

    let kept_remapped: BTreeSet<String> = kept_only_second
        .iter()
        .map(|ptr| remap.remap_pointer(&base, ptr))
        .collect();
    let Some(DraftFragment::Route(pruned)) =
        prune_fragment_to_kept(&fragment, &kept_remapped, &remap)
    else {
        panic!("expected surviving route");
    };
    assert_eq!(pruned.security, Some(s1.clone()));
    assert!(pruned.security_alternatives.is_empty());

    // Case 2: both survive -> stay in security_alternatives with indexed pointers.
    let kept_both: BTreeSet<String> = [
        base.clone(),
        append_token(&append_token(&base, "responses"), "200"),
        append_token(&append_token(&base, "security"), "0"),
        append_token(&append_token(&base, "security"), "1"),
    ]
    .into_iter()
    .collect();
    let remap_both = RouteParameterRemap::from_kept(&route, &kept_both);
    let sec0 = append_token(&append_token(&base, "security"), "0");
    assert_eq!(remap_both.remap_pointer(&base, &sec0), sec0);
    assert_eq!(remap_both.remap_pointer(&base, &sec1), sec1);
    assert_eq!(remap_both.unmap_pointer(&base, &sec1), sec1);
    let Some(DraftFragment::Route(pruned_both)) =
        prune_fragment_to_kept(&fragment, &kept_both, &remap_both)
    else {
        panic!("expected surviving route");
    };
    assert_eq!(pruned_both.security, None);
    assert_eq!(pruned_both.security_alternatives, vec![s0, s1]);

    // Case 3: neither survives -> both cleared.
    let kept_none: BTreeSet<String> = [
        base.clone(),
        append_token(&append_token(&base, "responses"), "200"),
    ]
    .into_iter()
    .collect();
    let remap_none = RouteParameterRemap::from_kept(&route, &kept_none);
    let Some(DraftFragment::Route(pruned_none)) =
        prune_fragment_to_kept(&fragment, &kept_none, &remap_none)
    else {
        panic!("expected surviving route");
    };
    assert_eq!(pruned_none.security, None);
    assert!(pruned_none.security_alternatives.is_empty());
}
