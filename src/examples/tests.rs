use std::path::Path;

use serde_json::json;

use super::*;
use crate::core::evidence::decide_example;

/// What becomes of `body` when the response has `schema`, beside a few shared
/// schemas: the example or the reason, and the paths in the report.
fn show(schema: &Value, body: &Value, policy: ExamplePolicy) -> (Value, Vec<String>) {
    let contract = json!({
        "paths": {"/x": {"get": {"responses": {"200": {
            "content": {"application/json": {"schema": schema}}}}}}},
        "components": {"schemas": {
            "Named": {"type": "object", "properties": {
                "id": {"type": "integer"},
                "email": {"type": "string"},
                "next": {"$ref": "#/components/schemas/Named"}}},
            "Password": {"type": "string"},
            "Loop": {"$ref": "#/components/schemas/Loop"},
        }},
    });
    let rules = Rules::load(Path::new("/nonexistent"), None).expect("rules");
    let row = CapturedExample {
        pointer: "/paths/GET ~1x/responses/200".to_owned(),
        step: "step".to_owned(),
        run: 1,
        captured_at: String::new(),
        body_json: body.to_string(),
    };
    let captured = read_captured(&contract, &rules, &[row]);
    let decision = decide_example(policy, &captured[0]);
    let shown = match &decision.outcome {
        ExampleOutcome::Merged(shown) => shown.to_json(),
        ExampleOutcome::Skipped(reason) => json!({"skipped": reason}),
    };
    let hidden = decision.hidden.iter().map(HiddenValue::of);
    (shown, hidden.map(|hidden| hidden.path).collect())
}

fn check(schema: Value, body: Value, shown: Value, hidden: &[&str]) {
    let found = show(&schema, &body, ExamplePolicy::Redact);
    assert_eq!(found.0, shown, "{schema} {body}");
    assert_eq!(found.1, hidden, "{schema} {body}");
}

fn unfit() -> Value {
    json!({"skipped": "unfit"})
}

#[test]
fn references_are_followed() {
    let named = json!({"$ref": "#/components/schemas/Named"});
    let body = json!({"id": 1, "email": "e", "next": {"email": "e", "next": {"id": 2}}});
    let shown = json!({"id": 1, "email": "[redacted:pii]",
        "next": {"email": "[redacted:pii]", "next": {"id": 2}}});
    check(
        named.clone(),
        body.clone(),
        shown.clone(),
        &["/email", "/next/email"],
    );
    check(
        json!({"type": "array", "items": named}),
        json!([body]),
        json!([shown]),
        &["/0/email", "/0/next/email"],
    );
    // A schema that is flagged by its own name.
    check(
        json!({"properties": {"current": {"$ref": "#/components/schemas/Password"}}}),
        json!({"current": "hunter2"}),
        json!({"current": "[redacted:secret]"}),
        &["/current"],
    );
    // One that is somewhere else, and one that says nothing.
    check(json!({"$ref": "other.yaml"}), json!({"a": 1}), unfit(), &[]);
    check(
        json!({"$ref": "#/components/schemas/Loop"}),
        json!({"a": 1}),
        json!({}),
        &[""],
    );
}

#[test]
fn the_keys_of_a_map_are_data() {
    let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
        "additionalProperties": {"type": "string"}});
    let body = json!({"id": 1, "alice": "x", "bob": "y"});
    check(map, body.clone(), json!({"id": 1}), &["", ""]);
    let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
        "patternProperties": {"^[a-z]+$": {}}});
    check(map, body, json!({"id": 1}), &["", ""]);
    // Something sensitive in one is not shown, but it counts.
    let map = json!({"type": "object", "properties": {"id": {"type": "integer"}},
        "additionalProperties": {"$ref": "#/components/schemas/Named"}});
    let body = json!({"id": 1, "alice": {"email": "e"}});
    assert_eq!(
        show(&map, &body, ExamplePolicy::Skip).0,
        json!({"skipped": "sensitive"})
    );
    assert_eq!(show(&map, &body, ExamplePolicy::Redact).0, json!({"id": 1}));
    // A field that a pattern is for too.
    check(
        json!({"properties": {"a": {"type": "string"}, "b": {"type": "string"}},
            "patternProperties": {"^a$": {"$ref": "#/components/schemas/Password"}}}),
        json!({"a": "x", "b": "y"}),
        json!({"a": "[redacted:secret]", "b": "y"}),
        &["/a"],
    );
}

#[test]
fn every_alternative_counts() {
    for key in ["oneOf", "anyOf", "allOf"] {
        check(
            json!({key: [
                {"type": "object", "properties": {"a": {"type": "string"}, "b": {}}},
                {"properties": {"a": {"type": "string", "format": "email"}}},
            ]}),
            json!({"a": "x", "b": [{"c": 1}], "d": 1}),
            json!({"a": "[redacted:pii]", "b": []}),
            &["/a", "/b", ""],
        );
    }
    // A number that is judged as one has to be one.
    let either = json!({"properties": {"a": {"oneOf": [{"type": "integer"}, {"type": "null"}]}}});
    check(either.clone(), json!({"a": null}), json!({"a": null}), &[]);
    check(either.clone(), json!({"a": 2.0}), json!({"a": 2.0}), &[]);
    check(either, json!({"a": "x"}), unfit(), &[]);
    let both = json!({"properties": {"a": {"$ref": "#/components/schemas/Password",
        "type": "integer"}}});
    check(both, json!({"a": 1}), unfit(), &[]);
}

#[test]
fn items_are_named_by_their_schema() {
    let pair = json!({"type": "array", "prefixItems": [{"type": "string"}],
        "items": {"type": "integer"}});
    check(pair.clone(), json!(["a", 1, 2]), json!(["a", 1, 2]), &[]);
    check(pair, json!(["a", "b"]), unfit(), &[]);
    let one = json!({"type": "array", "prefixItems": [{"type": "string"}]});
    check(one, json!(["a", "b"]), json!(["a"]), &[""]);
    check(json!({"type": "array"}), json!([1]), json!([]), &[""]);
    check(
        json!({"items": {"type": "string"}, "contains": {"$ref": "#/components/schemas/Password"}}),
        json!(["a"]),
        json!(["[redacted:secret]"]),
        &["/0"],
    );
}

#[test]
fn a_body_that_is_not_what_the_schema_is_about_does_not_fit() {
    let fields = json!({"properties": {"id": {}}});
    check(fields, json!("text"), unfit(), &[]);
    check(json!({"items": {}}), json!({"a": 1}), unfit(), &[]);
    check(json!(false), json!(1), unfit(), &[]);
    let mut deep = json!(1);
    for _ in 0..=MAX_EXAMPLE_DEPTH {
        deep = json!([deep]);
    }
    check(json!({}), deep, unfit(), &[]);
    // A scalar, and one that is sensitive as a whole.
    check(json!({"type": "string"}), json!("x"), json!("x"), &[]);
    check(
        json!({"$ref": "#/components/schemas/Password"}),
        json!("x"),
        json!({"skipped": "sensitive"}),
        &[""],
    );
}

#[test]
fn a_reference_in_another_spelling_leads_to_the_same_verdicts() {
    let flagged = json!({"type": "object", "allOf": [
        {"patternProperties": {"^a$": {"format": "password"}}}]});
    let named = json!({"properties": {"a": {"type": "string"}}});
    let response = "#/paths/~1x/get/responses/200/content/application~1json/schema";
    for (reference, defs) in [
        (
            format!("{response}/$defs/P/allOf/00"),
            json!({"P": flagged}),
        ),
        (
            format!("{response}/$defs/P/allOf/+0"),
            json!({"P": flagged}),
        ),
        (format!("{response}/$defs/P"), json!({"P": flagged})),
    ] {
        check(
            json!({"$defs": defs, "allOf": [named, {"$ref": reference}]}),
            json!({"a": "SECRET"}),
            json!({"a": "[redacted:secret]"}),
            &["/a"],
        );
    }
    // The whole contract is no schema that was read.
    let whole = json!({"allOf": [{"properties": {"a": {"type": "string"}}}, {"$ref": "#"}]});
    check(
        whole,
        json!({"a": "x"}),
        json!({"skipped": "undocumented"}),
        &[""],
    );
}

#[test]
fn conditions_and_leftovers_count() {
    let secret = json!({"a": {"format": "password"}});
    for extra in [
        json!({"if": {"properties": secret}}),
        json!({"then": {"properties": secret}}),
        json!({"else": {"properties": secret}}),
        json!({"dependentSchemas": {"b": {"properties": secret}}}),
        json!({"allOf": [{"unevaluatedProperties": {"format": "password"}}]}),
        json!({"allOf": [{"additionalProperties": {"format": "password"}}]}),
        // A pattern that cannot be read may be for any name.
        json!({"patternProperties": {"(?=z)": {"format": "password"}}}),
    ] {
        let mut schema = extra;
        schema["properties"] = json!({"a": {"type": "string"}});
        check(
            schema,
            json!({"a": "SECRET"}),
            json!({"a": "[redacted:secret]"}),
            &["/a"],
        );
    }
}

#[test]
fn what_is_inside_a_string_is_not_known() {
    check(
        json!({"properties": {"id": {"type": "integer"}, "blob": {
            "type": "string", "contentMediaType": "application/json",
            "contentSchema": {"properties": {"password": {"type": "string"}}}}}}),
        json!({"id": 1, "blob": "{\"password\":\"SECRET\"}"}),
        json!({"id": 1}),
        &[""],
    );
}

#[test]
fn long_and_circular_references_are_cut_off() {
    // A chain of references that is longer than anybody writes.
    let mut defs = serde_json::Map::new();
    for index in 0..300 {
        defs.insert(
            format!("D{index}"),
            json!({"$ref": format!("#/components/schemas/D{}", index + 1)}),
        );
    }
    defs.insert("D300".to_owned(), json!({"type": "integer"}));
    // Alternatives that all lead back.
    let all: Vec<Value> = (0..200)
        .map(|index| json!({"$ref": format!("#/components/schemas/R{index}")}))
        .collect();
    for index in 0..200 {
        defs.insert(
            format!("R{index}"),
            json!({"oneOf": [{"type": "integer"}, {"type": "array",
                "items": {"$ref": "#/components/schemas/All"}}]}),
        );
    }
    defs.insert("All".to_owned(), json!({"oneOf": all}));
    let mut paths = serde_json::Map::new();
    for name in ["D0", "All"] {
        paths.insert(
            format!("/{name}"),
            json!({"get": {"responses": {"200": {"content": {"application/json": {
                "schema": {"$ref": format!("#/components/schemas/{name}")}}}}}}}),
        );
    }
    let contract = json!({"paths": paths, "components": {"schemas": defs}});
    let rules = Rules::load(Path::new("/nonexistent"), None).expect("rules");
    let row = |name: &str, body: Value| CapturedExample {
        pointer: format!("/paths/GET ~1{name}/responses/200"),
        step: "step".to_owned(),
        run: 1,
        captured_at: String::new(),
        body_json: body.to_string(),
    };
    let rows = [
        row("D0", json!(1)),
        row("All", json!((0..500).collect::<Vec<_>>())),
    ];
    let read = read_captured(&contract, &rules, &rows);
    assert!(!read[0].fits);
    assert!(read[1].fits);
}
