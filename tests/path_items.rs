//! A path item can have members beside its `$ref` (OpenAPI 3.1). Every command
//! that reads a contract must see them and those behind the reference.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::fingerprint::fingerprint;
use serde_json::{Value, json};
use tempfile::tempdir;

fn operation(id: &str) -> Value {
    json!({"operationId": id, "responses": {"200": {"description": "OK"}}})
}

fn parameter(name: &str) -> Value {
    json!({"name": name, "in": "query", "schema": {"type": "string"}})
}

/// `/a` has a `get` that hides another one, and a `post` two references away.
fn contract() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {"title": "T", "version": "1"},
        "paths": {"/a": {
            "$ref": "#/components/pathItems/A",
            "parameters": [parameter("near")],
            "get": operation("beside"),
        }},
        "components": {"pathItems": {
            "A": {
                "$ref": "#/components/pathItems/B",
                "get": operation("hidden"),
                "put": operation("behind"),
            },
            "B": {
                "parameters": [parameter("far")],
                "put": operation("hiddenToo"),
                "post": operation("last"),
            },
        }},
    })
}

fn nasca(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("nasca")
}

fn write_pair(dir: &Path, name: &str, spec: &Value, pointers: &[&str]) -> (String, String) {
    let elements: serde_json::Map<String, Value> = pointers
        .iter()
        .map(|pointer| ((*pointer).to_owned(), json!({"evidence": "inferred"})))
        .collect();
    let evidence = json!({
        "$schema": "https://vimanam.dev/nasca/schemas/evidence-v1.schema.json",
        "openapi": "3.1.0",
        "format_version": "1.0",
        "elements": elements,
    });
    let side = dir.join(name);
    fs::create_dir_all(&side).expect("side");
    fs::write(side.join("openapi.yaml"), spec.to_string()).expect("spec");
    fs::write(side.join("evidence.json"), evidence.to_string()).expect("evidence");
    (
        format!("{name}/openapi.yaml"),
        format!("{name}/evidence.json"),
    )
}

const POINTERS: [&str; 6] = [
    "/paths/GET ~1a",
    "/paths/GET ~1a/responses/200",
    "/paths/POST ~1a",
    "/paths/POST ~1a/responses/200",
    "/paths/PUT ~1a",
    "/paths/PUT ~1a/responses/200",
];

#[test]
fn the_fingerprint_reads_every_layer_and_the_nearest_wins() {
    let document = serde_json::to_value(fingerprint(&contract())).expect("fingerprint");
    let found: Vec<(&str, &str, &str)> = document["operations"]
        .as_array()
        .expect("operations")
        .iter()
        .map(|operation| {
            assert_eq!(operation["parameters"].as_array().map(Vec::len), Some(1));
            (
                operation["method"].as_str().expect("method"),
                operation["operation_id"].as_str().expect("id"),
                operation["parameters"][0]["name"].as_str().expect("name"),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("GET", "beside", "near"),
            ("POST", "last", "near"),
            ("PUT", "behind", "near"),
        ]
    );
    assert_eq!(
        document["path_item_refs"],
        json!({"/a": "#/components/pathItems/A"})
    );
}

#[test]
fn a_reference_that_leads_nowhere_or_back_keeps_what_is_beside_it() {
    for reference in [
        "other.yaml#/A",
        "#/components/pathItems/Gone",
        "#/paths/~1a",
        "#/components/pathItems/A",
    ] {
        let mut spec = contract();
        spec["paths"]["/a"]["$ref"] = json!(reference);
        spec["components"]["pathItems"]["A"] = json!({"$ref": "#/paths/~1a"});
        let document = fingerprint(&spec);
        let methods: Vec<&str> = document
            .operations
            .iter()
            .map(|operation| operation.method.as_str())
            .collect();
        assert_eq!(methods, ["GET"], "{reference}");
    }
}

#[test]
fn strict_verification_requires_evidence_for_every_layer() {
    let dir = tempdir().expect("tempdir");
    let verify = |name: &str, pointers: &[&str]| {
        let (spec, evidence) = write_pair(dir.path(), name, &contract(), pointers);
        let args = [
            "verify",
            "--spec",
            &spec,
            "--evidence",
            &evidence,
            "--strict",
            "--json",
        ];
        String::from_utf8(nasca(dir.path(), &args).stdout).expect("UTF-8")
    };
    for (index, pointer) in POINTERS.iter().enumerate() {
        let mut pointers = POINTERS.to_vec();
        pointers.remove(index);
        let report: Value =
            serde_json::from_str(&verify(&format!("without{index}"), &pointers)).expect("report");
        assert_eq!(report["missing_evidence"], json!([pointer]), "{report}");
    }
    let report: Value = serde_json::from_str(&verify("all", &POINTERS)).expect("report");
    assert_eq!(report["missing_evidence"], json!([]), "{report}");
    assert_eq!(report["orphan_evidence"], json!([]), "{report}");
}

#[test]
fn a_bundle_indexes_every_layer() {
    let dir = tempdir().expect("tempdir");
    let (spec, evidence) = write_pair(dir.path(), "side", &contract(), &POINTERS);
    let args = [
        "export",
        "--spec",
        &spec,
        "--evidence",
        &evidence,
        "--out",
        "out",
    ];
    let output = nasca(dir.path(), &args);
    assert!(output.status.success(), "{output:?}");
    let index: Value =
        serde_json::from_slice(&fs::read(dir.path().join("out/operations.json")).expect("index"))
            .expect("JSON");
    let operations = index["operations"].as_object().expect("operations");
    let ids: Vec<&String> = operations.keys().collect();
    assert_eq!(ids, ["behind", "beside", "last"]);
    for operation in operations.values() {
        assert_eq!(operation["parameters"][0]["name"], "near");
    }
}

#[test]
fn the_port_gate_sees_a_change_beside_and_behind_a_reference() {
    let dir = tempdir().expect("tempdir");
    let (spec, evidence) = write_pair(dir.path(), "before", &contract(), &POINTERS);
    for (index, pointer) in [
        "/paths/~1a/get",
        "/components/pathItems/A/put",
        "/components/pathItems/B/post",
    ]
    .iter()
    .enumerate()
    {
        let mut changed = contract();
        changed.pointer_mut(pointer).expect("operation")["operationId"] = json!("changed");
        let (to, to_evidence) = write_pair(dir.path(), &format!("{index}"), &changed, &POINTERS);
        let args = [
            "changes",
            "--profile",
            "port",
            "--spec-a",
            &spec,
            "--spec-b",
            &to,
            "--evidence-a",
            &evidence,
            "--evidence-b",
            &to_evidence,
        ];
        let output = nasca(dir.path(), &args);
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success(), "{pointer}: {output:?}");
        assert!(text.contains("changed"), "{pointer}: {text}");
    }
}
