//! Independent JSON Schema validation of the versioned structural
//! fingerprint document (`schemas/fingerprint-v1.schema.json`, issue #138).
//!
//! Follows `tests/evidence_schema.rs`: the schema is Draft 2020-12, the Rust
//! `FingerprintDocument` is the source of truth, and validation is test-only
//! via the `jsonschema` dev-dependency.

use nasca::fingerprint::{FINGERPRINT_VERSION, fingerprint};
use serde_json::{Value, json};

const SCHEMA_JSON: &str = include_str!("../schemas/fingerprint-v1.schema.json");

fn schema() -> Value {
    serde_json::from_str(SCHEMA_JSON).expect("fingerprint-v1 schema is valid JSON")
}

fn validator() -> jsonschema::Validator {
    jsonschema::validator_for(&schema()).expect("compile fingerprint-v1 schema")
}

#[test]
fn schema_meta_validates_as_draft_2020_12() {
    jsonschema::meta::validate(&schema()).expect("fingerprint-v1 is a valid Draft 2020-12 schema");
}

fn errors(instance: &Value) -> Vec<String> {
    validator()
        .iter_errors(instance)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect()
}

fn assert_valid(instance: &Value) {
    let errors = errors(instance);
    assert!(
        errors.is_empty(),
        "fingerprint validation failed:\n{}\n{errors:#?}",
        serde_json::to_string_pretty(instance).expect("instance serializes")
    );
}

fn assert_invalid(instance: &Value, needle: &str) {
    let errors = errors(instance);
    assert!(
        !errors.is_empty(),
        "expected validation to fail with {needle:?}:\n{}",
        serde_json::to_string_pretty(instance).expect("instance serializes")
    );
    assert!(
        errors.iter().any(|error| error.contains(needle)),
        "no validation error mentions {needle:?}: {errors:#?}"
    );
}

fn fixture_contract() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Fixture", "version": "1.0.0", "description": "prose" },
        "paths": {
            "/users/{id}": {
                "get": {
                    "summary": "Get user",
                    "description": "prose",
                    "operationId": "getUser",
                    "tags": ["users"],
                    "parameters": [
                        {
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "schema": { "type": "string", "format": "uuid" }
                        }
                    ],
                    "responses": {
                        "200": {
                            "description": "ok",
                            "headers": {
                                "X-Request-Id": { "schema": { "type": "string" } }
                            },
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/User" }
                                }
                            }
                        }
                    },
                    "security": [{ "bearer": [] }]
                }
            },
            "/users": {
                "post": {
                    "operationId": "createUser",
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/User" }
                            }
                        }
                    },
                    "responses": { "201": { "description": "created" } }
                }
            }
        },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "required": ["id"],
                    "additionalProperties": false,
                    "properties": {
                        "id": { "type": "string", "format": "uuid" },
                        "role": {
                            "type": "string",
                            "enum": ["admin", "user"],
                            "default": "user"
                        },
                        "score": {
                            "type": "number",
                            "minimum": 0,
                            "maximum": 100,
                            "nullable": false
                        },
                        "tags": {
                            "type": "array",
                            "items": { "type": "string", "pattern": "^[a-z]+$" }
                        }
                    }
                }
            }
        }
    })
}

#[test]
fn fixture_fingerprint_validates_against_the_schema() {
    let document = fingerprint(&fixture_contract());
    let value = serde_json::to_value(&document).expect("fingerprint to JSON");
    assert_eq!(value["fingerprint"], FINGERPRINT_VERSION);
    assert_eq!(document.operations.len(), 2);
    assert_eq!(document.schemas.len(), 1);
    assert_valid(&value);
}

#[test]
fn fingerprint_round_trips_through_json() {
    let document = fingerprint(&fixture_contract());
    let text = document.to_canonical_json().expect("serialize");
    let back: nasca::fingerprint::FingerprintDocument =
        serde_json::from_str(&text).expect("parse fingerprint");
    assert_eq!(back, document);
    assert_valid(&serde_json::to_value(&back).expect("value"));
}

#[test]
fn invalid_fingerprints_are_rejected() {
    let base = serde_json::to_value(fingerprint(&fixture_contract())).expect("fixture value");
    let mutated = |change: &dyn Fn(&mut Value)| {
        let mut value = base.clone();
        change(&mut value);
        value
    };

    assert_invalid(
        &mutated(&|value| {
            value["fingerprint"] = json!(2);
        }),
        "fingerprint",
    );
    assert_invalid(
        &mutated(&|value| {
            value.as_object_mut().expect("object").remove("operations");
        }),
        "operations",
    );
    assert_invalid(
        &mutated(&|value| {
            value["future"] = json!(true);
        }),
        "future",
    );
    assert_invalid(
        &mutated(&|value| {
            value["operations"][0]["method"] = json!("FETCH");
        }),
        "FETCH",
    );
    assert_invalid(
        &mutated(&|value| {
            value["schemas"]["User"]["properties"]["score"]["minimum"] = json!("zero");
        }),
        "minimum",
    );
    assert_invalid(
        &mutated(&|value| {
            value["schemas"]["User"]["prose"] = json!("not structural");
        }),
        "prose",
    );
    assert_invalid(
        &mutated(&|value| {
            value["schemas"]["User"]["type"] = json!(["object", "object"]);
        }),
        "type",
    );
    assert_valid(&base);
}

#[test]
fn real_port_conformance_fixture_fingerprints_validate_against_the_schema() {
    for side in ["axum", "fastapi"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/port-conformance")
            .join(side)
            .join("openapi.yaml");
        let contract: Value =
            serde_yaml_ng::from_str(&std::fs::read_to_string(&path).expect("read fixture spec"))
                .expect("parse fixture spec");
        let document = fingerprint(&contract);
        let value = serde_json::to_value(&document).expect("fingerprint to JSON");
        assert_eq!(document.operations.len(), 3, "{side}");
        assert_eq_schemas(&document);
        assert_valid(&value);
    }
}

fn assert_eq_schemas(document: &nasca::fingerprint::FingerprintDocument) {
    assert!(
        document.schemas.contains_key("Node"),
        "{:?}",
        document.schemas.keys().collect::<Vec<_>>()
    );
    assert!(document.schemas.contains_key("NodeList"));
    assert!(document.schemas.contains_key("Error"));
}
