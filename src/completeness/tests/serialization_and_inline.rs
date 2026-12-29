use super::helpers::route_payload;
use super::helpers::*;
use super::*;

#[test]
fn counts_are_consistent_and_derivation_is_deterministic() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, Some(true));
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(&fragment, &[(&base, "cited")]);
    let dynamic = exclusion_task(Method::Get, "/dynamic", "dynamic_url");
    let parked = schema_task(
        "Parked",
        TaskStatus::Excluded,
        Some(REASON_UNREACHABLE_SCHEMA),
        &[],
    );

    let first = derive_completeness(
        &[task.clone(), dynamic.clone(), parked.clone()],
        &[verified],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    let second = derive_completeness(
        &[task, dynamic, parked],
        &[],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    assert_ne!(first, second, "stored fragments must change the answer");

    let again = derive_completeness(
        &[
            route_task(&fragment, &route_payload(&fragment, Some(true))),
            exclusion_task(Method::Get, "/dynamic", "dynamic_url"),
            schema_task(
                "Parked",
                TaskStatus::Excluded,
                Some(REASON_UNREACHABLE_SCHEMA),
                &[],
            ),
        ],
        &[verified_route(
            &fragment,
            &[(&route_fragment_pointer(&fragment), "cited")],
        )],
        &[],
        Some(&meta(&["rust-axum"])),
    );
    assert_eq!(first, again);

    assert_eq!(
        report_by_status_sum(&first),
        first.rows.len(),
        "by_status must cover every row"
    );
    assert_eq!(
        first.totals.known + first.totals.unknown,
        first.totals.denominator
    );
    assert_eq!(
        first.totals.documented_basis_points,
        crate::app::Rate::from_counts(first.totals.known, first.totals.denominator).basis_points
    );
    let summed_known: usize = first.by_capability.values().map(|tally| tally.known).sum();
    let summed_absent: usize = first.by_capability.values().map(|tally| tally.absent).sum();
    let summed_unknown: usize = first
        .by_capability
        .values()
        .map(|tally| tally.unknown)
        .sum();
    let summed_not_applicable: usize = first
        .by_capability
        .values()
        .map(|tally| tally.not_applicable)
        .sum();
    assert_eq!(summed_known, first.totals.known);
    assert_eq!(summed_absent, first.totals.absent);
    assert_eq!(summed_unknown, first.totals.unknown);
    assert_eq!(summed_not_applicable, first.totals.not_applicable);
    // Every capability tally is internally consistent too.
    for tally in first.by_capability.values() {
        assert_eq!(tally.denominator, tally.known + tally.unknown);
        assert_eq!(
            tally.documented_basis_points,
            crate::app::Rate::from_counts(tally.known, tally.denominator).basis_points
        );
    }
}

fn report_by_status_sum(report: &CompletenessReport) -> usize {
    report.by_status.values().sum()
}

#[test]
fn json_roundtrips_and_status_aliases_parse() {
    let fragment = route_fragment(Method::Get, "/api/runs");
    let payload = route_payload(&fragment, Some(false));
    let task = route_task(&fragment, &payload);
    let report = derive_completeness(
        std::slice::from_ref(&task),
        &[],
        &[],
        Some(&meta(&["rust-axum"])),
    );

    let json = serde_json::to_string(&report).expect("serialize completeness");
    let parsed: CompletenessReport = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(parsed, report);

    assert_eq!(
        serde_json::from_str::<CompletenessStatus>("\"known\"").expect("known"),
        CompletenessStatus::Known
    );
    assert_eq!(
        serde_json::from_str::<CompletenessStatus>("\"documented\"").expect("alias"),
        CompletenessStatus::Known
    );
    assert_eq!(
        serde_json::from_str::<CompletenessStatus>("\"not_applicable\"").expect("n/a"),
        CompletenessStatus::NotApplicable
    );

    // An older payload without the new field deserializes as the default.
    #[derive(Deserialize)]
    struct Holder {
        #[serde(default)]
        completeness: CompletenessReport,
    }
    let holder: Holder = serde_json::from_str("{}").expect("default completeness");
    assert_eq!(holder.completeness, CompletenessReport::default());

    // The status histogram is seeded with all four statuses, and a
    // present-but-partial tally still defaults its count fields.
    assert_eq!(CompletenessReport::default().by_status.len(), 4);
    assert_eq!(holder.completeness.by_status.len(), 4);
    let tally: CompletenessTally = serde_json::from_str(r#"{"known":1}"#).expect("partial tally");
    assert_eq!(tally.known, 1);
    assert_eq!(tally.unknown, 0);
    assert_eq!(tally.denominator, 0);
    let row: CompletenessRow = serde_json::from_str(
        r#"{"subject":"route:GET /x","capability":"operation","status":"unknown"}"#,
    )
    .expect("minimal row");
    assert_eq!(row.reason, None);
    assert_eq!(row.pointer, None);
}

#[test]
fn weakest_grade_follows_evidence_order() {
    // Inferred is the merge identity: the weakest grade.
    assert_eq!(weakest_grade(&["static", "inferred"]), Some("inferred"));
    assert_eq!(weakest_grade(&["observed:2", "static"]), Some("static"));
    assert_eq!(weakest_grade(&["observed:2", "cited"]), Some("cited"));
    assert_eq!(weakest_grade(&["observed:2"]), Some("observed:2"));
    assert_eq!(weakest_grade(&[]), None);

    // A mixed-grade parameter set is tallied under its weakest grade.
    let mut fragment = route_fragment(Method::Get, "/api/runs/{id}/{trace}");
    fragment.parameters = vec![
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation(4),
            description: None,
        },
        ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "trace".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation(5),
            description: None,
        },
    ];
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["parameters", "0"]), "static"),
            (&pointer(&base, &["parameters", "1"]), "inferred"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    let parameters = &report.by_capability[CAPABILITY_PATH_PARAMETERS];
    assert_eq!(parameters.known, 1);
    assert_eq!(parameters.by_grade.get("inferred"), Some(&1));
    assert_eq!(parameters.by_grade.get("static"), None);
}

#[test]
fn dropped_inline_children_make_request_body_and_response_unknown() {
    let mut fragment = route_fragment(Method::Post, "/api/runs");
    fragment.request_body = Some(RequestBodyDraft {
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
                citation: citation(6),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )]),
        citation: citation(5),
        description: None,
    });
    fragment.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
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
                    citation: citation(7),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            headers: BTreeMap::new(),
            citation: citation(10),
            description: None,
            sse: None,
        },
    )]);
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);

    // Parent elements kept, inline children dropped.
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["requestBody"]), "static"),
            (&pointer(&base, &["responses", "200"]), "static"),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    let request = row(&report, &task.id, CAPABILITY_REQUEST_BODY);
    assert_eq!(request.status, CompletenessStatus::Unknown);
    assert!(
        request
            .reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("dropped inline fields:")),
        "{request:?}"
    );
    let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
    assert_eq!(response.status, CompletenessStatus::Unknown);
    assert!(
        response
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("200 dropped inline fields")),
        "{response:?}"
    );

    // With the children kept both capabilities are known.
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["requestBody"]), "static"),
            (
                &pointer(&base, &["requestBody", "properties", "seed"]),
                "static",
            ),
            (&pointer(&base, &["responses", "200"]), "static"),
            (
                &pointer(&base, &["responses", "200", "properties", "id"]),
                "static",
            ),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    assert_eq!(
        row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
        CompletenessStatus::Known
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
        CompletenessStatus::Known
    );
}

#[test]
fn dropped_items_and_headers_make_their_parents_unknown() {
    let mut fragment = route_fragment(Method::Post, "/api/runs");
    fragment.request_body = Some(RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: false,
        schema_ref: None,
        properties: BTreeMap::from([(
            "tags".to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::Array,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation(6),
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
                    citation: citation(7),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })),
            },
        )]),
        citation: citation(5),
        description: None,
    });
    fragment.responses = BTreeMap::from([(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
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
                    citation: citation(9),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            headers: BTreeMap::from([(
                "X-Rate-Limit".to_owned(),
                PropertyDraft {
                    constraints: crate::core::fragment::Constraints::default(),
                    pattern: None,
                    nullable: false,
                    schema_type: SchemaType::Integer,
                    format: None,
                    schema_ref: None,
                    required: false,
                    citation: citation(8),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                },
            )]),
            citation: citation(10),
            description: None,
            sse: None,
        },
    )]);
    let payload = route_payload(&fragment, None);
    let task = route_task(&fragment, &payload);
    let base = route_fragment_pointer(&fragment);

    // Parents and the array property kept, the items schema and the
    // response header dropped.
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["requestBody"]), "static"),
            (
                &pointer(&base, &["requestBody", "properties", "tags"]),
                "static",
            ),
            (&pointer(&base, &["responses", "200"]), "static"),
            (
                &pointer(&base, &["responses", "200", "properties", "id"]),
                "static",
            ),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    let request = row(&report, &task.id, CAPABILITY_REQUEST_BODY);
    assert_eq!(request.status, CompletenessStatus::Unknown);
    assert!(
        request
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("tags/items")),
        "{request:?}"
    );
    let response = row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA);
    assert_eq!(response.status, CompletenessStatus::Unknown);
    assert!(
        response
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("headers/X-Rate-Limit")),
        "{response:?}"
    );

    // Keeping items and the header resolves both.
    let verified = verified_route(
        &fragment,
        &[
            (&base, "static"),
            (&pointer(&base, &["requestBody"]), "static"),
            (
                &pointer(&base, &["requestBody", "properties", "tags"]),
                "static",
            ),
            (
                &pointer(&base, &["requestBody", "properties", "tags", "items"]),
                "static",
            ),
            (&pointer(&base, &["responses", "200"]), "static"),
            (
                &pointer(&base, &["responses", "200", "properties", "id"]),
                "static",
            ),
            (
                &pointer(&base, &["responses", "200", "headers", "X-Rate-Limit"]),
                "static",
            ),
        ],
    );
    let report = derive_completeness(std::slice::from_ref(&task), &[verified], &[], None);
    assert_eq!(
        row(&report, &task.id, CAPABILITY_REQUEST_BODY).status,
        CompletenessStatus::Known
    );
    assert_eq!(
        row(&report, &task.id, CAPABILITY_RESPONSE_SCHEMA).status,
        CompletenessStatus::Known
    );
}
