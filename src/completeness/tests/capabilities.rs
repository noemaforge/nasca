use super::helpers::route_payload;
use super::helpers::*;
use super::*;

#[test]
fn complete_route_draft_classifies_capabilities_known() {
    let mut fragment = route_fragment(Method::Post, "/api/runs/{id}");
    fragment.security = Some(SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "operatorPasscode".to_owned(),
        header_name: None,
        citation: citation(3),
        location: None,
        cookie_name: None,
    });
    fragment.parameters = vec![ParameterDraft {
        constraints: crate::core::fragment::Constraints::default(),
        name: "id".to_owned(),
        location: ParameterLocation::Path,
        required: true,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation(4),
        description: None,
    }];
    fragment.request_body = Some(RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: false,
        schema_ref: Some("CreateRunRequest".to_owned()),
        properties: BTreeMap::new(),
        citation: citation(5),
        description: None,
    });
    let payload = route_payload(&fragment, Some(false));
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["security"]), "cited"),
            (&pointer(&base, &["requestBody"]), "static"),
            (&pointer(&base, &["parameters", "0"]), "cited"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );

    let report = derive_completeness(
        std::slice::from_ref(&task),
        &[verified],
        &[],
        Some(&meta(&["rust-axum"])),
    );

    for capability in [
        CAPABILITY_OPERATION,
        CAPABILITY_SECURITY,
        CAPABILITY_REQUEST_BODY,
        CAPABILITY_PATH_PARAMETERS,
        CAPABILITY_RESPONSE_SCHEMA,
        CAPABILITY_HANDLER_SCHEMA,
    ] {
        assert_eq!(
            row(&report, &task.id, capability).status,
            CompletenessStatus::Known,
            "{capability}"
        );
    }
    assert_eq!(
        row(&report, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
        CompletenessStatus::Known
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
        CompletenessStatus::Unknown
    );
    assert_eq!(report.totals.known, 7);
    assert_eq!(report.totals.unknown, 1);
    assert_eq!(report.totals.denominator, 8);
    assert_eq!(report.totals.documented_basis_points, 8750);
    assert_eq!(report.totals.by_grade.get("static"), Some(&3));
    assert_eq!(report.totals.by_grade.get("cited"), Some(&2));
    assert_eq!(report.totals.by_grade.get("unspecified"), Some(&2));
    assert_eq!(
        report.by_capability[CAPABILITY_OPERATION].documented_basis_points,
        10_000
    );
}

#[test]
fn requires_auth_false_is_known_no_auth_and_auth_required_is_unknown() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, Some(false));
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(
        std::slice::from_ref(&task),
        std::slice::from_ref(&verified),
        &[],
        Some(&meta(&["python-ha"])),
    );

    // The adapter read an explicit `requires_auth = False` from source:
    // the no-auth statement exists, so this is known (not absent), but it
    // has no citation element or evidence grade of its own.
    let security = row(&report, &task.id, CAPABILITY_SECURITY);
    assert_eq!(security.status, CompletenessStatus::Known);
    assert_eq!(
        security.reason.as_deref(),
        Some("explicit no-auth (requires_auth=false)")
    );
    // GET has no request body: not applicable, never missing.
    assert_eq!(
        row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
        CompletenessStatus::NotApplicable
    );

    let payload = route_payload(&fragment, Some(true));
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(
        std::slice::from_ref(&task),
        &[verified_route(
            &fragment,
            &[
                (&base, "static"),
                (&pointer(&base, &["responses", "200"]), "static"),
            ],
        )],
        &[],
        None,
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_SECURITY).status,
        CompletenessStatus::Unknown
    );
}

#[test]
fn dynamic_url_exclusion_is_unknown_and_test_code_is_skipped() {
    let dynamic = exclusion_task(Method::Get, "/dynamic", "dynamic_url");
    let unresolved = exclusion_task(Method::Get, "/mounted", "mounted_router_unresolved");
    let test_code = exclusion_task(Method::Get, "tests/api.rs", "test_code");
    let report = derive_completeness(
        &[dynamic, unresolved, test_code],
        &[],
        &[],
        Some(&meta(&["python-ha"])),
    );

    let dynamic_row = row(&report, "exclude:GET /dynamic", CAPABILITY_OPERATION);
    assert_eq!(dynamic_row.status, CompletenessStatus::Unknown);
    assert_eq!(dynamic_row.reason.as_deref(), Some("dynamic_url"));
    assert_eq!(dynamic_row.pointer.as_deref(), Some("/paths/GET ~1dynamic"));
    let mounted_row = row(&report, "exclude:GET /mounted", CAPABILITY_OPERATION);
    assert_eq!(mounted_row.status, CompletenessStatus::Unknown);
    assert_eq!(
        mounted_row.reason.as_deref(),
        Some("mounted_router_unresolved")
    );
    assert_eq!(
        report.by_capability[CAPABILITY_OPERATION].unknown, 2,
        "only the two unresolved operations count"
    );
    assert!(
        report
            .rows
            .iter()
            .all(|row| row.subject != "exclude:GET tests/api.rs")
    );
}

#[test]
fn unreachable_schema_is_absent_and_dropped_schema_is_unknown() {
    let unreachable = schema_task(
        "Parked",
        TaskStatus::Excluded,
        Some(REASON_UNREACHABLE_SCHEMA),
        &[],
    );
    let dropped_fragment = schema_fragment("RunSummary", &["id", "seed"]);
    let dropped = schema_task("RunSummary", TaskStatus::Claimed, None, &["id", "seed"]);
    let base = schema_pointer("RunSummary");
    let verified = verified_schema(
        &dropped_fragment,
        &[
            (&base, "static"),
            (
                &append_token(&append_token(&base, "properties"), "id"),
                "static",
            ),
        ],
    );

    let report = derive_completeness(
        &[unreachable, dropped],
        &[verified],
        &[],
        Some(&meta(&["rust-axum"])),
    );

    let parked = row(&report, "schema:Parked", CAPABILITY_SCHEMA);
    assert_eq!(parked.status, CompletenessStatus::Absent);
    assert_eq!(
        row(&report, "schema:Parked", CAPABILITY_FIELDS).status,
        CompletenessStatus::Absent
    );
    assert_eq!(
        row(&report, "schema:Parked", CAPABILITY_REFERENCED_BY_ROUTES).status,
        CompletenessStatus::Absent
    );

    let fields = row(&report, "schema:RunSummary", CAPABILITY_FIELDS);
    assert_eq!(fields.status, CompletenessStatus::Unknown);
    assert!(
        fields
            .reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("dropped fields:")),
        "{fields:?}"
    );
    assert_eq!(report.totals.absent, 4);
    assert_eq!(report.by_capability[CAPABILITY_FIELDS].absent, 1);
    assert_eq!(report.by_capability[CAPABILITY_FIELDS].unknown, 1);
}

#[test]
fn response_schema_treats_no_content_as_not_applicable() {
    let mut fragment = route_fragment(Method::Get, "/api/runs");
    fragment.responses = BTreeMap::from([("204".to_owned(), response_without_schema())]);
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "204"]), "static"),
        ],
    );
    let report = derive_completeness(
        std::slice::from_ref(&task),
        &[verified],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
        CompletenessStatus::NotApplicable
    );
    assert_eq!(
        report.totals.not_applicable, 3,
        "no body schema, no request body for GET, no path params"
    );

    let mut fragment = route_fragment(Method::Get, "/api/runs");
    fragment.responses = BTreeMap::from([("200".to_owned(), response_without_schema())]);
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
    assert_eq!(response.status, CompletenessStatus::Unknown);
    assert!(
        response
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("200")),
        "{response:?}"
    );
}

#[test]
fn missing_field_metadata_is_unknown_not_absent() {
    let fragment = schema_fragment("RunSummary", &["id"]);
    let task = schema_task("RunSummary", TaskStatus::Done, None, &[]);
    let base = schema_pointer("RunSummary");
    let verified = verified_schema(
        &fragment,
        &[
            (&base, "static"),
            (
                &append_token(&append_token(&base, "properties"), "id"),
                "static",
            ),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    let fields = row(&report, "schema:RunSummary", CAPABILITY_FIELDS);
    assert_eq!(fields.status, CompletenessStatus::Unknown);
    assert!(
        fields
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("field metadata missing: id")),
        "{fields:?}"
    );
}

#[test]
fn handler_seed_unknown_is_unknown_and_missing_handler_is_not_applicable() {
    let fragment = route_fragment(Method::Get, "/health");
    let mut payload = route_payload(&fragment, None);
    payload.schema_seed_unknown = Some(true);
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
    assert_eq!(
        row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA).status,
        CompletenessStatus::Unknown
    );

    let mut payload = route_payload(&fragment, None);
    payload.source_spans.handler_span = None;
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
    assert_eq!(
        row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA).status,
        CompletenessStatus::NotApplicable
    );
}

#[test]
fn adapter_capability_is_not_applicable_without_an_adapter() {
    let fragment = route_fragment(Method::Get, "/health");
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);

    let unsupported = derive_completeness(std::slice::from_ref(&task), &[], &[], Some(&meta(&[])));
    assert_eq!(
        row(&unsupported, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
        CompletenessStatus::NotApplicable
    );

    let missing = derive_completeness(std::slice::from_ref(&task), &[], &[], None);
    assert_eq!(
        row(&missing, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
        CompletenessStatus::Unknown
    );

    let known = derive_completeness(
        std::slice::from_ref(&task),
        &[],
        &[],
        Some(&meta(&["express"])),
    );
    assert_eq!(
        row(&known, WORKSPACE_SUBJECT, CAPABILITY_ADAPTER).status,
        CompletenessStatus::Known
    );
}

#[test]
fn route_without_verified_fragment_reports_every_capability() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);

    for capability in [
        CAPABILITY_OPERATION,
        CAPABILITY_SECURITY,
        CAPABILITY_REQUEST_BODY,
        CAPABILITY_PATH_PARAMETERS,
        CAPABILITY_RESPONSE_SCHEMA,
        CAPABILITY_HANDLER_SCHEMA,
        CAPABILITY_LIVE_VERIFICATION,
    ] {
        assert!(
            report
                .rows
                .iter()
                .any(|row| row.subject == task.id && row.capability == capability),
            "missing {capability}: {:?}",
            report.rows
        );
    }
    assert_eq!(
        row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
        CompletenessStatus::NotApplicable,
        "GET has no request body even without a fragment"
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_PATH_PARAMETERS).status,
        CompletenessStatus::NotApplicable,
        "no path parameters"
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_SECURITY)
            .reason
            .as_deref(),
        Some("no verified fragment")
    );
    // Same element pointer convention as a readable fragment: the
    // operation base plus `/security`, not the bare operation.
    assert_eq!(
        row(&report, &task.id, CAPABILITY_SECURITY)
            .pointer
            .as_deref(),
        Some("/paths/GET ~1api~1runs/security")
    );
    assert_eq!(
        report.by_capability[CAPABILITY_RESPONSE_SCHEMA].unknown, 1,
        "missing work stays in the denominator as unknown"
    );
}

#[test]
fn static_fallback_rows_use_the_x_static_fallback_pointer() {
    let mut fragment = route_fragment(Method::Get, "/*");
    fragment.transport = Transport::StaticFallback;
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(std::slice::from_ref(&task), &[], &[], None);

    let handler = row(&report, &task.id, CAPABILITY_HANDLER_SCHEMA);
    assert_eq!(handler.pointer.as_deref(), Some("/x-static-fallback"));
    assert_eq!(
        row(&report, &task.id, CAPABILITY_OPERATION)
            .pointer
            .as_deref(),
        Some("/x-static-fallback")
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_LIVE_VERIFICATION).status,
        CompletenessStatus::NotApplicable,
        "static fallback is not probed as HTTP"
    );
}
