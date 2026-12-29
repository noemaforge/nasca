use super::super::*;
use super::{blueprint_route, blueprint_schema};
use serde_json::json;

#[test]
fn schema_ref_and_inline_properties_are_mutually_exclusive() {
    // Request body with both schema_ref and inline properties fails.
    let mut value = blueprint_route();
    value["request_body"]["properties"] = json!({
        "seed": {
            "schema_type": "integer",
            "required": true,
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 482,
                "end_line": 482,
                "snippet": "\"seed\": seed"
            }
        }
    });
    let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "request_body"
    ));

    // Response with both schema_ref and inline properties fails.
    let mut value = blueprint_route();
    value["responses"]["201"]["properties"] = json!({
        "id": {
            "schema_type": "string",
            "required": true,
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 505,
                "end_line": 505,
                "snippet": "summary.id"
            }
        }
    });
    let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "responses.201"
    ));
}
#[test]
fn a_list_response_has_entries_and_no_other_schema() {
    let citation = blueprint_route()["responses"]["201"]["citation"].clone();
    let list = |items: serde_json::Value| {
        let mut value = blueprint_route();
        let response = value["responses"]["201"].as_object_mut().expect("response");
        response.remove("schema_ref");
        response.insert("items".to_owned(), items);
        value
    };
    let validate = |value: serde_json::Value| {
        let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
        fragment.validate()
    };
    let shared = json!({"schema_type": "object", "schema_ref": "Run", "citation": citation});
    let nested = json!({"schema_type": "array", "items": shared, "citation": citation});
    for items in [&shared, &nested] {
        let value = list(items.clone());
        validate(value.clone()).expect("valid list");
        let DraftFragment::Route(route) = serde_json::from_value(value).expect("parse") else {
            panic!("expected route");
        };
        let response = &route.responses["201"];
        assert!(response.has_schema());
        assert_eq!(response.schema_name(), Some("Run"));
        let again = serde_json::to_value(response).expect("serialize");
        assert_eq!(again["items"]["citation"], citation);
    }

    for (key, other) in [
        ("schema_ref", json!("Run")),
        (
            "properties",
            json!({"id": {"schema_type": "string", "citation": citation}}),
        ),
    ] {
        let mut value = list(shared.clone());
        value["responses"]["201"][key] = other;
        assert!(matches!(
            validate(value),
            Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "responses.201"
        ));
    }

    // Entries have no name that a citation of a constraint could show.
    let bound = json!({"schema_type": "string", "citation": citation,
                       "max_length": {"value": 200, "citation": citation}});
    let nested = json!({"schema_type": "array", "items": bound, "citation": citation});
    for items in [bound, nested] {
        assert!(matches!(
            validate(list(items)),
            Err(FragmentError::InvalidConstraint { ref pointer, .. })
                if pointer.starts_with("responses.201.items")
        ));
    }
}
#[test]
fn a_list_request_body_has_entries_and_no_other_schema() {
    let citation = blueprint_route()["request_body"]["citation"].clone();
    let list = |items: serde_json::Value| {
        let mut value = blueprint_route();
        let body = value["request_body"].as_object_mut().expect("request_body");
        body.remove("schema_ref");
        body.insert("items".to_owned(), items);
        value
    };
    let validate = |value: serde_json::Value| {
        let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
        fragment.validate()
    };
    let shared = json!({"schema_type": "object", "schema_ref": "Run", "citation": citation});
    let nested = json!({"schema_type": "array", "items": shared, "citation": citation});
    for items in [&shared, &nested] {
        let value = list(items.clone());
        validate(value.clone()).expect("valid list request body");
        let DraftFragment::Route(route) = serde_json::from_value(value).expect("parse") else {
            panic!("expected route");
        };
        let body = route.request_body.as_ref().expect("request_body");
        assert!(body.has_schema());
        assert_eq!(body.schema_name(), Some("Run"));
        let again = serde_json::to_value(body).expect("serialize");
        assert_eq!(again["items"]["citation"], citation);
    }

    for (key, other) in [
        ("schema_ref", json!("Run")),
        (
            "properties",
            json!({"id": {"schema_type": "string", "citation": citation}}),
        ),
    ] {
        let mut value = list(shared.clone());
        value["request_body"][key] = other;
        assert!(matches!(
            validate(value),
            Err(FragmentError::ConflictingBodySchema { ref pointer }) if pointer == "request_body"
        ));
    }

    let bound = json!({"schema_type": "string", "citation": citation,
                       "max_length": {"value": 200, "citation": citation}});
    let nested = json!({"schema_type": "array", "items": bound, "citation": citation});
    for items in [bound, nested] {
        assert!(matches!(
            validate(list(items)),
            Err(FragmentError::InvalidConstraint { ref pointer, .. })
                if pointer.starts_with("request_body.items")
        ));
    }
}
#[test]
fn request_body_required_defaults_false_and_roundtrips_true() {
    let value = blueprint_route();
    assert!(value["request_body"].get("required").is_none());
    let fragment: DraftFragment =
        serde_json::from_value(value.clone()).expect("deserialize legacy fragment");
    fragment.validate().expect("valid legacy fragment");
    let DraftFragment::Route(route) = &fragment else {
        panic!("expected route");
    };
    assert!(!route.request_body.as_ref().expect("body").required);
    let serialized = serde_json::to_value(&fragment).expect("serialize");
    assert!(serialized["request_body"].get("required").is_none());

    let mut required = value;
    required["request_body"]["required"] = json!(true);
    let fragment: DraftFragment =
        serde_json::from_value(required.clone()).expect("deserialize required body");
    fragment.validate().expect("valid required body");
    let DraftFragment::Route(route) = &fragment else {
        panic!("expected route");
    };
    assert!(route.request_body.as_ref().expect("body").required);
    assert_eq!(
        serde_json::to_value(&fragment).expect("serialize"),
        required
    );

    let mut invalid = required;
    invalid["request_body"]["required"] = json!("yes");
    assert!(serde_json::from_value::<DraftFragment>(invalid).is_err());
}
#[test]
fn property_schema_ref_rejects_dropped_siblings_and_requires_schema_type() {
    let mut base = blueprint_schema();
    base["properties"]["child"] = json!({
        "schema_type": "object",
        "schema_ref": "Node",
        "required": false,
        "citation": {
            "file": "sim/src/domain.rs",
            "start_line": 130,
            "end_line": 130,
            "snippet": "    pub child: Node,"
        }
    });
    let fragment: DraftFragment =
        serde_json::from_value(base.clone()).expect("parse schema_ref property");
    fragment.validate().expect("valid schema_ref property");

    let mut with_format = base.clone();
    with_format["properties"]["child"]["format"] = json!("uuid");
    let fragment: DraftFragment =
        serde_json::from_value(with_format).expect("parse format sibling");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
            if pointer == "properties.child" && field == "format"
    ));

    let mut with_nullable = base.clone();
    with_nullable["properties"]["child"]["nullable"] = json!(true);
    let fragment: DraftFragment =
        serde_json::from_value(with_nullable).expect("parse nullable sibling");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
            if pointer == "properties.child" && field == "nullable"
    ));

    let mut with_description = base.clone();
    with_description["properties"]["child"]["description"] = json!("would be dropped");
    let fragment: DraftFragment =
        serde_json::from_value(with_description).expect("parse description sibling");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
            if pointer == "properties.child" && field == "description"
    ));

    // schema_type remains required even when schema_ref is present.
    let mut missing_type = base;
    missing_type["properties"]["child"]
        .as_object_mut()
        .expect("property object")
        .remove("schema_type");
    assert!(serde_json::from_value::<DraftFragment>(missing_type).is_err());
}
#[test]
fn security_header_name_is_optional_and_validated() {
    // Absent header_name is omitted on the wire (documented fallback: the
    // scheme name is used as the apiKey header name).
    let bare: DraftFragment = serde_json::from_value(blueprint_route()).expect("parse");
    let serialized = serde_json::to_value(&bare).expect("serialize");
    assert!(serialized["security"].get("header_name").is_none());

    // Present header_name roundtrips and validates.
    let mut value = blueprint_route();
    value["security"]["scheme"] = json!("api_key");
    value["security"]["name"] = json!("operatorKey");
    value["security"]["header_name"] = json!("X-Operator-Key");
    let fragment: DraftFragment = serde_json::from_value(value.clone()).expect("parse");
    fragment.validate().expect("valid api_key with header_name");
    assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);

    // Empty/whitespace header_name is rejected.
    let mut empty = value;
    empty["security"]["header_name"] = json!("   ");
    let fragment: DraftFragment = serde_json::from_value(empty).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingField { ref field }) if field == "security.header_name"
    ));
}
#[test]
fn parameter_location_parse_and_security_scheme_validation() {
    for (location, spelling) in [
        (ParameterLocation::Query, "query"),
        (ParameterLocation::Path, "path"),
        (ParameterLocation::Header, "header"),
        (ParameterLocation::Cookie, "cookie"),
    ] {
        assert_eq!(location.as_str(), spelling);
        assert_eq!(ParameterLocation::parse(spelling).expect("parse"), location);
    }
    assert_eq!(
        ParameterLocation::parse("body"),
        Err(FragmentError::InvalidParameterLocation {
            value: "body".to_owned()
        })
    );
    for scheme in SecurityDraft::SCHEMES {
        assert_eq!(SecurityDraft::parse_scheme(scheme).expect("scheme"), scheme);
    }
    assert_eq!(
        SecurityDraft::parse_scheme("mutual_tls"),
        Err(FragmentError::InvalidSecurityScheme {
            value: "mutual_tls".to_owned()
        })
    );

    let mut bad_scheme = blueprint_route();
    bad_scheme["security"]["scheme"] = json!("mutual_tls");
    let fragment: DraftFragment = serde_json::from_value(bad_scheme).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSecurityScheme { .. })
    ));
}
#[test]
fn validation_rejects_kind_task_id_mismatch() {
    let mut schema = blueprint_schema();
    schema["task_id"] = json!("route:POST /api/runs");
    let fragment: DraftFragment = serde_json::from_value(schema).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::KindTaskIdMismatch {
            kind: FragmentKind::Schema,
            ..
        })
    ));

    let mut route = blueprint_route();
    route["task_id"] = json!("schema:RunSummary");
    let fragment: DraftFragment = serde_json::from_value(route).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::KindTaskIdMismatch {
            kind: FragmentKind::Route,
            ..
        })
    ));

    let mut empty_suffix = blueprint_schema();
    empty_suffix["task_id"] = json!("schema:");
    let fragment: DraftFragment = serde_json::from_value(empty_suffix).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::KindTaskIdMismatch { .. })
    ));
}
#[test]
fn validation_for_task_checks_exact_task_id() {
    let fragment: DraftFragment = serde_json::from_value(blueprint_schema()).expect("parse");
    fragment
        .validate_for_task("schema:RunSummary")
        .expect("matching task");
    assert!(matches!(
        fragment.validate_for_task("schema:Other"),
        Err(FragmentError::TaskIdMismatch { .. })
    ));
}
#[test]
fn validation_ties_task_id_to_schema_name() {
    let mut schema = blueprint_schema();
    schema["name"] = json!("OtherSummary");
    let fragment: DraftFragment = serde_json::from_value(schema).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
            if expected == "schema:OtherSummary" && actual == "schema:RunSummary"
    ));
    assert!(matches!(
        fragment.validate_for_task("schema:RunSummary"),
        Err(FragmentError::TaskIdMismatch { .. })
    ));
}
#[test]
fn validation_ties_task_id_to_route_method_and_path() {
    let mut path_mismatch = blueprint_route();
    path_mismatch["path"] = json!("/api/other");
    let fragment: DraftFragment = serde_json::from_value(path_mismatch).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
            if expected == "route:POST /api/other" && actual == "route:POST /api/runs"
    ));
    assert!(matches!(
        fragment.validate_for_task("route:POST /api/runs"),
        Err(FragmentError::TaskIdMismatch { .. })
    ));

    let mut method_mismatch = blueprint_route();
    method_mismatch["method"] = json!("GET");
    let fragment: DraftFragment = serde_json::from_value(method_mismatch).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::TaskIdMismatch { ref expected, ref actual })
            if expected == "route:GET /api/runs" && actual == "route:POST /api/runs"
    ));
    assert!(matches!(
        fragment.validate_for_task("route:POST /api/runs"),
        Err(FragmentError::TaskIdMismatch { .. })
    ));
}
#[test]
fn fragment_kind_parse_reports_invalid_kind() {
    assert_eq!(
        FragmentKind::parse("schema").expect("parse schema"),
        FragmentKind::Schema
    );
    assert_eq!(
        FragmentKind::parse("route").expect("parse route"),
        FragmentKind::Route
    );
    assert_eq!(
        FragmentKind::parse("operation"),
        Err(FragmentError::InvalidKind {
            value: "operation".to_owned()
        })
    );
}
#[test]
fn invalid_contracts_are_rejected() {
    // Unknown fragment kind.
    let mut unknown_kind = blueprint_schema();
    unknown_kind["kind"] = json!("operation");
    assert!(serde_json::from_value::<DraftFragment>(unknown_kind).is_err());

    // Missing required field.
    let mut missing_name = blueprint_schema();
    missing_name.as_object_mut().expect("object").remove("name");
    assert!(serde_json::from_value::<DraftFragment>(missing_name).is_err());

    // Empty name passes serde but fails validation.
    let mut empty_name = blueprint_schema();
    empty_name["name"] = json!("");
    let fragment: DraftFragment = serde_json::from_value(empty_name).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingField { .. })
    ));

    // Invalid citation line range.
    let mut bad_range = blueprint_schema();
    bad_range["citation"]["start_line"] = json!(0);
    let fragment: DraftFragment = serde_json::from_value(bad_range).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidCitation { .. })
    ));

    // Invalid schema_type is rejected at parse time.
    let mut bad_schema_type = blueprint_schema();
    bad_schema_type["properties"]["seed"]["schema_type"] = json!("uint64");
    assert!(serde_json::from_value::<DraftFragment>(bad_schema_type).is_err());

    // Nested fields only on object schemas.
    let mut bad_nested = blueprint_schema();
    bad_nested["properties"]["id"]["properties"] = json!({
        "x": {
            "schema_type": "string",
            "required": true,
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 121,
                "end_line": 121,
                "snippet": "    pub id: String,"
            }
        }
    });
    let fragment: DraftFragment = serde_json::from_value(bad_nested).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidNestedFields { .. })
    ));

    // Invalid transport is rejected at parse time.
    let mut bad_transport = blueprint_route();
    bad_transport["transport"] = json!("grpc");
    assert!(serde_json::from_value::<DraftFragment>(bad_transport).is_err());

    // Missing handler citation.
    let mut missing_handler = blueprint_route();
    missing_handler
        .as_object_mut()
        .expect("object")
        .remove("handler_citation");
    assert!(serde_json::from_value::<DraftFragment>(missing_handler).is_err());

    // Empty responses fail validation.
    let mut empty_responses = blueprint_route();
    empty_responses["responses"] = json!({});
    let fragment: DraftFragment = serde_json::from_value(empty_responses).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::EmptyResponses)
    ));

    // Request body without schema_ref or inline fields fails validation.
    let mut bodyless = blueprint_route();
    bodyless["request_body"]
        .as_object_mut()
        .expect("body object")
        .remove("schema_ref");
    let fragment: DraftFragment = serde_json::from_value(bodyless).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingRequestBodySchema { .. })
    ));

    // Security requires its own citation.
    let mut security_missing_citation = blueprint_route();
    security_missing_citation["security"]
        .as_object_mut()
        .expect("security object")
        .remove("citation");
    assert!(serde_json::from_value::<DraftFragment>(security_missing_citation).is_err());

    // Invalid path fails validation.
    let mut bad_path = blueprint_route();
    bad_path["path"] = json!("api/runs");
    let fragment: DraftFragment = serde_json::from_value(bad_path).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidPath { .. })
    ));

    // Invalid status key fails validation.
    let mut bad_status = blueprint_route();
    let responses = bad_status["responses"]
        .as_object_mut()
        .expect("responses object");
    let response = responses.remove("201").expect("201 response");
    responses.insert("20x".to_owned(), response);
    let fragment: DraftFragment = serde_json::from_value(bad_status).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidStatus { .. })
    ));
}
#[test]
fn valid_status_keys_include_codes_default_and_ranges() {
    for status in ["200", "201", "404", "default", "2XX", "5XX"] {
        assert!(is_valid_status_key(status), "{status}");
    }
    for status in ["", "20", "999", "600", "2X", "2xx", "5xx", "abc"] {
        assert!(!is_valid_status_key(status), "{status}");
    }
}
#[test]
fn lowercase_status_ranges_are_rejected() {
    let mut route = blueprint_route();
    let responses = route["responses"]
        .as_object_mut()
        .expect("responses object");
    let response = responses.remove("201").expect("201 response");
    responses.insert("2xx".to_owned(), response);
    let fragment: DraftFragment = serde_json::from_value(route).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidStatus { ref status }) if status == "2xx"
    ));
}
#[test]
fn description_evidence_is_gated_on_verified_parent() {
    assert!(!description_allowed(false));
    assert!(description_allowed(true));
    assert_eq!(description_evidence(false), None);
    assert_eq!(description_evidence(true), Some(Evidence::Inferred));

    // Descriptions parse and validate as part of a cited parent; the gate
    // is applied when attaching evidence.
    let fragment: DraftFragment = serde_json::from_value(blueprint_schema()).expect("parse");
    let DraftFragment::Schema(schema) = fragment else {
        panic!("expected schema");
    };
    assert!(schema.description.is_some());
    assert!(schema.properties["id"].description.is_none());
}
#[test]
fn blank_parameter_pattern_is_rejected() {
    let mut value = blueprint_route();
    value["parameters"] = json!([{
        "name": "id",
        "in": "path",
        "required": true,
        "schema_type": "string",
        "pattern": "   ",
        "citation": {
            "file": "sim/src/server.rs",
            "start_line": 480,
            "end_line": 480,
            "snippet": "Path(id): Path<String>"
        }
    }]);
    let fragment: DraftFragment = serde_json::from_value(value).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingField { ref field }) if field == "parameters[0].pattern"
    ));
}
#[test]
fn cookie_api_key_and_dual_auth_validation() {
    let citation = blueprint_route()["security"]["citation"].clone();

    // Valid cookie api_key scheme (explicit in: cookie + cookie_name).
    let mut valid_cookie = blueprint_route();
    valid_cookie["security"] = json!({
        "scheme": "api_key",
        "name": "sessionCookie",
        "in": "cookie",
        "cookie_name": "identity_session",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(valid_cookie).expect("parse");
    fragment.validate().expect("valid cookie api_key");

    // Empty cookie_name rejected.
    let mut empty_cookie = blueprint_route();
    empty_cookie["security"] = json!({
        "scheme": "api_key",
        "name": "sessionCookie",
        "in": "cookie",
        "cookie_name": "   ",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(empty_cookie).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingField { ref field }) if field == "security.cookie_name"
    ));

    // Contradictory in: cookie + header_name rejected.
    let mut cookie_with_header = blueprint_route();
    cookie_with_header["security"] = json!({
        "scheme": "api_key",
        "name": "sessionCookie",
        "in": "cookie",
        "header_name": "X-Session",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(cookie_with_header).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSecurityField { ref pointer, .. }) if pointer == "security"
    ));

    // Contradictory in: header + cookie_name rejected.
    let mut header_with_cookie = blueprint_route();
    header_with_cookie["security"] = json!({
        "scheme": "api_key",
        "name": "passcode",
        "in": "header",
        "cookie_name": "passcode",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(header_with_cookie).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSecurityField { ref pointer, .. }) if pointer == "security"
    ));

    // location / cookie_name on non-api_key scheme rejected.
    let mut bearer_with_loc = blueprint_route();
    bearer_with_loc["security"] = json!({
        "scheme": "bearer",
        "name": "bearerAuth",
        "in": "cookie",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(bearer_with_loc).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSecurityField { ref pointer, .. }) if pointer == "security"
    ));

    let mut bearer_with_cookie = blueprint_route();
    bearer_with_cookie["security"] = json!({
        "scheme": "bearer",
        "name": "bearerAuth",
        "cookie_name": "identity_session",
        "citation": citation,
    });
    let fragment: DraftFragment = serde_json::from_value(bearer_with_cookie).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::InvalidSecurityField { ref pointer, .. }) if pointer == "security"
    ));

    // Valid dual-auth via security_any alias.
    let mut dual = blueprint_route();
    dual.as_object_mut().expect("obj").remove("security");
    dual["security_any"] = json!([
        {
            "scheme": "api_key",
            "name": "sessionCookie",
            "in": "cookie",
            "cookie_name": "identity_session",
            "citation": citation,
        },
        {
            "scheme": "bearer",
            "name": "bearerAuth",
            "citation": citation,
        }
    ]);
    let fragment: DraftFragment = serde_json::from_value(dual).expect("parse");
    fragment.validate().expect("valid dual-auth");
    let DraftFragment::Route(route) = &fragment else {
        panic!("expected route");
    };
    assert_eq!(route.all_security().len(), 2);

    // Duplicate scheme name across security and security_alternatives rejected.
    let mut dup = blueprint_route();
    dup["security_alternatives"] = json!([
        {
            "scheme": "bearer",
            "name": "operatorPasscode",
            "citation": citation,
        }
    ]);
    let fragment: DraftFragment = serde_json::from_value(dup).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::DuplicateSecurityScheme { ref name }) if name == "operatorPasscode"
    ));
}
