use serde_json::json;

use super::*;

fn expected() -> Value {
    json!({
        "openapi": "3.1.0",
        "paths": {
            "/runs": {
                "get": {
                    "parameters": [
                        {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer"}}
                    ],
                    "responses": {"200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Run"}}}}}
                },
                "post": {
                    "security": [{"bearerAuth": []}],
                    "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/CreateRun"}}}},
                    "responses": {"201": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Run"}}}}}
                }
            },
            "/runs/{id}": {
                "get": {
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                    ],
                    "responses": {"200": {}, "404": {}}
                }
            }
        },
        "components": {
            "schemas": {
                "Run": {
                    "type": "object",
                    "required": ["id"],
                    "properties": {"id": {"type": "string"}, "seed": {"type": "integer"}}
                },
                "CreateRun": {
                    "type": "object",
                    "required": ["name"],
                    "properties": {"name": {"type": "string"}}
                }
            },
            "securitySchemes": {"bearerAuth": {"type": "http", "scheme": "bearer"}}
        }
    })
}

fn actual_perfect() -> Value {
    json!({
        "openapi": "3.1.0",
        "paths": {
            "/runs": {
                "get": {
                    "parameters": [
                        {"name": "limit", "in": "query", "required": false, "schema": {"type": "integer"}}
                    ],
                    "responses": {"200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Run"}}}}}
                },
                "post": {
                    "security": [{"bearerAuth": []}],
                    "requestBody": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/CreateRun"}}}},
                    "responses": {"201": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Run"}}}}}
                }
            },
            "/runs/{id}": {
                "get": {
                    "parameters": [
                        {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                    ],
                    "responses": {"200": {}, "404": {}}
                }
            }
        },
        "components": {
            "schemas": {
                "Run": {
                    "type": "object",
                    "required": ["id"],
                    "properties": {"id": {"type": "string"}, "seed": {"type": "integer"}}
                },
                "CreateRun": {
                    "type": "object",
                    "required": ["name"],
                    "properties": {"name": {"type": "string"}}
                }
            },
            "securitySchemes": {"bearerAuth": {"type": "http", "scheme": "bearer"}}
        }
    })
}

#[test]
fn perfect_match_scores_one() {
    let score = score(&actual_perfect(), &expected(), None);
    assert_eq!(score.operations.expected, 3);
    assert_eq!(score.operations.matched, 3);
    assert!((score.operations.precision() - 1.0).abs() < f64::EPSILON);
    assert!((score.operations.recall() - 1.0).abs() < f64::EPSILON);
    assert_eq!(score.parameters.matched, 2);
    assert_eq!(score.parameter_required.checked, 2);
    assert_eq!(score.parameter_required.agreed, 2);
    assert_eq!(score.responses.matched, 4);
    assert_eq!(score.schemas.matched, 2);
    assert_eq!(score.schema_properties.matched, 3);
    assert_eq!(score.security.matched, 1);
    assert_eq!(score.security_schemes.matched, 1);
    assert_eq!(score.request_bodies.matched, 1);
    assert_eq!(score.request_body_shapes.checked, 1);
    assert_eq!(score.request_body_shapes.agreed, 1);
    assert_eq!(score.response_bodies.checked, 2);
    assert_eq!(score.response_bodies.agreed, 2);
    assert!((score.mean_f1() - 1.0).abs() < f64::EPSILON);
}

#[test]
fn path_spellings_normalize_for_operation_identity() {
    assert_eq!(normalize_path("/runs/:id"), "/runs/{}");
    assert_eq!(normalize_path("/runs/{id}"), "/runs/{}");
    assert_eq!(normalize_path(r"/raw/{id:\d+}"), "/raw/{}");
    assert_eq!(normalize_path("/runs/"), "/runs/");
    let mut actual = actual_perfect();
    actual["paths"]["/runs/:id"] = actual["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/runs/{id}")
        .unwrap();
    let score = score(&actual, &expected(), None);
    assert_eq!(score.operations.matched, 3);
    // The parameter name still matches because the template name is kept.
    assert_eq!(score.parameters.matched, 2);
}

#[test]
fn missing_and_extra_operations_move_precision_and_recall() {
    let mut actual = actual_perfect();
    actual["paths"]
        .as_object_mut()
        .unwrap()
        .remove("/runs/{id}");
    actual["paths"]["/health"] = json!({"get": {"responses": {"200": {}}}});
    let score = score(&actual, &expected(), None);
    assert_eq!(score.operations.expected, 3);
    assert_eq!(score.operations.actual, 3);
    assert_eq!(score.operations.matched, 2);
    assert_eq!(score.operations.missing, ["GET /runs/{}"]);
    assert_eq!(score.operations.extra, ["GET /health"]);
    assert!(score.operations.precision() < 1.0);
    assert!(score.operations.recall() < 1.0);
    // The missing operation's parameter and responses count as missing.
    assert_eq!(score.parameters.expected, 2);
    assert_eq!(score.parameters.matched, 1);
    assert_eq!(score.responses.expected, 4);
    assert_eq!(score.responses.matched, 2);
}

#[test]
fn parameter_type_and_requiredness_mismatches_are_reported() {
    let mut actual = actual_perfect();
    actual["paths"]["/runs"]["get"]["parameters"][0]["schema"]["type"] = json!("string");
    actual["paths"]["/runs"]["get"]["parameters"][0]["required"] = json!(true);
    let score = score(&actual, &expected(), None);
    assert_eq!(score.parameters.matched, 2);
    assert_eq!(score.parameter_types.checked, 2);
    assert_eq!(score.parameter_types.agreed, 1);
    assert!(score.parameter_types.mismatches[0].contains("limit"));
    assert_eq!(score.parameter_required.checked, 2);
    assert_eq!(score.parameter_required.agreed, 1);
}

#[test]
fn response_status_sets_are_compared() {
    let mut actual = actual_perfect();
    actual["paths"]["/runs/{id}"]["get"]["responses"]
        .as_object_mut()
        .unwrap()
        .remove("404");
    actual["paths"]["/runs"]["get"]["responses"]["500"] = json!({});
    let score = score(&actual, &expected(), None);
    assert_eq!(score.responses.expected, 4);
    assert_eq!(score.responses.actual, 4);
    assert_eq!(score.responses.matched, 3);
    assert_eq!(score.responses.missing, ["GET /runs/{} :: 404"]);
    assert_eq!(score.responses.extra, ["GET /runs :: 500"]);
}

#[test]
fn response_body_shapes_are_compared() {
    let mut actual = actual_perfect();
    // Nasca can express an object $ref but not an array wrapper: the
    // expected array-of-Run response is emitted as a bare Run object.
    actual["paths"]["/runs"]["get"]["responses"]["200"]["content"]["application/json"]["schema"] =
        json!({"$ref": "#/components/schemas/Run"});
    let mut expected = expected();
    expected["paths"]["/runs"]["get"]["responses"]["200"]["content"]["application/json"]["schema"] =
        json!({"type": "array", "items": {"$ref": "#/components/schemas/Run"}});
    let score = score(&actual, &expected, None);
    assert_eq!(score.response_bodies.checked, 2);
    assert_eq!(score.response_bodies.agreed, 1);
    assert!(score.response_bodies.mismatches[0].contains("array<ref:Run>"));
}

#[test]
fn schema_property_presence_type_and_requiredness_are_compared() {
    let mut actual = actual_perfect();
    actual["components"]["schemas"]["Run"]["properties"]["seed"] = json!({"type": "string"});
    actual["components"]["schemas"]["Run"]["properties"]
        .as_object_mut()
        .unwrap()
        .remove("id");
    actual["components"]["schemas"]["Run"]["properties"]["extra"] = json!({"type": "boolean"});
    actual["components"]["schemas"]["Run"]["required"] = json!([]);
    let score = score(&actual, &expected(), None);
    assert_eq!(score.schema_properties.expected, 3);
    assert_eq!(score.schema_properties.actual, 3);
    assert_eq!(score.schema_properties.matched, 2);
    assert_eq!(score.schema_properties.missing, ["Run.id"]);
    assert_eq!(score.schema_properties.extra, ["Run.extra"]);
    assert_eq!(score.schema_property_types.checked, 2);
    assert_eq!(score.schema_property_types.agreed, 1);
    assert_eq!(score.schema_property_required.checked, 2);
    assert_eq!(score.schema_property_required.agreed, 2);
}

#[test]
fn nested_properties_are_compared_recursively() {
    let expected = json!({
        "components": {"schemas": {"Owner": {
            "type": "object",
            "required": ["id"],
            "properties": {"id": {"type": "string"}, "pet": {
                "type": "object",
                "properties": {"name": {"type": "string"}}
            }}
        }}}
    });
    let actual = json!({
        "components": {"schemas": {"Owner": {
            "type": "object",
            "required": ["id"],
            "properties": {"id": {"type": "string"}, "pet": {
                "type": "object",
                "properties": {"name": {"type": "integer"}}
            }}
        }}}
    });
    let score = score(&actual, &expected, None);
    assert_eq!(score.schema_properties.matched, 3);
    assert_eq!(score.schema_property_types.checked, 3);
    assert_eq!(score.schema_property_types.agreed, 2);
    assert!(score.schema_property_types.mismatches[0].contains("Owner.pet.name"));
}

#[test]
fn security_requirements_and_schemes_are_compared() {
    let mut actual = actual_perfect();
    actual["paths"]["/runs"]["post"]
        .as_object_mut()
        .unwrap()
        .remove("security");
    actual["components"]["securitySchemes"] = json!({"apiKey": {"type": "apiKey"}});
    let score = score(&actual, &expected(), None);
    assert_eq!(score.security.expected, 1);
    assert_eq!(score.security.matched, 0);
    assert_eq!(score.security.missing, ["POST /runs :: {bearerAuth}"]);
    assert_eq!(score.security_schemes.matched, 0);
}

#[test]
fn evidence_coverage_counts_expected_pointers() {
    let evidence = json!({
        "elements": {
            "/paths/GET ~1runs": {"evidence": "cited"},
            "/paths/POST ~1runs": {"evidence": "cited"},
            "/paths/GET ~1runs~1{id}": {"evidence": "cited"},
            "/components/schemas/Run": {"evidence": "static"},
            "/components/schemas/Run/properties/id": {"evidence": "static"},
            "/components/schemas/CreateRun": {"evidence": "static"},
            "/components/schemas/CreateRun/properties/name": {"evidence": "static"}
        }
    });
    let score = score(&actual_perfect(), &expected(), Some(&evidence));
    // 3 operations + 4 responses + 2 schemas + 3 properties = 12 expected.
    assert_eq!(score.evidence.expected, 12);
    assert_eq!(score.evidence.covered, 7);
    assert_eq!(score.evidence.grades["cited"], 3);
    assert_eq!(score.evidence.grades["static"], 4);
    assert!(score.evidence.coverage() < 1.0);
}

#[test]
fn merge_sums_counts_and_rates_stay_derived() {
    let mut total = AccuracyScore::default();
    total.merge(&score(&actual_perfect(), &expected(), None));
    total.merge(&score(&actual_perfect(), &expected(), None));
    assert_eq!(total.operations.expected, 6);
    assert_eq!(total.operations.matched, 6);
    assert!((total.operations.recall() - 1.0).abs() < f64::EPSILON);
    assert_eq!(total.schema_properties.expected, 6);
}

#[test]
fn markdown_table_has_a_row_per_case_and_an_aggregate() {
    let table = markdown_table(&[CaseScore {
        case: "fixture".to_owned(),
        score: score(&actual_perfect(), &expected(), None),
    }]);
    assert!(table.contains("| fixture |"));
    assert!(table.contains("| aggregate |"));
    assert_eq!(table.lines().count(), 4);
}

#[test]
fn markdown_row_renders_vacuous_metrics_as_na() {
    let full = score(
        &actual_perfect(),
        &expected(),
        Some(&json!({"elements": {}})),
    );
    assert!(!full.markdown_row("full").contains("n/a"));

    let sparse = score(
        &json!({"paths": {"/a": {"get": {"responses": {"200": {}}}}}}),
        &json!({"paths": {"/a": {"get": {"responses": {"200": {}}}}}}),
        None,
    );
    let row = sparse.markdown_row("sparse");
    // Params, request bodies, schemas, properties, security, and
    // evidence have no data in this contract.
    assert_eq!(row.matches("n/a").count(), 6, "{row}");
}

#[test]
fn vacuous_metrics_are_skipped_in_mean_f1() {
    let partial = AccuracyScore {
        operations: MatchScore {
            expected: 2,
            actual: 2,
            matched: 1,
            ..MatchScore::default()
        },
        ..AccuracyScore::default()
    };
    let operations_f1 = partial.operations.f1();
    assert!(operations_f1 < 1.0);
    // Security and every other metric are empty and must not average a
    // vacuous 1.0 into the mean.
    assert!((partial.mean_f1() - operations_f1).abs() < f64::EPSILON);
    assert_eq!(AccuracyScore::default().mean_f1(), 0.0);
}

#[test]
fn duplicate_normalized_operations_match_one_to_one() {
    // `/runs/{id}` and `/runs/{run_id}` normalize to the same operation key.
    let expected = json!({"paths": {
        "/runs/{id}": {"get": {"responses": {"200": {}}}},
        "/runs/{run_id}": {"get": {"responses": {"200": {}}}}
    }});
    let actual = json!({"paths": {
        "/runs/{id}": {"get": {"responses": {"200": {}}}}
    }});
    let result = score(&actual, &expected, None);
    assert_eq!(result.operations.expected, 2);
    assert_eq!(result.operations.actual, 1);
    assert_eq!(result.operations.matched, 1);
    assert_eq!(result.operations.missing, ["GET /runs/{}"]);
    assert!(result.operations.recall() < 1.0);

    // Both templates present on both sides: two matches, no misses.
    let both = json!({"paths": {
        "/runs/{id}": {"get": {"responses": {"200": {}}}},
        "/runs/{run_id}": {"get": {"responses": {"200": {}}}}
    }});
    let result = score(&both, &expected, None);
    assert_eq!(result.operations.matched, 2);
    assert!(result.operations.missing.is_empty());
}

#[test]
fn path_item_parameters_merge_with_operation_parameters() {
    // `limit` is declared at both levels with the same (in, name): the
    // operation-level declaration wins and is counted once, next to the
    // path-item `trace`.
    let expected = json!({"paths": {"/runs": {
        "parameters": [
            {"name": "limit", "in": "query", "schema": {"type": "integer"}},
            {"name": "trace", "in": "header", "schema": {"type": "string"}}
        ],
        "get": {
            "parameters": [{"name": "limit", "in": "query", "required": false, "schema": {"type": "string"}}],
            "responses": {"200": {}}
        }
    }}});
    let mut actual = expected.clone();
    let result = score(&actual, &expected, None);
    assert_eq!(result.parameters.expected, 2);
    assert_eq!(result.parameters.matched, 2);
    assert_eq!(result.parameter_types.checked, 2);
    assert_eq!(result.parameter_types.agreed, 2);

    // The merged parameter carries the operation-level type (string): a
    // stale path-item type (integer) on the actual side is a type
    // disagreement, not a duplicate parameter.
    actual["paths"]["/runs"]["get"]["parameters"][0]["schema"]["type"] = json!("integer");
    let result = score(&actual, &expected, None);
    assert_eq!(result.parameters.expected, 2);
    assert_eq!(result.parameters.matched, 2);
    assert_eq!(result.parameter_types.checked, 2);
    assert_eq!(result.parameter_types.agreed, 1);
}

#[test]
fn operations_beside_and_behind_a_path_item_reference_count() {
    let get = json!({"responses": {"200": {}}});
    let actual = json!({
        "paths": {"/runs": {"$ref": "#/components/pathItems/Runs", "get": get}},
        "components": {"pathItems": {"Runs": {
            "parameters": [{"name": "trace", "in": "header", "schema": {"type": "string"}}],
            "post": get,
        }}},
    });
    let item = json!({
        "parameters": [{"name": "trace", "in": "header", "schema": {"type": "string"}}],
        "get": get, "post": get,
    });
    let result = score(&actual, &json!({"paths": {"/runs": item}}), None);
    assert_eq!(
        (result.operations.expected, result.operations.matched),
        (2, 2)
    );
    assert_eq!(
        (result.parameters.expected, result.parameters.matched),
        (2, 2)
    );
}

#[test]
fn security_alternatives_are_compared_as_sets_and_fall_back_to_document() {
    // OR of two schemes is not the same as one requirement naming both.
    let expected = json!({"paths": {"/runs": {"get": {
        "security": [{"a": []}, {"b": []}],
        "responses": {"200": {}}
    }}}});
    let actual = json!({"paths": {"/runs": {"get": {
        "security": [{"a": [], "b": []}],
        "responses": {"200": {}}
    }}}});
    let result = score(&actual, &expected, None);
    assert_eq!(result.security.expected, 1);
    assert_eq!(result.security.matched, 0);
    assert_eq!(result.security.missing, ["GET /runs :: {a}|{b}"]);
    assert_eq!(result.security.extra, ["GET /runs :: {a,b}"]);

    // Document-level security applies when the operation declares none.
    let expected = json!({
        "security": [{"apiKey": []}],
        "paths": {"/runs": {"get": {"responses": {"200": {}}}}}
    });
    let mut actual = expected.clone();
    let result = score(&actual, &expected, None);
    assert_eq!(result.security.expected, 1);
    assert_eq!(result.security.matched, 1);

    // An explicit empty operation-level security overrides the document.
    actual["paths"]["/runs"]["get"]["security"] = json!([]);
    let result = score(&actual, &expected, None);
    assert_eq!(result.security.expected, 1);
    assert_eq!(result.security.matched, 0);
}

#[test]
fn request_body_presence_content_type_and_shape_are_compared() {
    // Content type is part of the shape.
    let mut actual = actual_perfect();
    actual["paths"]["/runs"]["post"]["requestBody"]["content"] = json!({
        "text/plain": {"schema": {"$ref": "#/components/schemas/CreateRun"}}
    });
    let result = score(&actual, &expected(), None);
    assert_eq!(result.request_bodies.matched, 1);
    assert_eq!(result.request_body_shapes.checked, 1);
    assert_eq!(result.request_body_shapes.agreed, 0);
    assert!(result.request_body_shapes.mismatches[0].contains("text/plain"));

    // A missing body is a presence miss.
    let mut actual = actual_perfect();
    actual["paths"]["/runs"]["post"]
        .as_object_mut()
        .unwrap()
        .remove("requestBody");
    let result = score(&actual, &expected(), None);
    assert_eq!(result.request_bodies.expected, 1);
    assert_eq!(result.request_bodies.matched, 0);
    assert_eq!(result.request_bodies.missing, ["POST /runs :: requestBody"]);
}

#[test]
fn nested_properties_are_compared_when_actual_omits_them() {
    let expected = json!({"components": {"schemas": {"Owner": {
        "type": "object",
        "properties": {"pet": {"type": "object", "properties": {"name": {"type": "string"}}}}
    }}}});
    let actual = json!({"components": {"schemas": {"Owner": {
        "type": "object",
        "properties": {"pet": {"type": "object"}}
    }}}});
    let result = score(&actual, &expected, None);
    assert_eq!(result.schema_properties.expected, 2);
    assert_eq!(result.schema_properties.actual, 1);
    assert_eq!(result.schema_properties.matched, 1);
    assert_eq!(result.schema_properties.missing, ["Owner.pet.name"]);

    // Array item schemas recurse the same way.
    let expected = json!({"components": {"schemas": {"Owner": {
        "properties": {"pets": {"type": "array", "items": {
            "type": "object",
            "properties": {"name": {"type": "string"}}
        }}}
    }}}});
    let actual = json!({"components": {"schemas": {"Owner": {
        "properties": {"pets": {"type": "array", "items": {"type": "object"}}}
    }}}});
    let result = score(&actual, &expected, None);
    assert_eq!(result.schema_properties.missing, ["Owner.pets[].name"]);
}

#[test]
fn every_metric_class_drops_when_the_actual_is_mutated() {
    let expected = expected();
    let baseline = score(&actual_perfect(), &expected, None);
    assert!((baseline.mean_f1() - 1.0).abs() < f64::EPSILON);

    type Mutation = (
        &'static str,
        Box<dyn Fn(&mut Value)>,
        fn(&AccuracyScore) -> f64,
    );
    let mutations: Vec<Mutation> = vec![
        (
            "operations",
            Box::new(|actual| {
                actual["paths"]
                    .as_object_mut()
                    .unwrap()
                    .remove("/runs/{id}");
            }),
            |score| score.operations.f1(),
        ),
        (
            "parameters",
            Box::new(|actual| actual["paths"]["/runs"]["get"]["parameters"] = json!([])),
            |score| score.parameters.f1(),
        ),
        (
            "request bodies",
            Box::new(|actual| {
                actual["paths"]["/runs"]["post"]
                    .as_object_mut()
                    .unwrap()
                    .remove("requestBody");
            }),
            |score| score.request_bodies.f1(),
        ),
        (
            "responses",
            Box::new(|actual| {
                actual["paths"]["/runs/{id}"]["get"]["responses"]
                    .as_object_mut()
                    .unwrap()
                    .remove("404");
            }),
            |score| score.responses.f1(),
        ),
        (
            "schemas",
            Box::new(|actual| {
                actual["components"]["schemas"]
                    .as_object_mut()
                    .unwrap()
                    .remove("Run");
            }),
            |score| score.schemas.f1(),
        ),
        (
            "schema properties",
            Box::new(|actual| {
                actual["components"]["schemas"]["CreateRun"]["properties"]
                    .as_object_mut()
                    .unwrap()
                    .remove("name");
            }),
            |score| score.schema_properties.f1(),
        ),
        (
            "security",
            Box::new(|actual| {
                actual["paths"]["/runs"]["post"]
                    .as_object_mut()
                    .unwrap()
                    .remove("security");
            }),
            |score| score.security.f1(),
        ),
        (
            "security schemes",
            Box::new(|actual| {
                actual["components"]["securitySchemes"] = json!({});
            }),
            |score| score.security_schemes.f1(),
        ),
    ];
    // Evidence coverage is also a metric class, but it needs the evidence
    // sidecar rather than the OpenAPI document.
    let evidence = evidence_perfect(&expected);
    assert_eq!(
        score(&actual_perfect(), &expected, Some(&evidence)).mean_f1(),
        1.0
    );
    for (label, mutate, metric) in mutations {
        let mut actual = actual_perfect();
        mutate(&mut actual);
        let broken = score(&actual, &expected, Some(&evidence));
        assert!(
            metric(&broken) < 1.0,
            "{label}: deliberately broken actual did not drop the metric"
        );
    }
    let mut broken_evidence = evidence_perfect(&expected);
    broken_evidence["elements"]
        .as_object_mut()
        .unwrap()
        .remove("/paths/GET ~1runs");
    let broken = score(&actual_perfect(), &expected, Some(&broken_evidence));
    assert!(
        broken.evidence.coverage() < 1.0,
        "evidence: deliberately broken evidence did not drop coverage"
    );
}

/// Evidence sidecar covering every pointer the expected contract requires.
fn evidence_perfect(expected: &Value) -> Value {
    let mut elements = serde_json::Map::new();
    let mut insert = |pointer: String| {
        elements.insert(pointer, json!({"evidence": "cited"}));
    };
    for (path, item) in expected["paths"].as_object().expect("paths") {
        for method in ["get", "post", "put", "patch", "delete"] {
            if item.get(method).is_some() {
                insert(nasca_pointer(method, path, &[]));
                for status in item[method]["responses"]
                    .as_object()
                    .expect("responses")
                    .keys()
                {
                    insert(nasca_pointer(method, path, &["responses", status]));
                }
            }
        }
    }
    for name in expected["components"]["schemas"]
        .as_object()
        .expect("schemas")
        .keys()
    {
        insert(format!("/components/schemas/{name}"));
        for property in expected["components"]["schemas"][name]["properties"]
            .as_object()
            .expect("properties")
            .keys()
        {
            insert(format!("/components/schemas/{name}/properties/{property}"));
        }
    }
    json!({ "openapi": "3.1.0", "elements": elements })
}

fn nasca_pointer(method: &str, path: &str, suffix: &[&str]) -> String {
    let mut pointer = format!(
        "/paths/{}/{}",
        method.to_ascii_uppercase(),
        path.replace('~', "~0").replace('/', "~1")
    );
    for token in suffix {
        pointer.push('/');
        pointer.push_str(token);
    }
    pointer
}
