use super::reconcile_core::{
    t53_citation, t53_property, t53_route, t53_run, t53_schema, t53_step, t53_target,
};
use super::*;

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
#[test]
fn reconcile_a_list_response() {
    let schema = t53_schema();
    let reconcile = |items: PropertyDraft, body: serde_json::Value| {
        let mut route = t53_route(None, Transport::Http);
        let response = route.responses.get_mut("200").expect("response");
        response.schema_ref = None;
        response.items = Some(Box::new(items));
        let step = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, Some(body));
        let targets = [t53_target(&route, &schema)];
        let result = reconcile_run(&t53_run(vec![step]), &targets, &ExistingEvidence::new());
        let confirmed: Vec<String> = result
            .updates
            .iter()
            .map(|update| update.pointer.clone())
            .collect();
        let requeued: Vec<_> = result
            .requeues
            .iter()
            .map(|requeue| {
                (
                    requeue.pointer.clone().expect("pointer"),
                    requeue.expected.clone(),
                    requeue.observed.clone(),
                )
            })
            .collect();
        (confirmed, requeued)
    };
    let item = |schema_type| t53_property(schema_type, true, "sim/src/server.rs", "Json(runs)");
    let shared = |name: &str| PropertyDraft {
        schema_ref: Some(name.to_owned()),
        ..item(SchemaType::Object)
    };
    let status = "/paths/GET ~1api~1runs~1{id}/responses/200".to_owned();
    let entries = format!("{status}/items");
    let text = |value: &str| Some(value.to_owned());

    // The entries of a shared schema are read as that schema.
    let run = serde_json::json!([{"id": "run", "seed": 7}]);
    let (confirmed, requeued) = reconcile(shared("RunSummary"), run);
    assert_eq!(
        confirmed,
        [
            "/components/schemas/RunSummary/properties/id",
            "/components/schemas/RunSummary/properties/seed",
            &status,
            &entries,
        ]
    );
    assert_eq!(requeued, []);
    let (confirmed, requeued) = reconcile(
        shared("RunSummary"),
        serde_json::json!([{"id": 1, "seed": 7}]),
    );
    assert_eq!(confirmed.len(), 3, "{confirmed:?}");
    assert_eq!(requeued.len(), 1, "{requeued:?}");
    assert!(requeued[0].0.ends_with("/RunSummary/properties/id"));

    // Inline entries are read under the response.
    let mut inline = item(SchemaType::Object);
    inline
        .properties
        .insert("id".to_owned(), item(SchemaType::String));
    let (confirmed, requeued) = reconcile(inline, serde_json::json!([{"id": "run"}]));
    assert_eq!(
        confirmed,
        [
            status.clone(),
            entries.clone(),
            format!("{entries}/properties/id")
        ]
    );
    assert_eq!(requeued, []);

    // An empty list says nothing about its entries.
    let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!([]));
    assert_eq!(confirmed, [status.as_str()]);
    assert_eq!(requeued, []);

    // Not a list, an entry of another type, and an unknown schema.
    let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!({"id": "a"}));
    assert_eq!(confirmed, [""; 0]);
    assert_eq!(requeued, [(status.clone(), text("array"), text("object"))]);
    let (confirmed, requeued) = reconcile(shared("RunSummary"), serde_json::json!(["a"]));
    assert_eq!(confirmed, [status.as_str()]);
    assert_eq!(requeued, [(entries, text("object"), text("string"))]);
    let (confirmed, requeued) = reconcile(shared("Missing"), serde_json::json!([{}]));
    assert_eq!(confirmed, [""; 0]);
    assert_eq!(requeued, [(status, text("Missing"), None)]);
}
#[test]
fn reconcile_array_items_confirm_and_type_mismatch() {
    let mut schema = t53_schema();
    let items_citation = t53_citation("sim/src/domain.rs", "// Vec<String> item");
    let mut items = t53_property(
        SchemaType::String,
        true,
        "sim/src/domain.rs",
        "// Vec<String> item",
    );
    items.citation = items_citation.clone();
    let mut tags = t53_property(
        SchemaType::Array,
        false,
        "sim/src/domain.rs",
        "pub tags: Vec<String>,",
    );
    tags.items = Some(Box::new(items));
    schema.properties.insert("tags".to_owned(), tags);
    let route = t53_route(None, Transport::Http);
    let items_pointer = "/components/schemas/RunSummary/properties/tags/items";

    // First element type matches: `/items` is confirmed with the items
    // citation and the `responseField` kind.
    let ok_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({
            "id": "run",
            "seed": 7,
            "tags": ["alpha"],
        })),
    )]);
    let result = reconcile_run(
        &ok_run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    let items_update = result
        .updates
        .iter()
        .find(|update| update.pointer == items_pointer)
        .expect("items update");
    assert_eq!(items_update.element_kind, "responseField");
    assert_eq!(items_update.task_id, "schema:RunSummary");
    assert_eq!(items_update.evidence, "observed:1");
    assert_eq!(items_update.citation, Some(items_citation.clone()));

    // Vec<String> observed as [1]: the property is an array, but `/items`
    // is an int where string was drafted -> typeMismatch requeue.
    let response = serde_json::json!({
        "id": "run",
        "seed": 7,
        "tags": [1],
    });
    let bad_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(response.clone()),
    )]);
    let result = reconcile_run(
        &bad_run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 1, "{:?}", result.requeues);
    assert!(
        !result
            .updates
            .iter()
            .any(|update| update.pointer == items_pointer)
    );
    let requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.pointer.as_deref() == Some(items_pointer))
        .expect("items mismatch");
    assert_eq!(requeue.verdict, "typeMismatch");
    assert_eq!(requeue.expected.as_deref(), Some("string"));
    assert_eq!(requeue.observed.as_deref(), Some("int"));
    assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
    assert_eq!(requeue.task_id, "schema:RunSummary");
    assert_eq!(requeue.target_key, "RunSummary");
    assert_eq!(requeue.http_status, Some(200));
    assert_eq!(
        requeue.response_json.as_ref(),
        Some(&sanitize_response_json(&response))
    );

    // Empty array: no element was observed, so `/items` is skipped
    // entirely (no confirm and no requeue). Previously this produced a
    // false `missingRequired` requeue; the optional array property itself
    // is still confirmed.
    let empty_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({
            "id": "run",
            "seed": 7,
            "tags": [],
        })),
    )]);
    let result = reconcile_run(
        &empty_run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    assert!(result.requeues.is_empty(), "{:?}", result.requeues);
    assert_eq!(result.confirmed, 4, "{result:?}");
    assert!(
        !result
            .updates
            .iter()
            .any(|update| update.pointer == items_pointer),
        "{:?}",
        result.updates
    );
    let tags_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/tags"))
        .expect("tags update");
    assert_eq!(tags_update.evidence, "observed:1");
}
#[test]
fn reconcile_absent_optional_array_confirms_property_and_skips_items() {
    let mut schema = t53_schema();
    let items = t53_property(
        SchemaType::String,
        true,
        "sim/src/domain.rs",
        "// Vec<String> item",
    );
    let mut tags = t53_property(
        SchemaType::Array,
        false,
        "sim/src/domain.rs",
        "pub tags: Vec<String>,",
    );
    tags.items = Some(Box::new(items));
    schema.properties.insert("tags".to_owned(), tags);
    let route = t53_route(None, Transport::Http);
    let items_pointer = "/components/schemas/RunSummary/properties/tags/items";
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    assert!(result.requeues.is_empty(), "{:?}", result.requeues);
    assert_eq!(result.confirmed, 4, "{result:?}");
    let tags_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/tags"))
        .expect("tags update");
    assert_eq!(tags_update.evidence, "observed:1");
    assert!(
        !result
            .updates
            .iter()
            .any(|update| update.pointer == items_pointer),
        "{:?}",
        result.updates
    );
}
#[test]
fn reconcile_requeue_helpers_map_to_payload_fields() {
    let sanitized = sanitize_response_json(&serde_json::json!({
        "ok": true,
        "token": "super-secret",
    }));
    let requeue = ProbeRequeue {
        task_id: "route:GET /api/runs/{id}".to_owned(),
        target_key: "GET /api/runs/{id}".to_owned(),
        pointer: Some("/paths/GET ~1api~1runs~1{id}/responses/200".to_owned()),
        element_kind: Some("statusCode".to_owned()),
        verdict: "typeMismatch".to_owned(),
        expected: Some("application/json".to_owned()),
        observed: Some("text/plain".to_owned()),
        http_status: Some(200),
        response_json: Some(sanitized),
    };
    assert_eq!(requeue.requeue_task_id(), "requeue:GET /api/runs/{id}");
    let raw = requeue
        .response_json_string()
        .expect("response json string");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
    assert_eq!(parsed["token"], serde_json::json!("[redacted]"));
    assert_eq!(parsed["ok"], serde_json::json!(true));

    let no_body = ProbeRequeue {
        response_json: None,
        ..requeue
    };
    assert_eq!(no_body.response_json_string(), None);
}
#[test]
fn reconcile_unauthenticated_security_checks() {
    let schema = t53_schema();
    let security = crate::core::fragment::SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "operatorPasscode".to_owned(),
        header_name: None,
        citation: t53_citation("sim/src/server.rs", "require_write_gate(&state, &headers)"),
        location: None,
        cookie_name: None,
    };
    let route = t53_route(Some(security), Transport::Http);

    // 401 confirms the guard: security upgrades to observed(1) with its
    // original citation preserved.
    let mut step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    step.unauthenticated_status = Some(401);
    let run = t53_run(vec![step]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    let security_update = result
        .updates
        .iter()
        .find(|update| update.element_kind == "security")
        .expect("security update");
    assert_eq!(
        security_update.pointer,
        "/paths/GET ~1api~1runs~1{id}/security"
    );
    assert_eq!(security_update.evidence, "observed:1");
    assert_eq!(
        security_update.citation,
        Some(t53_citation(
            "sim/src/server.rs",
            "require_write_gate(&state, &headers)"
        ))
    );

    // 200 without auth requeues the security element.
    let mut open_step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    open_step.unauthenticated_status = Some(200);
    let run = t53_run(vec![open_step]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    let security_requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.element_kind.as_deref() == Some("security"))
        .expect("security requeue");
    assert_eq!(security_requeue.verdict, "unexpectedStatus");
    assert_eq!(security_requeue.expected.as_deref(), Some("401,403"));
    assert_eq!(security_requeue.observed.as_deref(), Some("200"));
}
#[test]
fn reconcile_fallback_route_uses_x_static_fallback_pointers() {
    let schema = t53_schema();
    let security = crate::core::fragment::SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "operatorPasscode".to_owned(),
        header_name: None,
        citation: t53_citation("sim/src/server.rs", "require_write_gate(&state, &headers)"),
        location: None,
        cookie_name: None,
    };
    let mut route = t53_route(Some(security), Transport::StaticFallback);
    route.task_id = "route:GET /*".to_owned();
    route.path = "/*".to_owned();
    let target = ProbeTarget {
        step_name: "fallback",
        route_task_id: "route:GET /*",
        route: &route,
        schemas: BTreeMap::from([("RunSummary".to_owned(), &schema)]),
    };

    // Confirm status and security under /x-static-fallback, keeping the
    // route task identity and target key as GET /*.
    let mut step = t53_step(
        "fallback",
        "/*",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    step.unauthenticated_status = Some(401);
    let result = reconcile_run(
        &t53_run(vec![step]),
        std::slice::from_ref(&target),
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    let status_update = result
        .updates
        .iter()
        .find(|update| update.element_kind == "statusCode")
        .expect("status update");
    assert_eq!(status_update.pointer, "/x-static-fallback/responses/200");
    assert_eq!(status_update.task_id, "route:GET /*");
    let security_update = result
        .updates
        .iter()
        .find(|update| update.element_kind == "security")
        .expect("security update");
    assert_eq!(security_update.pointer, "/x-static-fallback/security");
    assert_eq!(security_update.task_id, "route:GET /*");
    assert!(
        result
            .updates
            .iter()
            .all(|update| !update.pointer.starts_with("/paths/"))
    );

    // Security and response mismatches requeue on the same canonical
    // fallback pointers.
    let mut mismatch_route = route.clone();
    mismatch_route
        .responses
        .get_mut("200")
        .unwrap()
        .content_type = Some("text/html".to_owned());
    let mismatch_target = ProbeTarget {
        step_name: "fallback",
        route_task_id: "route:GET /*",
        route: &mismatch_route,
        schemas: BTreeMap::from([("RunSummary".to_owned(), &schema)]),
    };
    let mut mismatch_step = t53_step(
        "fallback",
        "/*",
        200,
        true,
        Some(serde_json::json!({ "ok": true })),
    );
    mismatch_step.unauthenticated_status = Some(200);
    let result = reconcile_run(
        &t53_run(vec![mismatch_step]),
        &[mismatch_target],
        &ExistingEvidence::new(),
    );
    let security_requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.element_kind.as_deref() == Some("security"))
        .expect("security requeue");
    assert_eq!(
        security_requeue.pointer.as_deref(),
        Some("/x-static-fallback/security")
    );
    assert_eq!(security_requeue.task_id, "route:GET /*");
    assert_eq!(security_requeue.target_key, "GET /*");
    let status_requeue = result
        .requeues
        .iter()
        .find(|requeue| requeue.element_kind.as_deref() == Some("statusCode"))
        .expect("status requeue");
    assert_eq!(
        status_requeue.pointer.as_deref(),
        Some("/x-static-fallback/responses/200")
    );
    assert_eq!(status_requeue.verdict, "typeMismatch");

    // Unexpected status requeues the operation pointer itself.
    let result = reconcile_run(
        &t53_run(vec![t53_step("fallback", "/*", 500, false, None)]),
        std::slice::from_ref(&target),
        &ExistingEvidence::new(),
    );
    let requeue = &result.requeues[0];
    assert_eq!(requeue.pointer.as_deref(), Some("/x-static-fallback"));
    assert_eq!(requeue.task_id, "route:GET /*");
    assert_eq!(requeue.target_key, "GET /*");
    assert_eq!(requeue.verdict, "unexpectedStatus");
}
#[test]
fn reconcile_nested_objects_and_array_items() {
    let mut schema = t53_schema();
    let mut nested = BTreeMap::new();
    nested.insert(
        "lat".to_owned(),
        t53_property(
            SchemaType::Number,
            true,
            "sim/src/domain.rs",
            "pub lat: f64,",
        ),
    );
    let mut location = t53_property(
        SchemaType::Object,
        true,
        "sim/src/domain.rs",
        "pub location: Location,",
    );
    location.properties = nested;
    let mut tag = t53_property(
        SchemaType::Array,
        false,
        "sim/src/domain.rs",
        "pub tags: Vec<Tag>,",
    );
    let mut tag_items = t53_property(
        SchemaType::Object,
        true,
        "sim/src/domain.rs",
        "pub name: String,",
    );
    let mut tag_fields = BTreeMap::new();
    tag_fields.insert(
        "name".to_owned(),
        t53_property(
            SchemaType::String,
            true,
            "sim/src/domain.rs",
            "pub name: String,",
        ),
    );
    tag_items.properties = tag_fields;
    tag.items = Some(Box::new(tag_items));
    schema.properties.insert("location".to_owned(), location);
    schema.properties.insert("tags".to_owned(), tag);

    let route = t53_route(None, Transport::Http);
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({
            "id": "run",
            "seed": 7,
            "location": { "lat": 12.5 },
            "tags": [ { "name": "alpha" } ],
        })),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    let pointers: Vec<&str> = result
        .updates
        .iter()
        .map(|update| update.pointer.as_str())
        .collect();
    assert!(
        pointers.contains(&"/components/schemas/RunSummary/properties/location/properties/lat")
    );
    assert!(
        pointers.contains(&"/components/schemas/RunSummary/properties/tags/items/properties/name")
    );
    let items_update = result
        .updates
        .iter()
        .find(|update| update.pointer.ends_with("/properties/tags/items"))
        .expect("items update");
    assert_eq!(items_update.element_kind, "responseField");
    assert_eq!(items_update.evidence, "observed:1");
}
#[test]
fn reconcile_inline_properties_upgrade_route_fragments() {
    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    let response = route.responses.get_mut("200").expect("response");
    response.schema_ref = None;
    response.properties.insert(
        "message".to_owned(),
        t53_property(
            SchemaType::String,
            true,
            "sim/src/server.rs",
            "json!({\"message\":",
        ),
    );
    let run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "message": "ok" })),
    )]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    let inline = result
        .updates
        .iter()
        .find(|update| {
            update
                .pointer
                .ends_with("/responses/200/properties/message")
        })
        .expect("inline update");
    assert_eq!(inline.task_id, "route:GET /api/runs/{id}");
    assert_eq!(inline.element_kind, "responseField");
    assert_eq!(inline.evidence, "observed:1");
    assert_eq!(
        inline.citation,
        Some(t53_citation("sim/src/server.rs", "json!({\"message\":"))
    );

    // Inline field mismatches requeue against the route target key with
    // the live status and sanitized response.
    let mismatch_run = t53_run(vec![t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "message": 42 })),
    )]);
    let result = reconcile_run(
        &mismatch_run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 1);
    let requeue = &result.requeues[0];
    assert_eq!(requeue.element_kind.as_deref(), Some("responseField"));
    assert_eq!(requeue.task_id, "route:GET /api/runs/{id}");
    assert_eq!(requeue.target_key, "GET /api/runs/{id}");
    assert_eq!(requeue.http_status, Some(200));
    assert_eq!(
        requeue.response_json.as_ref(),
        Some(&sanitize_response_json(
            &serde_json::json!({ "message": 42 })
        ))
    );
}
#[test]
fn reconcile_skips_steps_without_targets_or_responses() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let mut errored = t53_step("get-run", "/api/runs/{{run_id}}", 200, true, None);
    errored.status = None;
    errored.error = Some(ProbeRunError::Timeout {
        step: "get-run".to_owned(),
    });
    let run = t53_run(vec![
        errored,
        t53_step("unknown-step", "/other", 200, true, None),
    ]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.skipped, 2);
    assert_eq!(result.confirmed, 0);
    assert_eq!(result.mismatched, 0);
}
#[test]
fn reconcile_updates_are_sorted_and_requeues_deduplicated() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let mismatch_response = serde_json::json!({ "seed": "seven", "extra": 1 });
    let run = t53_run(vec![
        t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(mismatch_response.clone()),
        ),
        t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(mismatch_response),
        ),
    ]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    // Two identical mismatch runs produce one deduplicated requeue per
    // (task, pointer, verdict).
    let mut sorted = result.updates.clone();
    sorted.sort_by(|a, b| a.pointer.cmp(&b.pointer));
    assert_eq!(result.updates, sorted);
    let unique: std::collections::BTreeSet<(String, Option<String>, String)> = result
        .requeues
        .iter()
        .map(|requeue| {
            (
                requeue.task_id.clone(),
                requeue.pointer.clone(),
                requeue.verdict.clone(),
            )
        })
        .collect();
    assert_eq!(unique.len(), result.requeues.len(), "{:?}", result.requeues);
}
#[test]
fn reconcile_requeue_dedupe_retains_first_witness_status_and_body() {
    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    route.responses.clear();
    let draft = t53_route(None, Transport::Http)
        .responses
        .remove("200")
        .expect("draft");
    route.responses.insert("default".to_owned(), draft);
    let first_body = serde_json::json!({ "seed": "seven", "extra": 1 });
    let second_body = serde_json::json!({ "seed": "eight", "extra": 2 });
    let mut second_step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        201,
        true,
        Some(second_body.clone()),
    );
    second_step.expected_status = vec![200, 201];
    let run = t53_run(vec![
        t53_step(
            "get-run",
            "/api/runs/{{run_id}}",
            200,
            true,
            Some(first_body.clone()),
        ),
        second_step,
    ]);
    let result = reconcile_run(
        &run,
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    // Deduplication keeps the first witness in place, including its
    // `http_status` and `response_json`; the differing second witness is
    // dropped.
    assert_eq!(result.requeues.len(), 3, "{:?}", result.requeues);
    let first_sanitized = sanitize_response_json(&first_body);
    for requeue in &result.requeues {
        assert_eq!(requeue.http_status, Some(200), "{requeue:?}");
        assert_eq!(
            requeue.response_json.as_ref(),
            Some(&first_sanitized),
            "{requeue:?}"
        );
        assert_ne!(
            requeue.response_json.as_ref(),
            Some(&sanitize_response_json(&second_body))
        );
    }
}
#[test]
fn reconcile_vendor_plus_json_media_type_is_treated_as_json() {
    assert!(is_json_media_type("application/vnd.api+json"));
    assert!(is_json_media_type(
        "Application/VND.API+JSON; charset=utf-8"
    ));
    assert!(media_types_compatible(
        "application/json",
        "application/vnd.api+json"
    ));
    assert!(media_types_compatible(
        "application/vnd.api+json",
        "application/json"
    ));
    assert!(!is_json_media_type("text/jsonp"));

    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    route.responses.get_mut("200").unwrap().content_type =
        Some("application/vnd.api+json".to_owned());
    let mut step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    step.response_content_type = Some("application/vnd.api+json; charset=utf-8".to_owned());
    let result = reconcile_run(
        &t53_run(vec![step]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    assert_eq!(result.confirmed, 3, "{result:?}");
    assert!(
        result
            .updates
            .iter()
            .any(|update| update.pointer.ends_with("/properties/id"))
    );
    assert!(
        result
            .updates
            .iter()
            .any(|update| update.pointer.ends_with("/properties/seed"))
    );
}
#[test]
fn reconcile_missing_draft_content_type_with_non_json_observed_confirms_status_only() {
    let schema = t53_schema();
    let mut route = t53_route(None, Transport::Http);
    route.responses.get_mut("200").unwrap().content_type = None;
    let mut step = t53_step(
        "get-run",
        "/api/runs/{{run_id}}",
        200,
        true,
        Some(serde_json::json!({ "id": "run", "seed": 7 })),
    );
    step.response_content_type = Some("text/html; charset=utf-8".to_owned());
    let result = reconcile_run(
        &t53_run(vec![step]),
        &[t53_target(&route, &schema)],
        &ExistingEvidence::new(),
    );
    // Observed non-JSON makes the route non-JSON; with the drafted media
    // type absent there is nothing to compare, so only the status is
    // confirmed and parsed JSON is ignored.
    assert_eq!(result.mismatched, 0, "{:?}", result.requeues);
    assert!(result.requeues.is_empty(), "{:?}", result.requeues);
    assert_eq!(result.confirmed, 1, "{result:?}");
    assert_eq!(result.updates.len(), 1, "{:?}", result.updates);
    let update = &result.updates[0];
    assert_eq!(update.pointer, "/paths/GET ~1api~1runs~1{id}/responses/200");
    assert_eq!(update.element_kind, "statusCode");
    assert_eq!(update.evidence, "observed:1");
}
#[test]
fn a_step_matches_only_its_own_target() {
    let schema = t53_schema();
    let route = t53_route(None, Transport::Http);
    let target = t53_target(&route, &schema);
    let path = "/api/runs/{{run_id}}";
    assert!(target.matches_step(&t53_step("get-run", path, 200, true, None)));
    assert!(!target.matches_step(&t53_step("other", path, 200, true, None)));
}
#[test]
fn a_route_matches_a_path_template_whatever_its_placeholders_say() {
    let matches = |stored: &str, step: &str| {
        let mut route = t53_route(None, Transport::Http);
        route.path = stored.to_owned();
        has_template(&route, "get", step)
    };
    for stored in [
        "/api/runs/{id}",
        "/api/runs/:id",
        "/api/runs/<int:id>",
        "/api/runs/{id:[0-9]+}",
        "/api/runs/{id:[0-9]{2,4}}",
        "/api/runs/{id:[a-z]+/[0-9]+}",
        r"/api/runs/:id(\d+)",
        "/api/runs/{run-id}",
        "/api/runs/{id:path}/",
    ] {
        assert!(matches(stored, "/api/runs/{{run_id}}"), "{stored}");
        assert!(matches(stored, "/api/runs/{{run_id}}?a={{b}}"), "{stored}");
        for other in ["/api/users/{{id}}", "/api/runs/7", "/api/runs/{{a}}/{{b}}"] {
            assert!(!matches(stored, other), "{stored} {other}");
        }
    }
    assert!(matches("/f/{name}.{ext:[a-z]+}", "/f/{{a}}.{{b}}"));
    assert!(matches("/v1/{name}:cancel", "/v1/{{name}}:cancel"));
    assert!(!matches("/v1/{name}:cancel", "/v1/{{name}}:archive"));
    // What a wildcard stands for is not one segment.
    assert!(!matches("/api/runs/{*rest}", "/api/runs/{{rest}}"));
}
#[test]
fn sanitize_response_json_redacts_and_truncates() {
    let value = serde_json::json!({
        "ok": true,
        "token": "abc",
        "access_token": "abc",
        "X-Api-Key": "abc",
        "password": "abc",
        "cookie": "abc",
        "set-cookie": "abc",
        "jwt": "abc",
        "passphrase": "abc",
        "session": "abc",
        "bearer": "abc",
        "user": { "Authorization": "Bearer x", "name": "ann" },
        "long": "x".repeat(300),
        "items": [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
    });
    let sanitized = sanitize_response_json(&value);
    assert_eq!(sanitized["ok"], serde_json::json!(true));
    assert_eq!(sanitized["token"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["access_token"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["X-Api-Key"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["password"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["cookie"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["set-cookie"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["jwt"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["passphrase"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["session"], serde_json::json!("[redacted]"));
    assert_eq!(sanitized["bearer"], serde_json::json!("[redacted]"));
    assert_eq!(
        sanitized["user"]["Authorization"],
        serde_json::json!("[redacted]")
    );
    assert_eq!(sanitized["user"]["name"], serde_json::json!("ann"));
    let long = sanitized["long"].as_str().expect("long");
    assert!(long.contains("[truncated]"));
    assert_eq!(sanitized["items"].as_array().expect("items").len(), 8);
}
