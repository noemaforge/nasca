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
        // A loop is not a chain that is too long.
        let missing = json!(POINTERS[..2]);
        assert_eq!(unproven("a", &spec).0["missing_evidence"], missing);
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

/// The strict report and the export of a contract without any evidence.
fn unproven(name: &str, spec: &Value) -> (Value, String) {
    let dir = tempdir().expect("tempdir");
    let (spec, evidence) = write_pair(dir.path(), name, spec, &[]);
    let pair = ["--spec", &spec, "--evidence", &evidence];
    let verify = nasca(
        dir.path(),
        &[&["verify", "--strict", "--json"], &pair[..]].concat(),
    );
    let export = nasca(
        dir.path(),
        &[&["export", "--out", "out"], &pair[..]].concat(),
    );
    let report = serde_json::from_slice(&verify.stdout).unwrap_or(Value::Null);
    let errors = [verify.stderr, export.stderr].concat();
    (report, String::from_utf8(errors).expect("UTF-8"))
}

#[test]
fn a_method_in_capitals_hides_no_real_operation() {
    let real = operation("real");
    let missing = json!(["/paths/GET ~1a", "/paths/GET ~1a/responses/200"]);
    for item in [
        json!({"GET": {}, "get": real}),
        json!({"get": real, "Get": {}}),
        json!({"$ref": "#/components/pathItems/A", "GET": {}}),
        json!({"GET": real}),
    ] {
        let spec = json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "paths": {"/a": item}, "components": {"pathItems": {"A": {"get": real}}},
        });
        assert_eq!(
            unproven("a", &spec).0["missing_evidence"],
            missing,
            "{item}"
        );
    }
}

#[test]
fn an_empty_member_hides_nothing_behind_the_reference() {
    let mut spec = contract();
    let whole = fingerprint(&spec);
    spec["paths"]["/a"]["put"] = Value::Null;
    spec["paths"]["/a"]["post"] = json!([]);
    assert_eq!(fingerprint(&spec), whole);
    assert_eq!(unproven("a", &spec).0["missing_evidence"], json!(POINTERS));
    spec["paths"]["/a"]["parameters"] = Value::Null;
    let far = fingerprint(&spec);
    assert_eq!(far.operations[0].parameters[0].name, "far");
}

#[test]
fn references_are_read_the_same_way_by_strict_verification() {
    // JSON is YAML, so the keys that are not text are written by hand.
    for (reference, items) in [
        ("#/components/pathItems/1", r#"{1: {"get": OP}}"#),
        ("#/components/pathItems/true", r#"{true: {"get": OP}}"#),
        (
            "#/components/pathItems/a~1b~0c",
            r#"{"a/b~c": {"get": OP}}"#,
        ),
        (
            "#/components/pathItems/list/1",
            r#"{"list": [{}, {"get": OP}]}"#,
        ),
    ] {
        let dir = tempdir().expect("tempdir");
        let (spec, evidence) = write_pair(dir.path(), "a", &contract(), &[]);
        let items = items.replace("OP", &operation("x").to_string());
        let text = format!(
            r#"{{"openapi": "3.1.0", "info": {{"title": "T", "version": "1"}},
            "paths": {{"/a": {{"$ref": "{reference}"}}}}, "components": {{"pathItems": {items}}}}}"#
        );
        fs::write(dir.path().join(&spec), text).expect("spec");
        let pair = [
            "--spec",
            &spec,
            "--evidence",
            &evidence,
            "--strict",
            "--json",
        ];
        let output = nasca(dir.path(), &[&["verify"], &pair[..]].concat());
        let report: Value = serde_json::from_slice(&output.stdout).expect("report");
        assert_eq!(
            report["missing_evidence"],
            json!(POINTERS[..2]),
            "{reference}"
        );
    }
}

#[test]
fn a_chain_of_references_is_read_to_its_end_or_refused() {
    let chain = |length: usize| {
        let mut items = serde_json::Map::new();
        for index in 1..length {
            let next = format!("#/components/pathItems/I{}", index + 1);
            items.insert(format!("I{index}"), json!({"$ref": next}));
        }
        items.insert(format!("I{length}"), json!({"get": operation("end")}));
        json!({
            "openapi": "3.1.0", "info": {"title": "T", "version": "1"},
            "paths": {"/a": {"$ref": "#/components/pathItems/I1"}},
            "components": {"pathItems": items},
        })
    };
    assert_eq!(
        unproven("a", &chain(64)).0["missing_evidence"],
        json!(POINTERS[..2])
    );
    let (report, errors) = unproven("a", &chain(65));
    assert_eq!(report, Value::Null);
    let refused = "the path item of /a leads through more than 64 references";
    assert_eq!(errors.matches(refused).count(), 2, "{errors}");

    let dir = tempdir().expect("tempdir");
    let (spec, _) = write_pair(dir.path(), "a", &chain(65), &[]);
    let args = [
        "changes",
        "--profile",
        "port",
        "--spec-a",
        &spec,
        "--spec-b",
        &spec,
    ];
    let output = nasca(dir.path(), &args);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains(refused));
}

#[test]
fn a_probe_plan_is_checked_with_the_paths_that_probe_uses() {
    let dir = tempdir().expect("tempdir");
    let mut spec = contract();
    spec["paths"] = json!({
        "/v1/{name}:cancel": {"get": operation("a")},
        "/f/{a}.{b}": {"get": operation("b")},
        "/r/{run-id}": {"get": operation("c")},
    });
    write_pair(dir.path(), "a", &spec, &[]);
    let step = |name: &str, path: &str| {
        format!("[[steps]]\nname = \"{name}\"\nmethod = \"GET\"\npath = \"{path}\"\n")
    };
    let plan = |last: &str| {
        let plan = [
            "version = 2\nbase_url = \"http://127.0.0.1:9\"\n",
            "[[steps]]\nname = \"s\"\nmethod = \"GET\"\npath = \"/r/1\"\nsave = { v = \"$.v\" }\n",
            &step("one", "/v1/{{v}}:cancel"),
            &step("two", "/f/{{v}}.{{v}}"),
            &step("three", "/r/{{v}}"),
            &step("four", last),
            "expect_status = [422]\nnegative = { operation = \"/v1/{name}:cancel\", in = \"path\", field = \"name\", rule = \"type\" }\n",
        ];
        fs::write(dir.path().join("plan.toml"), plan.concat()).expect("plan");
        let args = [
            "port",
            "check-plan",
            "--spec",
            "a/openapi.yaml",
            "--config",
            "plan.toml",
        ];
        let output = nasca(dir.path(), &args);
        String::from_utf8([output.stdout, output.stderr].concat()).expect("UTF-8")
    };
    // The sent text, or one variable for the whole segment.
    for sent in [
        "/v1/{{v}}:cancel",
        "/v1/{{v}}",
        "/v1/abc-:cancel",
        "/v1/~:cancel?q=:x",
    ] {
        let text = plan(sent);
        assert!(!text.contains("does not call"), "{sent}: {text}");
        assert!(text.contains("in 5 step(s)"), "{sent}: {text}");
    }
    let text = plan("/v1/bad:cancel");
    assert!(text.contains("1 problem(s) in 5 step(s)"), "{text}");
    assert!(text.contains("declares no 422 response"), "{text}");
    for other in ["/v1/bad:archive", "/v1/bad", "/v2/bad:cancel"] {
        let text = plan(other);
        assert!(text.contains("does not call"), "{other}: {text}");
    }
}
