use super::super::*;
use super::{blueprint_route, blueprint_schema};
use serde_json::json;

#[test]
fn schema_blueprint_roundtrips_through_json() {
    let value = blueprint_schema();
    let fragment: DraftFragment =
        serde_json::from_value(value.clone()).expect("deserialize schema fragment");
    assert_eq!(fragment.kind(), FragmentKind::Schema);
    fragment.validate().expect("valid schema fragment");

    let roundtripped = serde_json::to_value(&fragment).expect("serialize schema fragment");
    assert_eq!(roundtripped, value);
}
#[test]
fn route_blueprint_roundtrips_through_json() {
    let value = blueprint_route();
    let fragment: DraftFragment =
        serde_json::from_value(value.clone()).expect("deserialize route fragment");
    assert_eq!(fragment.kind(), FragmentKind::Route);
    fragment.validate().expect("valid route fragment");

    let roundtripped = serde_json::to_value(&fragment).expect("serialize route fragment");
    assert_eq!(roundtripped, value);
}
#[test]
fn route_blueprint_fields_are_typed() {
    let fragment: DraftFragment = serde_json::from_value(blueprint_route()).expect("parse");
    let DraftFragment::Route(route) = fragment else {
        panic!("expected route fragment");
    };
    assert_eq!(route.method, Method::Post);
    assert_eq!(route.path, "/api/runs");
    assert_eq!(route.transport, Transport::Http);
    assert_eq!(route.target_key(), "POST /api/runs");
    assert_eq!(route.expected_task_id(), "route:POST /api/runs");
    assert!(route.parameters.is_empty());
    let request_body = route.request_body.expect("request body");
    assert_eq!(request_body.content_type, "application/json");
    assert_eq!(request_body.schema_ref.as_deref(), Some("CreateRunRequest"));
    assert!(!request_body.is_inline());
    let response = route.responses.get("201").expect("201 response");
    assert_eq!(response.schema_ref.as_deref(), Some("RunSummary"));
    assert!(response.headers.is_empty());
}
#[test]
fn inline_fields_roundtrip_and_require_citations() {
    let inline = json!({
        "kind": "route",
        "task_id": "route:POST /api/runs",
        "method": "POST",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": {
            "file": "sim/src/server.rs",
            "start_line": 334,
            "end_line": 334,
            "snippet": ".route(\"/api/runs\", post(post_run))"
        },
        "handler_citation": {
            "file": "sim/src/server.rs",
            "start_line": 480,
            "end_line": 480,
            "snippet": "async fn post_run(Json(req): Json<Value>)"
        },
        "parameters": [],
        "request_body": {
            "content_type": "application/json",
            "properties": {
                "seed": {
                    "schema_type": "integer",
                    "required": true,
                    "citation": {
                        "file": "sim/src/server.rs",
                        "start_line": 481,
                        "end_line": 481,
                        "snippet": "\"seed\": seed"
                    }
                }
            },
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 480,
                "end_line": 480,
                "snippet": "async fn post_run(Json(req): Json<Value>)"
            }
        },
        "responses": {
            "200": {
                "content_type": "application/json",
                "properties": {
                    "ok": {
                        "schema_type": "boolean",
                        "required": true,
                        "citation": {
                            "file": "sim/src/server.rs",
                            "start_line": 482,
                            "end_line": 482,
                            "snippet": "json!({ \"ok\": true })"
                        }
                    }
                },
                "headers": {
                    "X-Request-Id": {
                        "schema_type": "string",
                        "required": false,
                        "citation": {
                            "file": "sim/src/server.rs",
                            "start_line": 483,
                            "end_line": 483,
                            "snippet": "X-Request-Id"
                        }
                    }
                },
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 482,
                    "end_line": 482,
                    "snippet": "json!({ \"ok\": true })"
                }
            }
        }
    });
    let fragment: DraftFragment =
        serde_json::from_value(inline.clone()).expect("deserialize inline fragment");
    fragment.validate().expect("valid inline fragment");
    let DraftFragment::Route(route) = &fragment else {
        panic!("expected route");
    };
    let body = route.request_body.as_ref().expect("request body");
    assert!(body.is_inline());
    assert_eq!(body.properties["seed"].schema_type, SchemaType::Integer);
    let response = &route.responses["200"];
    assert!(response.is_inline());
    assert_eq!(response.headers.len(), 1);
    assert_eq!(
        inline_field_source_kind(),
        SourceKind::LlmDraft,
        "inline fields are verified as cited, not static"
    );
    assert_eq!(serde_json::to_value(&fragment).expect("serialize"), inline);

    // Missing citation on an inline field fails to parse.
    let mut missing_citation = inline;
    missing_citation["request_body"]["properties"]["seed"]
        .as_object_mut()
        .expect("property object")
        .remove("citation");
    assert!(serde_json::from_value::<DraftFragment>(missing_citation).is_err());
}
#[test]
fn inline_fields_alias_fields_key_is_accepted() {
    let mut value = blueprint_route();
    let request_body = value["request_body"].as_object_mut().expect("body object");
    request_body.remove("schema_ref");
    request_body.insert(
        "fields".to_owned(),
        json!({
            "seed": {
                "schema_type": "integer",
                "required": true,
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 481,
                    "end_line": 481,
                    "snippet": "\"seed\": seed"
                }
            }
        }),
    );
    let fragment: DraftFragment = serde_json::from_value(value).expect("deserialize fields alias");
    fragment.validate().expect("valid alias fragment");
    let DraftFragment::Route(route) = fragment else {
        panic!("expected route");
    };
    assert!(route.request_body.expect("body").is_inline());
}
#[test]
fn nested_schema_properties_and_array_items_roundtrip() {
    let mut value = blueprint_schema();
    value["properties"]["nested"] = json!({
        "schema_type": "object",
        "required": false,
        "citation": {
            "file": "sim/src/domain.rs",
            "start_line": 130,
            "end_line": 130,
            "snippet": "    pub nested: Nested,"
        },
        "properties": {
            "label": {
                "schema_type": "string",
                "required": true,
                "citation": {
                    "file": "sim/src/domain.rs",
                    "start_line": 131,
                    "end_line": 131,
                    "snippet": "    pub label: String,"
                }
            }
        }
    });
    value["properties"]["tags"] = json!({
        "schema_type": "array",
        "required": false,
        "citation": {
            "file": "sim/src/domain.rs",
            "start_line": 132,
            "end_line": 132,
            "snippet": "    pub tags: Vec<String>,"
        },
        "items": {
            "schema_type": "string",
            "required": false,
            "citation": {
                "file": "sim/src/domain.rs",
                "start_line": 132,
                "end_line": 132,
                "snippet": "    pub tags: Vec<String>,"
            }
        }
    });
    let fragment: DraftFragment =
        serde_json::from_value(value.clone()).expect("deserialize nested");
    fragment.validate().expect("valid nested schema");
    assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);
}
#[test]
fn all_schema_types_roundtrip_and_map_to_probe_types() {
    let all = [
        (SchemaType::String, "string", PrimType::String),
        (SchemaType::Integer, "integer", PrimType::Int),
        (SchemaType::Number, "number", PrimType::Number),
        (SchemaType::Boolean, "boolean", PrimType::Bool),
        (SchemaType::Array, "array", PrimType::Array),
        (SchemaType::Object, "object", PrimType::Object),
        (SchemaType::Null, "null", PrimType::Null),
    ];
    for (schema_type, spelling, prim) in all {
        assert_eq!(schema_type.as_str(), spelling);
        assert_eq!(SchemaType::parse(spelling).expect("parse"), schema_type);
        assert_eq!(schema_type.to_prim_type(), prim);
        assert_eq!(SchemaType::from_prim_type(prim), schema_type);
        assert_eq!(
            serde_json::to_string(&schema_type).expect("serialize"),
            format!("\"{spelling}\"")
        );
    }
    assert_eq!(
        SchemaType::parse("date"),
        Err(FragmentError::InvalidSchemaType {
            value: "date".to_owned()
        })
    );
}
#[test]
fn source_kind_mapping_roundtrips_and_rejects_unknown() {
    assert_eq!(
        SourceKind::DeterministicStatic.as_str(),
        "deterministic_static"
    );
    assert_eq!(SourceKind::LlmDraft.as_str(), "llm_draft");
    assert_eq!(
        SourceKind::parse("deterministic_static").expect("parse"),
        SourceKind::DeterministicStatic
    );
    assert_eq!(
        SourceKind::parse("llm_draft").expect("parse"),
        SourceKind::LlmDraft
    );
    assert_eq!(
        serde_json::to_string(&SourceKind::DeterministicStatic).expect("serialize"),
        "\"deterministic_static\""
    );
    assert_eq!(
        serde_json::from_str::<SourceKind>("\"llm_draft\"").expect("deserialize"),
        SourceKind::LlmDraft
    );
    assert!(SourceKind::parse("static").is_err());
    assert!(serde_json::from_str::<SourceKind>("\"static\"").is_err());
}
#[test]
fn core_enum_serde_spellings_match_contract() {
    for (method, spelling) in [
        (Method::Get, "GET"),
        (Method::Post, "POST"),
        (Method::Put, "PUT"),
        (Method::Patch, "PATCH"),
        (Method::Delete, "DELETE"),
        (Method::Head, "HEAD"),
        (Method::Options, "OPTIONS"),
    ] {
        assert_eq!(method.as_str(), spelling);
        assert_eq!(Method::parse(spelling).expect("parse"), method);
        assert_eq!(
            Method::parse(&spelling.to_ascii_lowercase()).expect("parse"),
            method
        );
        assert_eq!(
            serde_json::to_string(&method).expect("serialize"),
            format!("\"{spelling}\"")
        );
    }
    assert!(Method::parse("TRACE").is_err());

    for (transport, spelling) in [
        (Transport::Http, "http"),
        (Transport::Sse, "sse"),
        (Transport::Websocket, "websocket"),
        (Transport::StaticFallback, "static_fallback"),
    ] {
        assert_eq!(transport.as_str(), spelling);
        assert_eq!(Transport::parse(spelling).expect("parse"), transport);
        assert_eq!(
            serde_json::to_string(&transport).expect("serialize"),
            format!("\"{spelling}\"")
        );
    }
    assert!(Transport::parse("grpc").is_err());

    for (source, spelling) in [
        (DiscoverySource::AdapterStatic, "adapter_static"),
        (DiscoverySource::AgentRegistered, "agent_registered"),
    ] {
        assert_eq!(source.as_str(), spelling);
        assert_eq!(DiscoverySource::parse(spelling).expect("parse"), source);
        assert_eq!(
            serde_json::to_string(&source).expect("serialize"),
            format!("\"{spelling}\"")
        );
    }
    assert_eq!(
        DiscoverySource::parse("fallback"),
        Err(FragmentError::InvalidDiscoverySource {
            value: "fallback".to_owned()
        })
    );
}
#[test]
fn route_description_roundtrips_without_citation() {
    let mut value = blueprint_route();
    value["description"] = json!("Create a new simulation run from a seed.");
    let fragment: DraftFragment = serde_json::from_value(value.clone()).expect("deserialize");
    fragment
        .validate()
        .expect("description is valid without a citation");
    let DraftFragment::Route(route) = &fragment else {
        panic!("expected route");
    };
    assert_eq!(
        route.description.as_deref(),
        Some("Create a new simulation run from a seed.")
    );
    assert_eq!(serde_json::to_value(&fragment).expect("serialize"), value);

    // A route without a description omits the field on the wire.
    let bare = serde_json::to_value(
        serde_json::from_value::<DraftFragment>(blueprint_route()).expect("parse"),
    )
    .expect("serialize");
    assert!(
        !bare
            .as_object()
            .expect("object")
            .contains_key("description")
    );

    // Empty/whitespace description is rejected by validation.
    let mut empty = blueprint_route();
    empty["description"] = json!("   ");
    let fragment: DraftFragment = serde_json::from_value(empty).expect("parse");
    assert!(matches!(
        fragment.validate(),
        Err(FragmentError::MissingField { ref field, .. }) if field == "description"
    ));
}
