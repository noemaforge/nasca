use super::*;

#[test]
fn what_a_fingerprint_reads_of_a_path_item_covers_every_layer() {
    let schema = |name: &str| json!({"title": name});
    let parameter = |name: &str| json!([{"name": name, "in": "query", "schema": schema(name)}]);
    let contract = json!({
        "paths": {
            "/a": {"$ref": "#/components/pathItems/A", "get": {"parameters": parameter("get")}},
            "/b": {"put": {}},
        },
        "components": {"pathItems": {"A": {
            "get": {"parameters": parameter("hidden")},
            "post": {},
            "parameters": parameter("shared"),
            "x-more": {},
        }}},
    });
    let seen = seen_parts(&contract, |method, path| (method, path) == ("GET", "/a"));
    let raw = &contract["paths"]["/a"];
    let target = &contract["components"]["pathItems"]["A"];
    let same = |found: &[&Value], expected: &[&Value]| {
        found.len() == expected.len()
            && found
                .iter()
                .zip(expected)
                .all(|(a, b)| std::ptr::eq(*a, *b))
    };
    assert!(same(&seen.read, &[raw, target]));
    assert!(same(&seen.holders, &[raw]));
    assert!(same(&seen.operations, &[&raw["get"]]));
    assert!(same(
        &seen.others,
        &[&target["post"], &contract["paths"]["/b"]["put"]]
    ));
    let titles: Vec<&Value> = seen.schemas.iter().map(|schema| &schema["title"]).collect();
    assert_eq!(titles, ["get", "shared"]);
}
#[test]
fn prose_only_edit_yields_identical_fingerprint() {
    let old = base_spec();
    let mut new = base_spec();
    new["info"]["description"] = json!("Completely rewritten info prose");
    new["paths"]["/users/{id}"]["get"]["summary"] = json!("Fetch one user");
    new["paths"]["/users/{id}"]["get"]["description"] = json!("Different prose.");
    new["paths"]["/users/{id}"]["get"]["tags"] = json!(["people", "accounts"]);
    new["paths"]["/users/{id}"]["get"]["externalDocs"]["url"] = json!("https://example.org/other");
    new["paths"]["/users/{id}"]["get"]["parameters"][0]["description"] =
        json!("Changed parameter prose");
    new["paths"]["/users/{id}"]["get"]["parameters"][0]["schema"]["example"] = json!("xyz");
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["description"] = json!("changed");
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"]["X-Request-Id"]["description"] =
        json!("changed header prose");
    new["components"]["schemas"]["User"]["description"] = json!("Rewritten schema prose");
    new["components"]["schemas"]["User"]["properties"]["id"]["description"] =
        json!("rewritten property prose");
    new["components"]["schemas"]["User"]["properties"]["email"]["examples"] =
        json!(["b@example.com"]);
    new["components"]["schemas"]["User"]["properties"]["score"]["example"] = json!(5);

    let old_fp = fingerprint(&old);
    let new_fp = fingerprint(&new);
    assert_eq!(old_fp, new_fp);
    assert_eq!(
        old_fp.to_canonical_json().expect("serialize old"),
        new_fp.to_canonical_json().expect("serialize new")
    );
}
#[test]
fn format_change_yields_delta() {
    let old = base_spec();
    let mut new = base_spec();
    new["components"]["schemas"]["User"]["properties"]["id"]["format"] = json!("int64");
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    let format = deltas
        .iter()
        .find(|delta| delta.kind == "schema_format_changed")
        .expect("format delta");
    assert_eq!(format.class, FingerprintDeltaClass::Changed);
    assert_eq!(
        format.pointer,
        "/components/schemas/User/properties/id/format"
    );
    assert_eq!(format.before.as_deref(), Some("uuid"));
    assert_eq!(format.after.as_deref(), Some("int64"));
}
#[test]
fn default_and_nullable_changes_yield_deltas() {
    let old = base_spec();
    let mut new = base_spec();
    new["components"]["schemas"]["User"]["properties"]["score"]["default"] = json!(10);
    new["components"]["schemas"]["User"]["properties"]["score"]["nullable"] = json!(true);
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    assert!(deltas.iter().any(|delta| {
        delta.kind == "schema_default_changed" && delta.class == FingerprintDeltaClass::Changed
    }));
    assert!(deltas.iter().any(|delta| {
        delta.kind == "schema_nullable_changed" && delta.class == FingerprintDeltaClass::Changed
    }));
}
#[test]
fn security_scheme_in_and_name_are_structural_and_or_order_is_invariant() {
    let make_contract = |sec_order: Value, scheme_in: &str, scheme_name: &str| {
        json!({
            "openapi": "3.1.0",
            "paths": {
                "/me": {
                    "get": {
                        "security": sec_order,
                        "responses": { "200": { "description": "ok" } }
                    }
                }
            },
            "components": {
                "securitySchemes": {
                    "session": {
                        "type": "apiKey",
                        "in": scheme_in,
                        "name": scheme_name,
                        "description": "prose ignored"
                    },
                    "bearer": {
                        "type": "http",
                        "scheme": "bearer"
                    }
                }
            }
        })
    };

    let a = fingerprint(&make_contract(
        json!([{ "session": [] }, { "bearer": [] }]),
        "cookie",
        "identity_session",
    ));
    let b = fingerprint(&make_contract(
        json!([{ "bearer": [] }, { "session": [] }]),
        "cookie",
        "identity_session",
    ));
    assert_eq!(a, b);
    assert!(diff_fingerprints(&a, &b).is_empty());

    let c = fingerprint(&make_contract(
        json!([{ "session": [] }, { "bearer": [] }]),
        "header",
        "identity_session",
    ));
    assert_ne!(a, c);
    assert!(diff_fingerprints(&a, &c).iter().any(|delta| {
        delta.kind == "security_scheme_changed"
            && delta.pointer == "/components/securitySchemes/session"
    }));

    let d = fingerprint(&make_contract(
        json!([{ "session": [] }, { "bearer": [] }]),
        "cookie",
        "other_cookie",
    ));
    assert_ne!(a, d);
    assert!(diff_fingerprints(&a, &d).iter().any(|delta| {
        delta.kind == "security_scheme_changed"
            && delta.pointer == "/components/securitySchemes/session"
    }));
}
#[test]
fn serialization_is_byte_identical_across_runs() {
    let spec = base_spec();
    let first = fingerprint(&spec).to_canonical_json().expect("first");
    let second = fingerprint(&spec).to_canonical_json().expect("second");
    assert_eq!(first.as_bytes(), second.as_bytes());
}
#[test]
fn recursive_schema_input_stops_at_the_nesting_cap() {
    let mut schema = json!({ "type": "string" });
    for index in (0..48).rev() {
        schema = json!({
            "type": "object",
            "properties": { format!("p{index}"): schema }
        });
    }
    let document = json!({
        "openapi": "3.1.0",
        "paths": {},
        "components": { "schemas": { "Deep": schema } }
    });
    let fp = fingerprint(&document);
    let serialized = fp.to_canonical_json().expect("serialize deep");
    assert!(
        serialized.contains("x-fingerprint-truncated"),
        "{serialized}"
    );
    // Diffing the deeply nested fingerprint against itself terminates.
    let deltas = diff_fingerprints(&fp, &fp);
    assert!(deltas.is_empty(), "{deltas:?}");
}
#[test]
fn version_metadata_has_field_changelog() {
    let metadata = version_metadata();
    assert_eq!(metadata.version, 1);
    for field in [
        "schema.format",
        "schema.oneOf",
        "schema.const",
        "path_item_refs",
        "schema.x-fingerprint-unsupported",
        "schema.x-fingerprint-truncated-sha256",
    ] {
        assert!(
            metadata.structural_fields.contains(&field),
            "missing structural field {field}"
        );
    }
    for field in ["description", "title", "$schema", "$id", "$comment"] {
        assert!(
            metadata.prose_fields.contains(&field),
            "missing prose field {field}"
        );
    }
    let changed = changed_fields_between(1, 2);
    assert!(changed.contains("operation.deprecated"), "{changed}");
    assert!(
        !changed.contains("schema.readOnly"),
        "schema.readOnly is already retained in v1 under x-fingerprint-unsupported: {changed}"
    );
    assert_eq!(changed_fields_between(1, 1), "none");
}
#[test]
fn structural_fields_participate_in_deltas() {
    let old = base_spec();
    let mut new = base_spec();
    new["components"]["schemas"]["User"]["properties"]["id"]["pattern"] = json!("^u-");
    new["components"]["schemas"]["User"]["properties"]["score"]["maximum"] = json!(100);
    new["components"]["schemas"]["User"]["required"] = json!(["id"]);
    new["components"]["schemas"]["User"]["additionalProperties"] = json!(false);
    new["components"]["schemas"]["User"]["properties"]["tags"] =
        json!({ "type": "array", "items": { "type": "string" } });
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"]["X-Rate-Limit"] =
        json!({ "schema": { "type": "integer" } });
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"]["application/xml"] =
        json!({ "schema": { "type": "string" } });
    new["paths"]["/users/{id}"]["get"]["security"] = json!([{ "apiKey": ["read"] }]);
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    for expected in [
        "schema_pattern_changed",
        "schema_maximum_changed",
        "schema_required_changed",
        "schema_additional_properties_changed",
        "schema_property_added",
        "response_header_added",
        "media_type_added",
        "operation_security_changed",
    ] {
        assert!(
            deltas.iter().any(|delta| delta.kind == expected),
            "missing {expected}: {deltas:#?}"
        );
    }
}
#[test]
fn media_type_parameters_are_sorted_for_equivalence() {
    let mut old = base_spec();
    let mut new = base_spec();
    old["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
        "application/json; charset=utf-8; profile=a": {
            "schema": { "$ref": "#/components/schemas/User" }
        }
    });
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
        "Application/JSON; Profile=a; Charset=utf-8": {
            "schema": { "$ref": "#/components/schemas/User" }
        }
    });
    assert_eq!(fingerprint(&old), fingerprint(&new));
}
#[test]
fn unmodeled_schema_keywords_and_path_item_refs_cannot_equate() {
    let base = json!({
        "type": "object",
        "properties": {
            "value": { "type": "string" }
        }
    });
    type Mutation = fn(&mut Value);
    let cases: Vec<(&str, Mutation, &str)> = vec![
        (
            "const",
            |schema| schema["const"] = json!("new"),
            "schema_const_changed",
        ),
        (
            "oneOf",
            |schema| schema["oneOf"] = json!([{"type": "integer"}]),
            "schema_one_of_changed",
        ),
        (
            "anyOf",
            |schema| schema["anyOf"] = json!([{"type": "integer"}]),
            "schema_any_of_changed",
        ),
        (
            "allOf",
            |schema| schema["allOf"] = json!([{"type": "integer"}]),
            "schema_all_of_changed",
        ),
        (
            "not",
            |schema| schema["not"] = json!({"type": "null"}),
            "schema_not_changed",
        ),
        (
            "patternProperties",
            |schema| schema["patternProperties"] = json!({"^x": {"type": "string"}}),
            "schema_pattern_properties_changed",
        ),
        (
            "prefixItems",
            |schema| schema["prefixItems"] = json!([{"type": "string"}]),
            "schema_prefix_items_changed",
        ),
        (
            "discriminator",
            |schema| schema["discriminator"] = json!({"propertyName": "kind"}),
            "schema_discriminator_changed",
        ),
        (
            "xml",
            |schema| schema["xml"] = json!({"name": "item"}),
            "schema_xml_changed",
        ),
        (
            "unsupported",
            |schema| schema["if"] = json!({"type": "string"}),
            "schema_unsupported_keyword_changed",
        ),
    ];
    for (name, mutate, expected_kind) in cases {
        let mut old = base.clone();
        if name == "const" {
            old["const"] = json!("old");
        }
        let mut new = old.clone();
        mutate(&mut new);
        let old_doc = json!({"components": {"schemas": {"Thing": old}}});
        let new_doc = json!({"components": {"schemas": {"Thing": new}}});
        let deltas = diff_fingerprints(&fingerprint(&old_doc), &fingerprint(&new_doc));
        assert!(
            deltas.iter().any(|delta| delta.kind == expected_kind),
            "{name}: missing {expected_kind}: {deltas:#?}"
        );
    }

    let old = json!({
        "openapi": "3.1.0",
        "paths": { "/alias": { "$ref": "#/components/pathItems/A" } },
        "components": { "pathItems": {
            "A": { "get": { "operationId": "same", "responses": { "200": { "description": "ok" } } } },
            "B": { "get": { "operationId": "same", "responses": { "200": { "description": "ok" } } } }
        } }
    });
    let mut new = old.clone();
    new["paths"]["/alias"]["$ref"] = json!("#/components/pathItems/B");
    let deltas = diff_fingerprints(&fingerprint(&old), &fingerprint(&new));
    assert!(
        deltas
            .iter()
            .any(|delta| delta.kind == "path_item_ref_changed"),
        "{deltas:#?}"
    );
}
#[test]
fn depth_cap_truncation_digest_detects_hidden_drift() {
    fn deep(leaf: &str) -> Value {
        let mut schema = json!({"type": leaf});
        for index in (0..48).rev() {
            schema = json!({
                "type": "object",
                "properties": { format!("p{index}"): schema }
            });
        }
        schema
    }
    let old = json!({"components": {"schemas": {"Deep": deep("string")}}});
    let new = json!({"components": {"schemas": {"Deep": deep("integer")}}});
    let old_fp = fingerprint(&old);
    let new_fp = fingerprint(&new);
    assert_ne!(old_fp, new_fp);
    let deltas = diff_fingerprints(&old_fp, &new_fp);
    assert!(
        deltas.iter().any(|delta| {
            delta.kind == "schema_nesting_limit" || delta.kind == "schema_truncated_changed"
        }),
        "{deltas:#?}"
    );
    assert!(diff_fingerprints(&old_fp, &old_fp).is_empty());
}
#[test]
fn header_names_and_media_type_parameters_normalize() {
    let mut old = base_spec();
    let mut new = base_spec();
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"] = json!({
        "x-request-id": { "schema": { "type": "string" } }
    });
    new["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
        "Application/JSON; Charset=UTF-8": {
            "schema": { "$ref": "#/components/schemas/User" }
        }
    });
    old["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"] = json!({
        "application/json;charset=UTF-8": {
            "schema": { "$ref": "#/components/schemas/User" }
        }
    });
    assert_eq!(fingerprint(&old), fingerprint(&new));
}
#[test]
fn model_field_constants_match_structural_and_prose_fields() {
    assert_eq!(
        MODEL_STRUCTURAL_FIELD_COUNT as usize,
        STRUCTURAL_FIELDS.len()
    );
    assert_eq!(
        (MODEL_PROSE_FIELD_END - MODEL_PROSE_FIELD_START) as usize,
        PROSE_FIELDS.len()
    );
    assert_eq!(STRUCTURAL_FIELDS.first(), Some(&"paths"));
    assert_eq!(
        STRUCTURAL_FIELDS.last(),
        Some(&"schema.x-fingerprint-truncated-sha256")
    );
    assert_eq!(PROSE_FIELDS.first(), Some(&"summary"));
    assert_eq!(PROSE_FIELDS.last(), Some(&"$comment"));
    for field in 0..MODEL_STRUCTURAL_FIELD_COUNT {
        assert!(model_is_structural_field(field));
        assert!(!model_is_prose_field(field));
        let shape = [(field, 7)];
        assert_eq!(
            model_canonical_shape(&shape)[field as usize],
            Some(7),
            "structural field slot {field}"
        );
    }
    for index in 0..PROSE_FIELDS.len() {
        let field = MODEL_PROSE_FIELD_START + index as u64;
        assert!(model_is_prose_field(field));
        assert!(!model_is_structural_field(field));
        assert!(
            model_canonical_shape(&[(field, 7)])
                .iter()
                .all(Option::is_none)
        );
    }
    assert!(!model_is_prose_field(MODEL_PROSE_FIELD_END));
    assert!(!model_is_structural_field(MODEL_PROSE_FIELD_END));
}
