use super::*;

fn spec(value: Value) -> SpecView {
    SpecView::new(&value)
}

fn base_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "T", "version": "1" },
        "paths": {
            "/users/{id}": {
                "get": {
                    "operationId": "getUser",
                    "parameters": [
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": {
                        "200": {
                            "description": "ok",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/User" } } }
                        }
                    }
                }
            },
            "/users": {
                "get": {
                    "operationId": "listUsers",
                    "responses": {
                        "200": {
                            "description": "ok",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/User" } } }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "required": ["id", "email"],
                    "properties": {
                        "id": { "type": "string" },
                        "email": { "type": "string" }
                    }
                }
            }
        }
    })
}

#[test]
fn identical_specs_have_no_changes() {
    let old = base_spec();
    let new = base_spec();
    let diff = native_diff(&spec(old), &spec(new));
    assert!(diff.changes.is_empty(), "{:?}", diff.changes);
    assert_eq!(diff.operations, Operations::default());
}

#[test]
fn removed_component_property_is_breaking() {
    let old = base_spec();
    let mut new = base_spec();
    new["components"]["schemas"]["User"]["properties"]
        .as_object_mut()
        .expect("properties")
        .remove("email");
    new["components"]["schemas"]["User"]["required"] = json!(["id"]);
    let diff = native_diff(&spec(old), &spec(new));
    let change = diff
        .changes
        .iter()
        .find(|change| change.kind == "schema_property_removed")
        .expect("property removed");
    assert_eq!(change.severity, Severity::Breaking);
    assert_eq!(change.pointer, "/components/schemas/User/properties/email");
}

#[test]
fn property_type_change_is_breaking() {
    let old = base_spec();
    let mut new = base_spec();
    new["components"]["schemas"]["User"]["properties"]["id"] = json!({ "type": "integer" });
    let diff = native_diff(&spec(old), &spec(new));
    let change = diff
        .changes
        .iter()
        .find(|change| change.kind == "schema_type_changed")
        .expect("type changed");
    assert_eq!(change.severity, Severity::Breaking);
    assert_eq!(change.pointer, "/components/schemas/User/properties/id");
}

#[test]
fn new_required_parameter_is_breaking_and_optional_is_not() {
    let old = base_spec();
    let mut new = base_spec();
    new["paths"]["/users/{id}"]["get"]["parameters"]
        .as_array_mut()
        .expect("parameters")
        .push(json!({ "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } }));
    let diff = native_diff(&spec(old.clone()), &spec(new.clone()));
    let change = diff
        .changes
        .iter()
        .find(|change| change.kind == "parameter_added")
        .expect("parameter added");
    assert_eq!(change.severity, Severity::Breaking);
    assert_eq!(change.pointer, "/paths/GET ~1users~1{id}/parameters/1");

    new["paths"]["/users/{id}"]["get"]["parameters"][1]["required"] = json!(false);
    let diff = native_diff(&spec(old), &spec(new));
    let change = diff
        .changes
        .iter()
        .find(|change| change.kind == "parameter_added")
        .expect("parameter added");
    assert_eq!(change.severity, Severity::NonBreaking);
}

#[test]
fn renamed_schema_is_paired_as_review() {
    let old = base_spec();
    let mut new = base_spec();
    let schema = new["components"]["schemas"]["User"].clone();
    new["components"]["schemas"]
        .as_object_mut()
        .expect("schemas")
        .remove("User");
    new["components"]["schemas"]["Account"] = schema;
    replace_schema_ref(&mut new, "User", "Account");
    let diff = native_diff(&spec(old), &spec(new));
    let rename = diff
        .changes
        .iter()
        .find(|change| change.kind == "schema_renamed")
        .expect("schema renamed");
    assert_eq!(rename.severity, Severity::Review);
    assert_eq!(rename.before.as_deref(), Some("User"));
    assert_eq!(rename.after.as_deref(), Some("Account"));
    assert_eq!(rename.pointer, "/components/schemas/Account");
}

fn replace_schema_ref(value: &mut Value, old: &str, new: &str) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key == "$ref"
                    && child
                        .as_str()
                        .is_some_and(|reference| reference == format!("#/components/schemas/{old}"))
                {
                    *child = json!(format!("#/components/schemas/{new}"));
                } else {
                    replace_schema_ref(child, old, new);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                replace_schema_ref(item, old, new);
            }
        }
        _ => {}
    }
}

#[test]
fn response_status_removed_and_added() {
    let old = base_spec();
    let mut new = base_spec();
    let responses = new["paths"]["/users"]["get"]["responses"]
        .as_object_mut()
        .expect("responses");
    responses.remove("200");
    responses.insert("201".to_owned(), json!({ "description": "created" }));
    let diff = native_diff(&spec(old), &spec(new));
    let removed = diff
        .changes
        .iter()
        .find(|change| change.kind == "response_removed")
        .expect("response removed");
    assert_eq!(removed.severity, Severity::Breaking);
    assert_eq!(removed.pointer, "/paths/GET ~1users/responses/200");
    let added = diff
        .changes
        .iter()
        .find(|change| change.kind == "response_added")
        .expect("response added");
    assert_eq!(added.severity, Severity::NonBreaking);
    assert_eq!(added.pointer, "/paths/GET ~1users/responses/201");
}

#[test]
fn operation_move_is_paired_and_breaking() {
    let old = base_spec();
    let mut new = base_spec();
    let operation = new["paths"]
        .as_object_mut()
        .expect("paths")
        .remove("/users")
        .expect("users path");
    new["paths"]["/people"] = operation;
    let diff = native_diff(&spec(old), &spec(new));
    let moved = diff
        .changes
        .iter()
        .find(|change| change.kind == "operation_moved")
        .expect("operation moved");
    assert_eq!(moved.severity, Severity::Breaking);
    assert_eq!(moved.after.as_deref(), Some("GET /people"));
    assert!(
        !diff
            .changes
            .iter()
            .any(|change| change.kind == "operation_removed")
    );
}

#[test]
fn evidence_lookup_strips_keywords_and_never_guesses_parents() {
    let elements = BTreeMap::from([
        (
            "/components/schemas/User/properties/id".to_owned(),
            EvidenceElement {
                evidence: "cited".to_owned(),
                citation: Some(EvidenceCitation {
                    file: "src/users.rs".to_owned(),
                    start_line: 6,
                    end_line: 6,
                }),
            },
        ),
        (
            "/components/schemas/User/properties/choice".to_owned(),
            EvidenceElement {
                evidence: "static".to_owned(),
                citation: None,
            },
        ),
    ]);
    let (pointer, element) =
        lookup_evidence(&elements, "/components/schemas/User/properties/id/type")
            .expect("keyword stripped");
    assert_eq!(pointer, "/components/schemas/User/properties/id");
    assert_eq!(element.evidence, "cited");
    let (pointer, element) = lookup_evidence(
        &elements,
        "/components/schemas/User/properties/choice/oneOf/0/type",
    )
    .expect("schema array index and keywords stripped");
    assert_eq!(pointer, "/components/schemas/User/properties/choice");
    assert_eq!(element.evidence, "static");
    assert!(lookup_evidence(&elements, "/components/schemas/User/properties/missing").is_none());
    // A parent pointer is not evidence for its missing child.
    assert!(lookup_evidence(&elements, "/components/schemas/User").is_none());
    // A property literally named `type` is not stripped away.
    assert_eq!(
        strip_schema_keywords("/components/schemas/User/properties/type"),
        "/components/schemas/User/properties/type"
    );
}

#[test]
fn new_schema_keywords_strip_to_property_evidence() {
    for pointer in [
        "/components/schemas/User/properties/choice/oneOf",
        "/components/schemas/User/properties/choice/anyOf",
        "/components/schemas/User/properties/choice/allOf",
        "/components/schemas/User/properties/choice/not",
        "/components/schemas/User/properties/choice/const",
        "/components/schemas/User/properties/choice/discriminator",
        "/components/schemas/User/properties/choice/xml",
        "/components/schemas/User/properties/choice/x-fingerprint-unsupported",
        "/components/schemas/User/properties/choice/x-fingerprint-truncated-sha256",
    ] {
        assert_eq!(
            strip_schema_keywords(pointer),
            "/components/schemas/User/properties/choice",
            "{pointer}"
        );
    }
    for keyword in ["oneOf", "anyOf", "allOf", "prefixItems"] {
        let pointer = format!("/components/schemas/User/properties/choice/{keyword}/0/type");
        assert_eq!(
            strip_schema_keywords(&pointer),
            "/components/schemas/User/properties/choice",
            "{pointer}"
        );
    }
    assert_eq!(
        strip_schema_keywords("/components/schemas/User/properties/0/type"),
        "/components/schemas/User/properties/0",
        "a numeric property name is not a schema array index"
    );
    assert_eq!(
        strip_schema_keywords("/components/schemas/User/patternProperties/^x/type"),
        "/components/schemas/User/patternProperties/^x"
    );
    // A pattern literally named like a keyword is not stripped.
    assert_eq!(
        strip_schema_keywords("/components/schemas/User/patternProperties/type"),
        "/components/schemas/User/patternProperties/type"
    );
}

#[test]
fn header_case_folding_is_scoped_to_the_header_name() {
    let elements = BTreeMap::from([(
        "/paths/GET ~1users/responses/200/headers/x-request-id".to_owned(),
        element("cited", "src/users.rs", 30),
    )]);
    let (matched, _) = lookup_evidence(
        &elements,
        "/paths/GET ~1users/responses/200/headers/X-Request-Id",
    )
    .expect("header name case folds");
    assert_eq!(
        matched,
        "/paths/GET ~1users/responses/200/headers/x-request-id"
    );
    assert!(
        lookup_evidence(
            &elements,
            "/paths/GET ~1Users/responses/200/headers/X-Request-Id"
        )
        .is_none(),
        "path case must not fold with the header-name token"
    );
}

#[test]
fn header_case_folding_does_not_match_schema_properties() {
    let elements = BTreeMap::from([(
        "/components/schemas/X/properties/headers/type".to_owned(),
        element("cited", "src/models.rs", 12),
    )]);
    assert!(
        lookup_evidence(&elements, "/components/schemas/X/properties/headers/Type",).is_none(),
        "a schema property named headers is not a response header"
    );

    let elements = BTreeMap::from([(
        "/x-static-fallback/responses/200/headers/x-request-id".to_owned(),
        element("cited", "src/fallback.rs", 8),
    )]);
    assert!(
        lookup_evidence(
            &elements,
            "/x-static-fallback/responses/200/headers/X-Request-Id",
        )
        .is_some(),
        "static-fallback response headers retain case folding"
    );
}

#[test]
fn vimanam_changes_map_to_nasca_pointers() {
    let document: VimanamDiffDocument = serde_json::from_value(json!({
        "generator": { "name": "vimanam", "version": "2.7.1" },
        "summary": {
            "operations_added": 0, "operations_removed": 0, "operations_changed": 1,
            "breaking": 2, "non_breaking": 1, "review": 0
        },
        "changes": [
            {
                "id": "vc2_a",
                "kind": "field_type_changed",
                "severity": "breaking",
                "native_kind": "component_schema_changed",
                "native": { "method": null, "path": null, "parameter_in": null, "status": null,
                            "pointer": "/types/User/properties/id/type" },
                "details": { "component": "User",
                             "schema_change": { "pointer": "/properties/id/type",
                                                "before": { "present": true, "value": "string" },
                                                "after": { "present": true, "value": "integer" } } }
            },
            {
                "id": "vc2_b",
                "kind": "argument_added",
                "severity": "breaking",
                "native": { "method": "GET", "path": "/users", "parameter_in": "query", "status": null, "pointer": "" },
                "details": { "name": "verbose", "location": "query", "required": true }
            }
        ]
    }))
    .expect("vimanam document");
    let view = spec(base_spec());
    let changes = map_vimanam_changes(&document, &view, &view);
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].pointer, "/components/schemas/User/properties/id");
    assert_eq!(changes[0].before.as_deref(), Some("\"string\""));
    assert_eq!(changes[0].after.as_deref(), Some("\"integer\""));
    assert_eq!(changes[1].pointer, "/paths/GET ~1users/parameters");
    assert_eq!(changes[1].severity, Severity::Breaking);
}

#[test]
fn markdown_renders_summary_and_change_groups() {
    let report = ChangeReport {
        from: RevisionInfo {
            reference: "main".to_owned(),
            commit: "aaaaaaaaaaaaaaaa".to_owned(),
        },
        to: RevisionInfo {
            reference: "HEAD".to_owned(),
            commit: "bbbbbbbbbbbbbbbb".to_owned(),
        },
        spec_path: Some("openapi.yaml".to_owned()),
        mode: ReportMode::Git,
        profile: ChangeProfile::Standard,
        engine: ENGINE_NASCA.to_owned(),
        vimanam_version: None,
        summary: ChangeSummary {
            breaking: 1,
            ..ChangeSummary::default()
        },
        sides: Sides::default(),
        changes: vec![
            Change::new(
                "schema_property_removed",
                Severity::Breaking,
                "/components/schemas/User/properties/email",
            )
            .with_before("email: type=string"),
        ],
        port_gate: None,
        warnings: vec!["no evidence".to_owned()],
    };
    let markdown = report.render_markdown();
    assert!(markdown.contains("## Breaking (1)"), "{markdown}");
    assert!(markdown.contains("BREAKING"), "{markdown}");
    assert!(markdown.contains("schema_property_removed"), "{markdown}");
    assert!(
        markdown.contains("previous evidence: none stored"),
        "{markdown}"
    );
    assert!(markdown.contains("> warning: no evidence"), "{markdown}");
}

#[test]
fn empty_report_markdown_is_explicit() {
    let report = ChangeReport {
        from: RevisionInfo {
            reference: "a".to_owned(),
            commit: "aaaaaaaa".to_owned(),
        },
        to: RevisionInfo {
            reference: "b".to_owned(),
            commit: "bbbbbbbb".to_owned(),
        },
        spec_path: None,
        mode: ReportMode::Git,
        profile: ChangeProfile::Standard,
        engine: ENGINE_NASCA.to_owned(),
        vimanam_version: None,
        summary: ChangeSummary::default(),
        sides: Sides::default(),
        changes: Vec::new(),
        port_gate: None,
        warnings: Vec::new(),
    };
    assert!(report.render_markdown().contains("No contract changes"));
}

#[test]
fn normalized_paths_ignore_version_segments() {
    assert_eq!(
        normalized_path("/v1/users/{id}"),
        normalized_path("/v2/users/{id}")
    );
    assert_ne!(normalized_path("/v1/users"), normalized_path("/v1/people"));
}

fn element(grade: &str, file: &str, line: u32) -> EvidenceElement {
    EvidenceElement {
        evidence: grade.to_owned(),
        citation: Some(EvidenceCitation {
            file: file.to_owned(),
            start_line: line,
            end_line: line,
        }),
    }
}

#[test]
fn parameter_index_shift_does_not_misattribute_evidence() {
    let old = base_spec();
    let mut new = base_spec();
    new["paths"]["/users/{id}"]["get"]["parameters"] = json!([
        { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
        { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
    ]);
    let old_view = spec(old);
    let new_view = spec(new);
    let old_evidence = BTreeMap::from([(
        "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
        element("cited", "src/server.rs", 12),
    )]);
    let new_evidence = BTreeMap::from([
        (
            "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
            element("cited", "src/server.rs", 14),
        ),
        (
            "/paths/GET ~1users~1{id}/parameters/1".to_owned(),
            element("cited", "src/server.rs", 15),
        ),
    ]);
    let mut diff = native_diff(&old_view, &new_view);
    for change in &mut diff.changes {
        attach_evidence(change, &old_evidence, &new_evidence, &old_view, &new_view);
    }
    let added = diff
        .changes
        .iter()
        .find(|change| change.kind == "parameter_added")
        .expect("parameter added");
    assert_eq!(added.pointer, "/paths/GET ~1users~1{id}/parameters/0");
    assert!(added.evidence_before.is_none(), "{added:?}");
    assert_eq!(
        added
            .evidence_after
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(14)
    );
    let changed = diff
        .changes
        .iter()
        .find(|change| change.kind == "parameter_type_changed")
        .expect("id type changed");
    assert_eq!(changed.pointer, "/paths/GET ~1users~1{id}/parameters/1");
    assert_eq!(
        changed
            .evidence_before
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(12)
    );
    assert_eq!(
        changed
            .evidence_after
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(15)
    );
}

#[test]
fn vimanam_parameter_index_shift_uses_per_side_pointers() {
    let old = base_spec();
    let mut new = base_spec();
    new["paths"]["/users/{id}"]["get"]["parameters"] = json!([
        { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
        { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
    ]);
    let old_view = spec(old);
    let new_view = spec(new);
    let document: VimanamDiffDocument = serde_json::from_value(json!({
        "schema_version": 2,
        "changes": [
            {
                "id": "vc2_added",
                "kind": "argument_added",
                "severity": "breaking",
                "native": { "method": "GET", "path": "/users/{id}", "parameter_in": "query", "status": null, "pointer": "" },
                "details": { "name": "verbose", "location": "query", "required": true }
            },
            {
                "id": "vc2_changed",
                "kind": "argument_changed",
                "severity": "breaking",
                "native": { "method": "GET", "path": "/users/{id}", "parameter_in": "path", "status": null, "pointer": "" },
                "details": { "name": "id", "location": "path", "required": true }
            }
        ]
    }))
    .expect("document");
    let mut changes = map_vimanam_changes(&document, &old_view, &new_view);
    let old_evidence = BTreeMap::from([(
        "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
        element("cited", "src/server.rs", 12),
    )]);
    let new_evidence = BTreeMap::from([
        (
            "/paths/GET ~1users~1{id}/parameters/0".to_owned(),
            element("cited", "src/server.rs", 14),
        ),
        (
            "/paths/GET ~1users~1{id}/parameters/1".to_owned(),
            element("cited", "src/server.rs", 15),
        ),
    ]);
    for change in &mut changes {
        attach_evidence(change, &old_evidence, &new_evidence, &old_view, &new_view);
    }
    let added = changes
        .iter()
        .find(|change| change.kind == "argument_added")
        .expect("argument added");
    assert_eq!(added.pointer, "/paths/GET ~1users~1{id}/parameters/0");
    assert!(added.evidence_before.is_none(), "{added:?}");
    assert_eq!(
        added
            .evidence_after
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(14)
    );
    let changed = changes
        .iter()
        .find(|change| change.kind == "argument_changed")
        .expect("argument changed");
    assert_eq!(changed.pointer, "/paths/GET ~1users~1{id}/parameters/1");
    assert_eq!(
        changed
            .evidence_before
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(12)
    );
    assert_eq!(
        changed
            .evidence_after
            .as_ref()
            .and_then(|evidence| evidence.citation.as_ref())
            .map(|citation| citation.start_line),
        Some(15)
    );
}

#[test]
fn affected_operations_follow_component_refs_transitively() {
    let mut old = base_spec();
    old["components"]["schemas"]["Address"] = json!({
        "type": "object",
        "properties": { "street": { "type": "string" } }
    });
    old["components"]["schemas"]["User"]["properties"]["address"] =
        json!({ "$ref": "#/components/schemas/Address" });
    let mut new = old.clone();
    new["components"]["schemas"]
        .as_object_mut()
        .expect("schemas")
        .remove("Address");

    let old_view = spec(old);
    let new_view = spec(new);
    assert!(
        old_view
            .schema_uses
            .get("Address")
            .is_some_and(|uses| uses.len() == 2),
        "{:?}",
        old_view.schema_uses
    );
    let diff = native_diff(&old_view, &new_view);
    let removed = diff
        .changes
        .iter()
        .find(|change| {
            change.kind == "schema_removed" && change.pointer == "/components/schemas/Address"
        })
        .expect("Address removed");
    assert_eq!(removed.severity, Severity::Breaking, "{removed:?}");
    assert_eq!(
        removed.affected_operations,
        vec!["GET /users".to_owned(), "GET /users/{id}".to_owned()]
    );
}

#[test]
fn operation_move_requires_the_same_method() {
    let old = json!({
        "paths": {
            "/v1/users": { "get": { "operationId": "same", "responses": {} } }
        }
    });
    let new = json!({
        "paths": {
            "/v2/users": { "post": { "operationId": "same", "responses": {} } }
        }
    });
    let diff = native_diff(&spec(old), &spec(new));
    assert!(
        !diff
            .changes
            .iter()
            .any(|change| change.kind == "operation_moved"),
        "{:?}",
        diff.changes
    );
    assert!(
        diff.changes
            .iter()
            .any(|change| change.kind == "operation_removed")
    );
    assert!(
        diff.changes
            .iter()
            .any(|change| change.kind == "operation_added")
    );
}

#[test]
fn moved_operation_still_reports_internal_changes() {
    let old = json!({
        "paths": {
            "/v1/users": {
                "get": {
                    "operationId": "same",
                    "parameters": [
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                    ],
                    "responses": {}
                }
            }
        }
    });
    let new = json!({
        "paths": {
            "/v2/users": {
                "get": {
                    "operationId": "same",
                    "parameters": [
                        { "name": "id", "in": "path", "required": true, "schema": { "type": "integer" } }
                    ],
                    "responses": {}
                }
            }
        }
    });
    let diff = native_diff(&spec(old), &spec(new));
    let moved = diff
        .changes
        .iter()
        .find(|change| change.kind == "operation_moved")
        .expect("moved");
    assert_eq!(moved.severity, Severity::Breaking);
    let changed = diff
        .changes
        .iter()
        .find(|change| change.kind == "parameter_type_changed")
        .expect("internal change");
    assert_eq!(changed.pointer, "/paths/GET ~1v2~1users/parameters/0");
    assert_eq!(
        changed.pointer_before.as_deref(),
        Some("/paths/GET ~1v1~1users/parameters/0")
    );
    assert_eq!(diff.operations.changed, 1);
}

#[test]
fn vimanam_contract_version_is_validated() {
    let v1 = br#"{"schema_version":1,"changes":[]}"#;
    let err = parse_vimanam_diff(v1).expect_err("v1 rejected");
    assert!(err.contains("expected 2"), "{err}");
    let missing = br#"{"changes":[]}"#;
    assert!(parse_vimanam_diff(missing).is_err());
    let v2 = br#"{"schema_version":2,"changes":[]}"#;
    assert!(parse_vimanam_diff(v2).is_ok());
}

#[test]
fn rename_equivalence_ignores_unordered_required_and_enum() {
    let old = json!({
        "type": "object",
        "required": ["a", "b"],
        "properties": {
            "a": { "type": "string", "enum": ["x", "y"] },
            "b": { "type": "integer" }
        }
    });
    let new = json!({
        "type": "object",
        "required": ["b", "a"],
        "properties": {
            "a": { "type": "string", "enum": ["y", "x"] },
            "b": { "type": "integer" }
        }
    });
    assert!(schemas_equivalent(&Value::Null, &Value::Null, &old, &new));
}

#[test]
fn deep_nesting_stops_at_the_cap_with_a_review_change() {
    let mut schema = json!({ "type": "string" });
    for index in (0..40).rev() {
        schema = json!({
            "type": "object",
            "properties": { format!("p{index}"): schema }
        });
    }
    let document = json!({
        "paths": {},
        "components": { "schemas": { "Deep": schema } }
    });
    let view = spec(document);
    let diff = native_diff(&view, &view);
    assert!(
        diff.changes
            .iter()
            .any(|change| change.kind == "schema_nesting_limit"
                && change.severity == Severity::Review),
        "{:?}",
        diff.changes
            .iter()
            .map(|change| &change.kind)
            .collect::<Vec<_>>()
    );
}
