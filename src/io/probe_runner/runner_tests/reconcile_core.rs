use super::*;

pub(super) fn t53_citation(file: &str, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: snippet.to_owned(),
    }
}
pub(super) fn t53_property(
    schema_type: SchemaType,
    required: bool,
    file: &str,
    snippet: &str,
) -> PropertyDraft {
    PropertyDraft {
        constraints: crate::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type,
        format: None,
        schema_ref: None,
        required,
        citation: t53_citation(file, snippet),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}
pub(super) fn t53_schema() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert(
        "id".to_owned(),
        t53_property(
            SchemaType::String,
            true,
            "sim/src/domain.rs",
            "pub id: String,",
        ),
    );
    properties.insert(
        "seed".to_owned(),
        t53_property(
            SchemaType::Integer,
            true,
            "sim/src/domain.rs",
            "pub seed: u64,",
        ),
    );
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: crate::core::fragment::SourceKind::DeterministicStatic,
        citation: t53_citation("sim/src/domain.rs", "pub struct RunSummary {"),
        description: None,
        properties,
    }
}
pub(super) fn t53_route(
    security: Option<crate::core::fragment::SecurityDraft>,
    transport: Transport,
) -> RouteFragment {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: t53_citation("sim/src/server.rs", "Json(summary)"),
            description: None,
            sse: None,
        },
    );
    RouteFragment {
        task_id: "route:GET /api/runs/{id}".to_owned(),
        method: crate::core::discovery::Method::Get,
        operation_id: None,
        path: "/api/runs/{id}".to_owned(),
        transport,
        operation_citation: t53_citation("sim/src/server.rs", ".route(\"/api/runs/{id}\""),
        handler_citation: t53_citation("sim/src/server.rs", "async fn get_run("),
        summary: None,
        description: None,
        security,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    }
}
pub(super) fn t53_step(
    name: &str,
    path_template: &str,
    status: u16,
    matched: bool,
    response: Option<serde_json::Value>,
) -> StepOutcome {
    let response_content_type = response.as_ref().map(|_| "application/json".to_owned());
    StepOutcome {
        name: name.to_owned(),
        method: Method::Get,
        path_template: path_template.to_owned(),
        path_resolved: None,
        status: Some(status),
        status_matched: matched,
        expected_status: vec![200],
        unauthenticated_status: None,
        saved_variables: BTreeMap::new(),
        response_json: response,
        response_content_type,
        error: None,
        negative: None,
    }
}
#[test]
fn only_an_expected_success_of_the_contract_is_captured() {
    let mut route = t53_route(None, Transport::Http);
    let any = route.responses["200"].clone();
    route.responses.insert("default".to_owned(), any);
    let body = serde_json::json!({"id": 1});
    let step = |status, matched| {
        t53_step(
            "get",
            "/api/runs/{{id}}",
            status,
            matched,
            Some(body.clone()),
        )
    };
    let found = |step: &StepOutcome| capturable(&route, step).map(|(pointer, _)| pointer);
    let responses = "/paths/GET ~1api~1runs~1{id}/responses";
    assert_eq!(found(&step(200, true)), Some(format!("{responses}/200")));
    assert_eq!(
        found(&step(201, true)),
        Some(format!("{responses}/default"))
    );
    for (status, matched) in [(200, false), (404, true), (302, true), (500, true)] {
        assert_eq!(found(&step(status, matched)), None, "{status}");
    }
    let mut html = step(200, true);
    html.response_content_type = Some("text/html".to_owned());
    assert_eq!(found(&html), None);
    let socket = t53_route(None, Transport::Sse);
    assert!(capturable(&socket, &step(200, true)).is_none());
}
pub(super) fn t53_run(steps: Vec<StepOutcome>) -> ProbeRunResult {
    ProbeRunResult {
        base_url: "http://127.0.0.1:8080".to_owned(),
        auth_configured: false,
        steps,
    }
}
pub(super) fn t53_target<'a>(
    route: &'a RouteFragment,
    schema: &'a SchemaFragment,
) -> ProbeTarget<'a> {
    ProbeTarget {
        step_name: "get-run",
        route_task_id: "route:GET /api/runs/{id}",
        route,
        schemas: BTreeMap::from([("RunSummary".to_owned(), schema)]),
    }
}
#[test]
fn reconcile_confirms_fields_through_ref_schema_preserving_citations() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let response = serde_json::json!({ "id": "run", "seed": 7 });
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(response),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );

    assert_eq!(result.skipped, 0);
    assert_eq!(result.mismatched, 0);
    assert_eq!(result.confirmed, 3, "{result:?}");
    assert_eq!(result.requeues.len(), 0);

    // Status element upgrades on the route task with the draft citation.
    let status_update = result
        .updates
        .iter()
        .find(|update| update.element_kind == "statusCode")
        .expect("status update");
    assert_eq!(
        status_update.pointer,
        "/paths/GET ~1api~1runs~1{id}/responses/200"
    );
    assert_eq!(status_update.task_id, "route:GET /api/runs/{id}");
    assert_eq!(status_update.element_kind, "statusCode");
    assert_eq!(status_update.evidence, "observed:1");
    assert_eq!(
        status_update.citation,
        Some(route.responses["200"].citation.clone())
    );

    // $ref traversal: shared schema properties upgrade on the schema task
    // with their own citations preserved.
    let id_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/id"))
        .expect("id update");
    assert_eq!(id_update.task_id, "schema:RunSummary");
    // Shared-schema properties observed in a response body report
    // `responseField` (they were seen in a response, not a request).
    assert_eq!(id_update.element_kind, "responseField");
    assert_eq!(id_update.evidence, "observed:1");
    assert_eq!(
        id_update.citation,
        Some(t53_citation("sim/src/domain.rs", "pub id: String,"))
    );
    let seed_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/seed"))
        .expect("seed update");
    assert_eq!(seed_update.element_kind, "responseField");
    assert_eq!(seed_update.evidence, "observed:1");
}
#[test]
fn reconcile_increments_existing_observed_counts() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    )]);
    let mut existing = ExistingEvidence::new();
    existing.insert(
        "/components/schemas/RunSummary/properties/id".to_owned(),
        Evidence::Observed(2),
    );
    let result = reconcile_run(&run, &[t53_target(&route, &schema)], &existing);
    let id_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/id"))
        .expect("id update");
    assert_eq!(id_update.evidence, "observed:3");
}
#[test]
fn reconcile_type_mismatch_missing_required_and_undocumented_fields() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    // `seed` has the wrong type; `id` (required) is missing; `extra` and
    // `token` are undocumented.
    let response = serde_json::json!({
        "seed": "seven",
        "extra": true,
        "token": "super-secret",
    });
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(response.clone()),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );

    assert_eq!(result.mismatched, 4, "{:?}", result.requeues);
    assert_eq!(result.requeues.len(), 4);
    // Every field-level requeue carries the live status and a sanitized
    // response excerpt (blueprint section 9).
    let sanitized = sanitize_response_json(&response);
    for requeue in &result.requeues {
        assert_eq!(requeue.http_status, Some(200), "{requeue:?}");
        assert_eq!(
            requeue.response_json.as_ref(),
            Some(&sanitized),
            "{requeue:?}"
        );
        assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
        assert_eq!(requeue.task_id, "schema:RunSummary");
        assert_eq!(requeue.target_key, "RunSummary");
    }

    let mismatch = result
        .requeues
        .iter()
        .find(|requeue| {
            requeue
                .pointer
                .as_deref()
                .unwrap()
                .ends_with("/properties/seed")
        })
        .expect("seed mismatch");
    assert_eq!(mismatch.verdict, "typeMismatch");
    assert_eq!(mismatch.expected.as_deref(), Some("int"));
    assert_eq!(mismatch.observed.as_deref(), Some("string"));

    let missing = result
        .requeues
        .iter()
        .find(|requeue| {
            requeue
                .pointer
                .as_deref()
                .unwrap()
                .ends_with("/properties/id")
        })
        .expect("id missing");
    assert_eq!(missing.verdict, "missingRequired");
    assert!(missing.observed.is_none());

    let extra = result
        .requeues
        .iter()
        .find(|requeue| {
            requeue
                .pointer
                .as_deref()
                .unwrap()
                .ends_with("/properties/extra")
        })
        .expect("extra undocumented");
    assert_eq!(extra.verdict, "undocumentedField");
    assert_eq!(extra.observed.as_deref(), Some("bool"));

    let token = result
        .requeues
        .iter()
        .find(|requeue| {
            requeue
                .pointer
                .as_deref()
                .unwrap()
                .ends_with("/properties/token")
        })
        .expect("token undocumented");
    assert_eq!(token.verdict, "undocumentedField");
    assert_eq!(
        token.response_json.as_ref().unwrap()["token"],
        serde_json::json!("[redacted]")
    );

    // Only the status element was confirmed; no field upgrades.
    assert_eq!(result.confirmed, 1);
    assert!(
        result
            .updates
            .iter()
            .all(|update| update.element_kind == "statusCode")
    );
}
#[test]
fn reconcile_json_number_tags_do_not_coerce() {
    let mut schema = t53_schema();
    schema.properties.insert(
        "ratio".to_owned(),
        t53_property(
            SchemaType::Number,
            false,
            "sim/src/domain.rs",
            "pub ratio: f64,",
        ),
    );
    let route = t53_route(None, Transport::Http);
    // A JSON integer observed for a drafted `number` field is a mismatch:
    // the probe model keeps `int` and `number` distinct.
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7, "ratio": 3 })),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    let ratio = result
        .requeues
        .iter()
        .find(|requeue| {
            requeue
                .pointer
                .as_deref()
                .unwrap()
                .ends_with("/properties/ratio")
        })
        .expect("ratio mismatch");
    assert_eq!(ratio.verdict, "typeMismatch");
    assert_eq!(ratio.expected.as_deref(), Some("number"));
    assert_eq!(ratio.observed.as_deref(), Some("int"));
}
#[test]
fn reconcile_unexpected_status_requeues_operation_only() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        500,
        false,
        Some(serde_json::json!({ "error": "boom", "token": "super-secret" })),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );

    assert_eq!(result.mismatched, 1);
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.requeues.len(), 1);
    let requeue = &result.requeues[0];
    assert_eq!(requeue.verdict, "unexpectedStatus");
    assert_eq!(
        requeue.pointer.as_deref(),
        Some("/paths/GET ~1api~1runs~1{id}")
    );
    assert_eq!(requeue.element_kind.as_deref(), Some("operation"));
    assert_eq!(requeue.http_status, Some(500));
    // Response JSON is sanitized even on status mismatches.
    let response = requeue.response_json.as_ref().expect("response");
    assert_eq!(response["token"], serde_json::json!("[redacted]"));
    assert_eq!(response["error"], serde_json::json!("boom"));
}
#[test]
fn reconcile_non_json_routes_confirm_status_and_content_type_only() {
    let schema = t53_schema();
    // SSE transport with drafted and observed event-stream media types:
    // parameter differences are ignored and only the status is confirmed.
    let mut sse_route = t53_route(None, Transport::Sse);
    sse_route.responses.get_mut("200").unwrap().content_type = Some("text/event-stream".to_owned());
    let mut sse_step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}/replay/stream",
        200,
        true,
        None,
    );
    sse_step.response_content_type = Some("Text/Event-Stream; charset=utf-8".to_owned());
    let sse_run = t53_run(vec![sse_step]);
    let result = reconcile_run(
        &sse_run,
        &[t53_target(&sse_route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.confirmed, 1);
    assert_eq!(result.mismatched, 0);
    assert!(
        result
            .updates
            .iter()
            .all(|update| update.element_kind == "statusCode")
    );

    // Binary media type on an HTTP route drafted as image/jpeg: compatible
    // (parameters ignored), so only the status is confirmed.
    let mut binary_route = t53_route(None, Transport::Http);
    binary_route.responses.get_mut("200").unwrap().content_type = Some("image/jpeg".to_owned());
    let mut binary_step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::Value::Null),
    );
    binary_step.response_content_type = Some("image/jpeg; charset=binary".to_owned());
    binary_step.response_json = None;
    let binary_run = t53_run(vec![binary_step]);
    let result = reconcile_run(
        &binary_run,
        &[t53_target(&binary_route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.confirmed, 1);
    assert_eq!(result.mismatched, 0);
    assert_eq!(result.updates.len(), 1);
}
#[test]
fn reconcile_content_type_mismatch_requeues_status_without_update() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);

    // Drafted application/json but observed non-JSON: must requeue, not
    // silently confirm the status.
    let mut html_step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
    html_step.response_content_type = Some("text/html; charset=utf-8".to_owned());
    let result = reconcile_run(
        &t53_run(vec![html_step]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.mismatched, 1);
    assert!(result.updates.is_empty(), "{:?}", result.updates);
    assert_eq!(result.requeues.len(), 1);
    let requeue = &result.requeues[0];
    assert_eq!(
        requeue.pointer.as_deref(),
        Some("/paths/GET ~1api~1runs~1{id}/responses/200")
    );
    assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
    assert_eq!(requeue.verdict, "typeMismatch");
    assert_eq!(requeue.expected.as_deref(), Some("application/json"));
    assert_eq!(
        requeue.observed.as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(requeue.http_status, Some(200));

    // Non-JSON route whose drafted and observed media types disagree.
    let mut sse_route = t53_route(None, Transport::Sse);
    sse_route.responses.get_mut("200").unwrap().content_type = Some("text/event-stream".to_owned());
    let mut sse_step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
    sse_step.response_content_type = Some("text/plain".to_owned());
    let result = reconcile_run(
        &t53_run(vec![sse_step]),
        &[t53_target(&sse_route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.mismatched, 1);
    assert!(result.updates.is_empty());
    assert_eq!(result.requeues[0].verdict, "typeMismatch");
    assert_eq!(
        result.requeues[0].expected.as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(result.requeues[0].observed.as_deref(), Some("text/plain"));

    // Media types normalize (case, parameters) before comparison.
    let mut combined = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    combined.response_content_type = Some("Application/JSON; charset=UTF-8".to_owned());
    let result = reconcile_run(
        &t53_run(vec![combined]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    assert_eq!(result.confirmed, 3);
}
#[test]
fn reconcile_invalid_json_body_requeues_with_no_response_json() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let mut step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
    step.response_content_type = Some("application/json".to_owned());
    let result = reconcile_run(
        &t53_run(vec![step]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    // The unparseable/empty JSON body is requeued and the same status
    // pointer is NOT also confirmed/upgraded.
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.mismatched, 1);
    assert!(result.updates.is_empty(), "{:?}", result.updates);
    let requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.observed.as_deref() == Some("invalid-json"))
        .expect("invalid-json requeue");
    assert_eq!(requeue.verdict, "typeMismatch");
    assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
    assert!(requeue.response_json.is_none());
    assert_eq!(requeue.http_status, Some(200));
    assert_eq!(
        requeue.pointer.as_deref(),
        Some("/paths/GET ~1api~1runs~1{id}/responses/200")
    );
}
#[test]
fn reconcile_json_body_without_expected_body_confirms_status() {
    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    let response = route.responses.get_mut("200").expect("response");
    response.schema_ref = None;
    response.properties.clear();
    let step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
    let result = reconcile_run(
        &t53_run(vec![step]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0);
    assert_eq!(result.confirmed, 1);
    assert_eq!(result.updates.len(), 1);
    assert_eq!(result.updates[0].element_kind, "statusCode");
}
#[test]
fn reconcile_body_level_status_pointer_requeues_use_status_code_kind() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let status_pointer = "/paths/GET ~1api~1runs~1{id}/responses/200";

    // Non-object JSON body.
    let non_object_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!(["not", "an", "object"])),
    )]);
    let result = reconcile_run(
        &non_object_run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 1);
    // Body-level requeues must not also confirm/upgrade the same status
    // pointer.
    assert_eq!(result.confirmed, 0);
    assert!(result.updates.is_empty(), "{:?}", result.updates);
    let requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.pointer.as_deref() == Some(status_pointer))
        .expect("non-object requeue");
    assert_eq!(requeue.verdict, "typeMismatch");
    assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
    assert_eq!(requeue.observed.as_deref(), Some("array"));

    // Dangling `$ref` at probe time.
    let mut dangling_route = t53_route(None, Transport::Http);
    dangling_route.responses.get_mut("200").unwrap().schema_ref = Some("Missing".to_owned());
    let dangling_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run" })),
    )]);
    let result = reconcile_run(
        &dangling_run,
        &[t53_target(&dangling_route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 1);
    assert_eq!(result.confirmed, 0);
    assert!(result.updates.is_empty(), "{:?}", result.updates);
    let requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.pointer.as_deref() == Some(status_pointer))
        .expect("dangling ref requeue");
    assert_eq!(requeue.verdict, "undocumentedField");
    assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
    assert_eq!(requeue.expected.as_deref(), Some("Missing"));
}
#[test]
fn reconcile_missing_draft_response_requeues_status_without_phantom_update() {
    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    route.responses.clear();
    let response = serde_json::json!({ "id": "run", "seed": 7, "token": "super-secret" });
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(response),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    // No phantom `/responses/200` EvidenceUpdate.
    assert!(result.updates.is_empty(), "{:?}", result.updates);
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.mismatched, 1);
    assert_eq!(result.requeues.len(), 1);
    let requeue = &result.requeues[0];
    assert_eq!(
        requeue.pointer.as_deref(),
        Some("/paths/GET ~1api~1runs~1{id}/responses/200")
    );
    assert_eq!(requeue.element_kind.as_deref(), Some("statusCode"));
    assert_eq!(requeue.verdict, "undocumentedField");
    assert!(requeue.expected.is_none());
    assert_eq!(requeue.observed.as_deref(), Some("200"));
    assert_eq!(requeue.http_status, Some(200));
    assert_eq!(
        requeue.response_json.as_ref().unwrap()["token"],
        serde_json::json!("[redacted]")
    );
}
#[test]
fn reconcile_range_and_default_drafts_upgrade_the_matched_pointer() {
    let schema = t53_schema();
    let body = serde_json::json!({ "id": "run", "seed": 7 });

    for (key, expected_pointer) in [
        ("2XX", "/paths/GET ~1api~1runs~1{id}/responses/2XX"),
        ("default", "/paths/GET ~1api~1runs~1{id}/responses/default"),
    ] {
        let mut route = t53_route(None, Transport::Http);
        let draft = route.responses.remove("200").expect("draft");
        route.responses.insert(key.to_owned(), draft);
        let run = t53_run(vec![t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(body.clone()),
        )]);
        let result = reconcile_run(
            &run,
            &[t53_target(&route, &schema)],
            &ExistingEvidence::new(),
        );
        assert_eq!(result.mismatched, 0, "{key}: {:?}", result.requeues);
        let status_update = result
            .updates
            .iter()
            .find(|update| update.element_kind == "statusCode")
            .expect("status update");
        assert_eq!(status_update.pointer, expected_pointer);
        assert!(
            !result
                .updates
                .iter()
                .any(|update| update.pointer.ends_with("/responses/200")),
            "{key}: phantom concrete-status pointer"
        );
        assert!(
            result
                .updates
                .iter()
                .any(|update| update.pointer.ends_with("/properties/id"))
        );
    }
}
#[test]
fn reconcile_duplicate_confirmations_accumulate_into_one_update() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let response = serde_json::json!({ "id": "run", "seed": 7 });
    let run = t53_run(vec![
        t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response.clone()),
        ),
        t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(response.clone()),
        ),
    ]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.confirmed, 6);
    assert_eq!(result.mismatched, 0);
    assert_eq!(result.updates.len(), 3, "{:?}", result.updates);
    for update in &result.updates {
        assert_eq!(update.evidence, "observed:2", "{update:?}");
    }

    // Existing observed:1 plus two confirmations -> observed:3, with the
    // same single update per pointer.
    let mut existing = ExistingEvidence::new();
    existing.insert(
        "/components/schemas/RunSummary/properties/id".to_owned(),
        Evidence::Observed(1),
    );
    let result = reconcile_run(&run, &[t53_target(&route, &schema)], &existing);
    assert_eq!(result.updates.len(), 3, "{:?}", result.updates);
    let id_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/id"))
        .expect("id update");
    assert_eq!(id_update.evidence, "observed:3");
    let status_update = result
        .updates
        .iter()
        .find(|update| update.element_kind == "statusCode")
        .expect("status update");
    assert_eq!(status_update.evidence, "observed:2");
}
