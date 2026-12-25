//! Issue #190: a port in a language without an adapter writes out the schemas
//! that the original refers to, and passes the port gate if they say the same.

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::schema_places::align_fingerprints;
use nasca::fingerprint::{diff_fingerprints, fingerprint};
use serde_json::{Value, json};

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

fn health() -> Value {
    json!({"type": "object", "required": ["status"], "properties": {"status": {"type": "string"}}})
}

/// A contract with one operation for each used schema.
fn contract(uses: &[Value], schemas: Value) -> Value {
    let paths: serde_json::Map<_, _> = uses
        .iter()
        .enumerate()
        .map(|(at, schema)| {
            let content = json!({"application/json": {"schema": schema}});
            let operation = json!({"get": {"responses": {
                "200": {"description": "ok", "content": content}
            }}});
            (format!("/r{at}"), operation)
        })
        .collect();
    json!({
        "openapi": "3.1.0",
        "info": {"title": "t", "version": "1"},
        "paths": paths,
        "components": {"schemas": schemas}
    })
}

/// The kinds of the differences that the port gate would see.
fn differences(from: &Value, to: &Value) -> Vec<String> {
    let (from, to) = (fingerprint(from), fingerprint(to));
    let aligned = align_fingerprints(&from, &to);
    let (from, to) = aligned.as_ref().map_or((&from, &to), |(a, b)| (a, b));
    diff_fingerprints(from, to)
        .into_iter()
        .map(|delta| format!("{} {}", delta.kind, delta.pointer))
        .collect()
}

#[track_caller]
fn assert_same(from: &Value, to: &Value) {
    assert_eq!(differences(from, to), Vec::<String>::new());
    assert_eq!(differences(to, from), Vec::<String>::new());
}

#[track_caller]
fn assert_differs(from: &Value, to: &Value) {
    assert!(!differences(from, to).is_empty(), "{from} and {to}");
    assert!(!differences(to, from).is_empty(), "{to} and {from}");
}

#[test]
fn a_written_out_schema_is_the_same() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    assert_same(&from, &contract(&[health()], json!({})));

    // Nested, in every keyword that holds schemas.
    let holder = |inner: &Value| {
        json!({
            "type": "object",
            "properties": {"a": inner, "b": {"type": "array", "items": inner}},
            "patternProperties": {"^x/y": inner},
            "additionalProperties": inner,
            "oneOf": [inner, {"type": "null"}],
            "anyOf": [inner],
            "allOf": [inner],
            "prefixItems": [inner],
            "not": inner
        })
    };
    let from = contract(
        &[reference("Holder")],
        json!({"Holder": holder(&reference("Health")), "Health": health()}),
    );
    assert_same(&from, &contract(&[holder(&health())], json!({})));
}

#[test]
fn a_written_out_schema_that_differs_is_reported() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let mut other = health();
    other["properties"]["status"]["type"] = json!("integer");
    assert_differs(&from, &contract(&[other], json!({})));
    let mut other = health();
    other["properties"]["extra"] = json!({"type": "string"});
    assert_differs(&from, &contract(&[other], json!({})));
    let mut other = health();
    other["required"] = json!([]);
    assert_differs(&from, &contract(&[other], json!({})));
}

#[test]
fn a_renamed_or_missing_schema_is_reported() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let renamed = contract(&[reference("Status")], json!({"Status": health()}));
    assert_differs(&from, &renamed);
    // The port still refers to a schema that it does not declare.
    let uses = [reference("Health"), reference("Health")];
    let twice = contract(&uses, json!({"Health": health()}));
    let half = contract(&[health(), reference("Health")], json!({}));
    assert_differs(&twice, &half);
    // A declared schema that nothing uses.
    let unused = contract(&[health()], json!({"Health": health()}));
    assert_differs(&unused, &contract(&[health()], json!({})));
}

#[test]
fn a_schema_that_refers_to_itself_does_not_run_on() {
    let node = |inner: Value| json!({"type": "object", "properties": {"next": inner}});
    let from = contract(
        &[reference("Node")],
        json!({"Node": node(reference("Node"))}),
    );
    assert_same(&from, &from);
    let to = contract(
        &[node(reference("Node"))],
        json!({"Node": node(reference("Node"))}),
    );
    assert_same(&from, &to);
    assert_differs(&from, &contract(&[node(node(json!({})))], json!({})));

    // Two references in each of many schemas unfold to 2^40 places.
    let chain = |prefix: &str| -> serde_json::Map<String, Value> {
        (0..40)
            .map(|at| {
                let next = reference(&format!("{prefix}{}", at + 1));
                let body = json!({"properties": {"a": next, "b": {"properties": {"c": next}}}});
                (format!("{prefix}{at}"), body)
            })
            .collect()
    };
    let wide = |prefix: &str| {
        let body = json!({"properties": {"a": reference(&format!("{prefix}1"))}});
        contract(&[body], Value::Object(chain(prefix)))
    };
    assert_differs(&wide("A"), &wide("B"));
}

/// References that are not exactly the name of a schema, and other mentions,
/// keep the schema that they name.
#[test]
fn a_mentioned_schema_is_not_dropped() {
    let mentions = [
        json!({"$ref": "#/components/schemas/Health/properties/status"}),
        json!({"$ref": "#/components/schemas/Health", "minProperties": 1}),
        json!({"$ref": "#/components/schemas/%48ealth"}),
        json!({"contains": reference("Health")}),
        json!({"$ref": "#health"}),
        json!({"oneOf": [reference("Health")], "discriminator": {"propertyName": "kind"}}),
    ];
    for mention in mentions {
        let from = contract(
            &[reference("Health"), mention.clone()],
            json!({"Health": health()}),
        );
        assert_differs(&from, &contract(&[health(), mention], json!({})));
    }
    // Hidden below the depth limit of the fingerprint.
    let deep = (0..40).fold(reference("Health"), |inner, _| json!({"items": inner}));
    let from = contract(
        &[reference("Health"), deep.clone()],
        json!({"Health": health()}),
    );
    assert_differs(&from, &contract(&[health(), deep], json!({})));
}

#[test]
fn escaped_names_are_the_names_they_spell() {
    let schemas = json!({"a/b~c": health()});
    let from = contract(&[reference("a~1b~0c")], schemas.clone());
    assert_same(&from, &contract(&[health()], json!({})));
    assert_same(&from, &contract(&[reference("a~1b~0c")][..], schemas));
}

fn write_side(dir: &Path, spec: &Value) {
    fs::create_dir_all(dir).expect("side");
    fs::write(dir.join("openapi.yaml"), spec.to_string()).expect("spec");
    let value = serde_yaml_ng::to_value(spec).expect("value");
    let elements: serde_json::Map<_, _> = nasca::standalone::contract_evidence(&value, |_| None)
        .required
        .into_iter()
        .map(|pointer| {
            let citation = json!({"file": "a.rs", "start_line": 1, "end_line": 1});
            (pointer, json!({"evidence": "cited", "citation": citation}))
        })
        .collect();
    let evidence = json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "format_version": "1.0",
        "openapi": "3.1.0",
        "elements": elements
    });
    fs::write(dir.join("evidence.json"), evidence.to_string()).expect("evidence");
}

/// Runs the port gate, for the operations of `from` alone if `scope` is set.
fn gate(from: &Value, to: &Value, scope: Option<&str>) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    write_side(&a, from);
    write_side(&b, to);
    let mut command = Command::new(env!("CARGO_BIN_EXE_nasca"));
    command
        .current_dir(dir.path())
        .env("GIT_CEILING_DIRECTORIES", dir.path())
        .args([
            "changes",
            "--profile",
            "port",
            "--json",
            "--vimanam",
            "/nonexistent",
        ])
        .arg("--spec-a")
        .arg(a.join("openapi.yaml"))
        .arg("--spec-b")
        .arg(b.join("openapi.yaml"));
    if let Some(path) = scope {
        let spec = fs::read(a.join("openapi.yaml")).expect("spec");
        let manifest = json!({
            "brief_version": nasca::brief::BRIEF_VERSION,
            "fingerprint_version": nasca::fingerprint::FINGERPRINT_VERSION,
            "nasca_version": "0",
            "spec_sha256": nasca::io::sha256::sha256_hex(&spec),
            "commit": "",
            "operations": [{
                "method": "GET",
                "path": path,
                "slug": "r",
                "pointer": nasca::io::pointer::route_pointer("GET", path)
            }],
        });
        let briefs = dir.path().join("briefs");
        fs::create_dir_all(&briefs).expect("briefs");
        fs::write(briefs.join("manifest.json"), manifest.to_string()).expect("manifest");
        command.arg("--briefs").arg(briefs);
    }
    let output = command.output().expect("nasca");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.code(), text)
}

#[test]
fn the_port_gate_passes_an_inline_port() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let (code, text) = gate(&from, &contract(&[health()], json!({})), None);
    assert_eq!(code, Some(0), "{text}");
    let mut other = health();
    other["properties"]["status"]["type"] = json!("integer");
    let (code, text) = gate(&from, &contract(&[other], json!({})), None);
    assert_eq!(code, Some(3), "{text}");
}

/// Scoping to a brief keeps every schema that a used one reaches. Otherwise the
/// port's missing `Pet` would be missing on both sides.
#[test]
fn a_brief_keeps_the_schemas_that_any_keyword_reaches() {
    for keyword in [
        "allOf",
        "oneOf",
        "anyOf",
        "prefixItems",
        "not",
        "patternProperties",
        "contains",
    ] {
        let pet = reference("Pet");
        let dog = match keyword {
            "not" | "contains" => json!({keyword: pet}),
            "patternProperties" => json!({keyword: {"^a": pet}}),
            _ => json!({keyword: [pet]}),
        };
        let from = contract(
            &[reference("Dog"), reference("Other")],
            json!({"Dog": dog, "Pet": health(), "Other": {"type": "string"}}),
        );
        let (code, text) = gate(&from, &contract(&[dog], json!({})), Some("/r0"));
        assert_eq!(code, Some(3), "{keyword}: {text}");
    }
}
