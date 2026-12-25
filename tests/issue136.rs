//! End-to-end tests for issue #136: `nasca export` writes a self-contained
//! contract bundle from a workspace or from a spec and evidence pair.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::App;
use nasca::io::sha256::sha256_hex;
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const CARGO: &str = r#"[package]
name = "brief-fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const SOURCE: &str = r#"use axum::{http::StatusCode, routing::{get, post}, Json, Router};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub label: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/nodes", get(list_nodes))
        .route("/nodes", post(create_node))
}

async fn list_nodes() -> (StatusCode, Json<Node>) {
    (StatusCode::OK, Json(Node { id: "n1".into(), label: "root".into() }))
}

async fn create_node(Json(body): Json<Node>) -> (StatusCode, Json<Node>) {
    (StatusCode::CREATED, Json(body))
}
"#;

fn citation(needle: &str) -> Value {
    let matches: Vec<(u32, String)> = SOURCE
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line.to_owned()))
        .collect();
    assert_eq!(matches.len(), 1, "expected one source line for {needle}");
    json!({
        "file": "src/main.rs",
        "start_line": matches[0].0,
        "end_line": matches[0].0,
        "snippet": matches[0].1,
    })
}

fn property(name: &str, schema_type: &str) -> Value {
    json!({
        "schema_type": schema_type,
        "required": true,
        "citation": citation(&format!("pub {name}: String,")),
    })
}

fn response(symbol: &str) -> Value {
    json!({
        "content_type": "application/json",
        "schema_ref": "Node",
        "headers": {},
        "citation": citation(symbol),
    })
}

fn seed_workspace() -> (tempfile::TempDir, PathBuf, String, String) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("src");
    fs::write(repo.join("Cargo.toml"), CARGO).expect("cargo");
    fs::write(repo.join("src/main.rs"), SOURCE).expect("source");
    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");

    let schemas = app.next(Some(TaskKind::Schema), 10).expect("claim schemas");
    assert_eq!(schemas.tasks.len(), 1, "{:?}", schemas.tasks);
    let schema = json!({
        "kind": "schema",
        "task_id": "schema:Node",
        "name": "Node",
        "source_kind": "deterministic_static",
        "citation": citation("pub struct Node {"),
        "properties": {
            "id": property("id", "string"),
            "label": property("label", "string"),
        }
    });
    let submitted = app
        .submit(&schemas.claim_id, &schema.to_string())
        .expect("schema");
    assert_eq!(submitted.dropped, 0, "{submitted:?}");

    let routes = app.next(Some(TaskKind::Route), 10).expect("claim routes");
    assert_eq!(routes.tasks.len(), 2, "{:?}", routes.tasks);
    for task in &routes.tasks {
        let (method, operation, handler, status, symbol) = match task.task_id.as_str() {
            "route:GET /nodes" => (
                "GET",
                "get(list_nodes)",
                "async fn list_nodes()",
                "200",
                "StatusCode::OK",
            ),
            "route:POST /nodes" => (
                "POST",
                "post(create_node)",
                "async fn create_node",
                "201",
                "StatusCode::CREATED",
            ),
            other => panic!("unexpected route {other}"),
        };
        let request_body = (method == "POST").then(|| {
            json!({
                "content_type": "application/json",
                "schema_ref": "Node",
                "citation": citation("async fn create_node"),
            })
        });
        let route = json!({
            "kind": "route",
            "task_id": task.task_id,
            "method": method,
            "path": "/nodes",
            "transport": "http",
            "operation_citation": citation(operation),
            "handler_citation": citation(handler),
            "parameters": [],
            "request_body": request_body,
            "responses": {(status): response(symbol)},
        });
        let submitted = app
            .submit(&routes.claim_id, &route.to_string())
            .expect("route");
        assert_eq!(submitted.dropped, 0, "{}: {submitted:?}", task.task_id);
    }
    let assembled = app.assemble(false).expect("assemble");
    assert!(assembled.stale.is_empty(), "{:?}", assembled.stale);
    (dir, repo, assembled.yaml, assembled.evidence_json)
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .expect("spawn nasca")
}

fn success_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "exit {:?}: stdout {} stderr {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("json stdout")
}

const FILES: [&str; 6] = [
    "README.md",
    "evidence.json",
    "manifest.json",
    "openapi.yaml",
    "operations.json",
    "source-map.json",
];

fn example(side: &str, file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
        .join(file)
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

fn export_pair(spec: &Path, evidence: &Path, out: &Path) -> Output {
    run(&[
        "export",
        "--spec",
        text(spec),
        "--evidence",
        text(evidence),
        "--out",
        text(out),
        "--json",
    ])
}

fn bundle(dir: &Path) -> BTreeMap<String, String> {
    fs::read_dir(dir)
        .expect("bundle dir")
        .map(|entry| {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(path).expect("bundle file"))
        })
        .collect()
}

fn parse(files: &BTreeMap<String, String>, name: &str) -> Value {
    serde_json::from_str(&files[name]).expect("bundle JSON")
}

fn error(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stderr).expect("json stderr");
    value["error"].clone()
}

/// Hashes, schema conformance, and agreement between the bundle's own files.
fn check_bundle(files: &BTreeMap<String, String>) {
    assert_eq!(files.keys().collect::<Vec<_>>(), FILES);
    let manifest = parse(files, "manifest.json");
    for (key, name) in [
        ("spec_sha256", "openapi.yaml"),
        ("evidence_sha256", "evidence.json"),
    ] {
        assert_eq!(manifest[key], sha256_hex(files[name].as_bytes()));
    }

    let schema: Value =
        serde_json::from_str(include_str!("../schemas/bundle-v1.schema.json")).expect("schema");
    jsonschema::meta::validate(&schema).expect("valid Draft 2020-12 schema");
    let validator = jsonschema::validator_for(&schema).expect("compile schema");
    for name in ["manifest.json", "source-map.json", "operations.json"] {
        let errors: Vec<String> = validator
            .iter_errors(&parse(files, name))
            .map(|error| format!("{error} (at {})", error.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{name}: {errors:#?}");
    }

    let source_map = parse(files, "source-map.json");
    let elements = source_map["elements"].as_object().expect("elements");
    let evidence = parse(files, "evidence.json");
    let entries = evidence["elements"].as_object().expect("evidence");
    assert_eq!(
        elements.keys().collect::<Vec<_>>(),
        entries.keys().collect::<Vec<_>>()
    );
    for (pointer, element) in elements {
        assert_eq!(element["grade"], entries[pointer]["evidence"], "{pointer}");
        for key in ["file", "start_line", "end_line"] {
            assert_eq!(
                element.get(key),
                entries[pointer].get("citation").and_then(|c| c.get(key)),
                "{pointer} {key}"
            );
        }
    }
    let operations = parse(files, "operations.json");
    let mut listed = 0;
    for operation in operations["operations"].as_object().unwrap().values() {
        for pointer in operation["pointers"].as_array().unwrap() {
            assert!(
                elements.contains_key(pointer.as_str().unwrap()),
                "{pointer}"
            );
            listed += 1;
        }
        for schema in operation["schemas"].as_array().unwrap() {
            let pointer = format!("/components/schemas/{}", schema.as_str().unwrap());
            assert!(elements.contains_key(&pointer), "{pointer}");
        }
    }
    assert_eq!(
        listed,
        elements
            .keys()
            .filter(|pointer| !pointer.starts_with("/components/"))
            .count(),
        "every path element belongs to exactly one operation"
    );
}

#[test]
fn workspace_export_is_self_contained_and_leaves_the_workspace_alone() {
    let (dir, repo, yaml, evidence_json) = seed_workspace();
    fs::remove_file(repo.join("openapi.yaml")).expect("remove spec");
    fs::remove_file(repo.join("evidence.json")).expect("remove evidence");
    let result = success_json(&run(&[
        "--repo",
        text(&repo),
        "export",
        "--out",
        "../nasca-contract",
        "--json",
    ]));
    assert_eq!(result["operations"], 2);
    assert!(!repo.join("openapi.yaml").exists());

    let out = dir.path().join("nasca-contract");
    fs::remove_dir_all(&repo).expect("the bundle needs no workspace");
    let files = bundle(&out);
    check_bundle(&files);
    assert_eq!(files["openapi.yaml"], yaml);
    assert_eq!(parse(&files, "manifest.json")["repo"], "repo");
    let expected: Value = serde_json::from_str(&evidence_json).unwrap();
    assert_eq!(
        parse(&files, "evidence.json")["elements"],
        expected["elements"]
    );
    let operations = parse(&files, "operations.json");
    let tasks: Vec<&Value> = operations["operations"]
        .as_object()
        .unwrap()
        .values()
        .map(|operation| &operation["task_id"])
        .collect();
    assert_eq!(tasks.len(), 2);
    assert!(tasks.contains(&&json!("route:POST /nodes")), "{tasks:?}");
}

#[test]
fn stale_workspace_is_not_exported() {
    let (dir, repo, _, _) = seed_workspace();
    let source = repo.join("src/main.rs");
    fs::write(&source, SOURCE.replace("pub label", "pub title")).expect("edit");
    let out = dir.path().join("bundle");
    let output = run(&[
        "--repo",
        text(&repo),
        "export",
        "--out",
        text(&out),
        "--json",
    ]);
    assert_eq!(error(&output)["code"], "stale_citations");
    assert!(!out.exists());
}

#[test]
fn pair_export_is_deterministic_and_needs_no_workspace() {
    for side in ["axum", "fastapi"] {
        let dir = tempdir().expect("tempdir");
        let (spec, evidence) = (
            dir.path().join("openapi.yaml"),
            dir.path().join("evidence.json"),
        );
        fs::copy(example(side, "openapi.yaml"), &spec).expect("spec");
        fs::copy(example(side, "evidence.json"), &evidence).expect("evidence");
        let (first, second) = (dir.path().join("a"), dir.path().join("b"));
        success_json(&export_pair(&spec, &evidence, &first));
        // The evidence path defaults to the sibling of the spec.
        success_json(&run(&[
            "export",
            "--spec",
            text(&spec),
            "--out",
            text(&second),
            "--json",
        ]));
        let files = bundle(&first);
        assert_eq!(files, bundle(&second));
        check_bundle(&files);
        assert_eq!(parse(&files, "manifest.json")["repo"], Value::Null);

        let operations = parse(&files, "operations.json");
        let node = &operations["operations"]["getNode"];
        assert_eq!(node["task_id"], "route:GET /nodes/{id}");
        assert_eq!(node["schemas"], json!(["Error", "Node"]));
        assert!(node["responses"]["200"].is_object());
        assert!(node["security"].is_array());
        assert!(files["README.md"].contains("not the behaviour behind it"));
    }
}

#[test]
fn contract_and_evidence_must_agree() {
    let dir = tempdir().expect("tempdir");
    let spec = example("axum", "openapi.yaml");
    let evidence = dir.path().join("evidence.json");
    let original: Value =
        serde_json::from_str(&fs::read_to_string(example("axum", "evidence.json")).unwrap())
            .unwrap();
    let removed = "/components/schemas/Node/properties/id";
    let mut missing = original.clone();
    let entry = missing["elements"]
        .as_object_mut()
        .unwrap()
        .remove(removed)
        .expect("entry");
    let mut orphaned = original.clone();
    orphaned["elements"]["/components/schemas/Gone"] = entry;
    let mut invalid = original;
    invalid["format_version"] = json!("2.0");

    for (sidecar, code, needle) in [
        (missing, "inconsistent_evidence", removed),
        (
            orphaned,
            "inconsistent_evidence",
            "/components/schemas/Gone",
        ),
        (invalid, "invalid_evidence", "2.0"),
    ] {
        fs::write(&evidence, sidecar.to_string()).expect("sidecar");
        let out = dir.path().join("bundle");
        let error = error(&export_pair(&spec, &evidence, &out));
        assert_eq!(error["code"], code);
        assert!(
            error["message"].as_str().unwrap().contains(needle),
            "{error}"
        );
        assert!(!out.exists());
    }
}

#[test]
fn output_directory_must_be_new_or_empty() {
    let dir = tempdir().expect("tempdir");
    let (spec, evidence) = (
        example("axum", "openapi.yaml"),
        example("axum", "evidence.json"),
    );
    success_json(&export_pair(&spec, &evidence, dir.path()));
    let error = error(&export_pair(&spec, &evidence, dir.path()));
    assert_eq!(error["code"], "output_exists");
}

/// Export `spec` with a cited evidence entry for each of `pointers`.
fn export_document(spec: &Value, pointers: &[&str]) -> (tempfile::TempDir, Output) {
    let dir = tempdir().expect("tempdir");
    let elements: serde_json::Map<String, Value> = pointers
        .iter()
        .map(|pointer| {
            let citation = json!({"file": "src/main.rs", "start_line": 1, "end_line": 1});
            let entry = json!({"evidence": "static", "citation": citation});
            ((*pointer).to_owned(), entry)
        })
        .collect();
    let mut sidecar: Value =
        serde_json::from_str(&fs::read_to_string(example("axum", "evidence.json")).unwrap())
            .unwrap();
    sidecar["elements"] = Value::Object(elements);
    let (openapi, evidence) = (
        dir.path().join("openapi.yaml"),
        dir.path().join("evidence.json"),
    );
    fs::write(&openapi, spec.to_string()).expect("spec");
    fs::write(&evidence, sidecar.to_string()).expect("evidence");
    let output = export_pair(&openapi, &evidence, &dir.path().join("out"));
    (dir, output)
}

fn exported_operations(dir: &tempfile::TempDir, output: &Output) -> Value {
    success_json(output);
    let files = bundle(&dir.path().join("out"));
    check_bundle(&files);
    parse(&files, "operations.json")["operations"].clone()
}

#[test]
fn operations_list_the_parameters_and_security_in_force() {
    let parameter = |location: &str, name: &str, example: &str| json!({"in": location, "name": name, "required": true, "schema": {"type": "string"}, "example": example});
    let (id, tenant, own_id) = (
        parameter("path", "id", "shared"),
        json!({"$ref": "#/components/parameters/Tenant"}),
        parameter("path", "id", "own"),
    );
    let own_tenant = parameter("header", "Tenant", "own");
    // The same name elsewhere is another parameter.
    let query_id = parameter("query", "id", "own");
    let spec = json!({
        "openapi": "3.1.0",
        "info": {"title": "t", "version": "1"},
        "security": [{"token": []}],
        "paths": {
            "/nodes/{id}": {
                "parameters": [id, tenant],
                "get": {"operationId": "read", "responses": {}},
                "put": {
                    "operationId": "write",
                    "security": [],
                    "parameters": [own_tenant, own_id],
                    "responses": {},
                },
                "delete": {
                    "operationId": "remove",
                    "security": [{"admin": []}],
                    "parameters": [query_id],
                    "responses": {},
                },
            }
        },
        "components": {"parameters": {"Tenant": parameter("header", "Tenant", "shared")}},
    });
    let operation = "/paths/GET ~1nodes~1{id}";
    let pointers = [
        operation,
        "/paths/PUT ~1nodes~1{id}",
        "/paths/DELETE ~1nodes~1{id}",
        "/paths/PUT ~1nodes~1{id}/parameters/0",
        "/paths/PUT ~1nodes~1{id}/parameters/1",
        "/paths/DELETE ~1nodes~1{id}/parameters/0",
        "/paths/PUT ~1nodes~1{id}/security",
        "/paths/DELETE ~1nodes~1{id}/security",
    ];
    let (dir, output) = export_document(&spec, &pointers);
    let operations = exported_operations(&dir, &output);
    for (key, parameters, security) in [
        ("read", json!([id, tenant]), json!([{"token": []}])),
        ("write", json!([own_tenant, own_id]), json!([])),
        (
            "remove",
            json!([query_id, id, tenant]),
            json!([{"admin": []}]),
        ),
    ] {
        assert_eq!(operations[key]["parameters"], parameters, "{key}");
        assert_eq!(operations[key]["security"], security, "{key}");
    }

    let mut open = spec;
    open.as_object_mut().unwrap().remove("security");
    let (dir, output) = export_document(&open, &pointers);
    let operations = exported_operations(&dir, &output);
    assert_eq!(operations["read"]["security"], Value::Null);
    assert_eq!(operations["write"]["security"], json!([]));
}

#[test]
fn no_operation_is_lost_from_the_index() {
    let operation = |id: Option<&str>| {
        let mut operation = json!({"responses": {}});
        if let Some(id) = id {
            operation["operationId"] = json!(id);
        }
        operation
    };
    let mut spec = json!({
        "openapi": "3.1.0",
        "info": {"title": "t", "version": "1"},
        "paths": {
            "/a": {"get": operation(None), "put": operation(Some("twice"))},
            "/b": {"get": operation(Some("GET /a")), "put": operation(Some("twice"))},
            "/c": {"get": operation(Some("GET /c"))},
            "/*": {"get": operation(None)},
        },
        "x-static-fallback": {"method": "GET", "path": "/*", "responses": {}},
    });
    let pointers = [
        "/paths/GET ~1a",
        "/paths/PUT ~1a",
        "/paths/GET ~1b",
        "/paths/PUT ~1b",
        "/paths/GET ~1c",
        "/paths/GET ~1*",
        "/x-static-fallback",
    ];
    let (dir, output) = export_document(&spec, &pointers);
    let operations = exported_operations(&dir, &output);
    let paths: BTreeMap<&str, &Value> = operations
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, operation)| (key.as_str(), &operation["path"]))
        .collect();
    let expected = json!({
        "/x-static-fallback": "/*", "GET /*": "/*", "GET /a": "/a", "GET /b": "/b",
        "GET /c": "/c", "PUT /a": "/a", "PUT /b": "/b",
    });
    assert_eq!(serde_json::to_value(&paths).unwrap(), expected);

    // An operation that a path item only refers to is missing evidence.
    spec["paths"]["/d"] = json!({"$ref": "#/components/pathItems/D"});
    spec["components"] = json!({"pathItems": {"D": {"get": operation(None)}}});
    let (_dir, output) = export_document(&spec, &pointers);
    let error = error(&output);
    assert_eq!(error["code"], "inconsistent_evidence");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("/paths/GET ~1d")
    );
}

/// The grades and shapes that a sidecar and a contract may hold, in the
/// spelling of the bundle's schema.
#[test]
fn every_exported_shape_matches_the_schema() {
    let dir = tempdir().expect("tempdir");
    let read = |file| fs::read_to_string(example("axum", file)).expect("example");
    let mut evidence: Value = serde_json::from_str(&read("evidence.json")).unwrap();
    let elements = evidence["elements"].as_object_mut().unwrap();
    let grades = ["observed:1", "observed:12", "cited", "static", "inferred"];
    for (index, element) in elements.values_mut().enumerate() {
        element["evidence"] = json!(grades[index % grades.len()]);
        // `nasca verify` reports a missing citation; an export passes it on.
        if index >= grades.len() && index < 2 * grades.len() {
            element.as_object_mut().unwrap().remove("citation");
        }
    }
    assert!(elements.len() > 2 * grades.len());
    evidence.as_object_mut().unwrap().remove("provenance");
    let sidecar = dir.path().join("evidence.json");
    fs::write(&sidecar, evidence.to_string()).expect("sidecar");
    let out = dir.path().join("out");
    success_json(&export_pair(
        &example("axum", "openapi.yaml"),
        &sidecar,
        &out,
    ));
    let files = bundle(&out);
    check_bundle(&files);
    assert_eq!(parse(&files, "manifest.json")["commit"], Value::Null);

    // Every method and parameter location, and nulls where a value may be.
    let mut item = serde_json::Map::new();
    let mut pointers = Vec::new();
    for method in [
        "get", "put", "post", "delete", "options", "head", "patch", "trace",
    ] {
        let parameters: Vec<Value> = ["path", "query", "header", "cookie"]
            .iter()
            .map(|location| json!({"in": location, "name": "id"}))
            .collect();
        let operation = json!({"parameters": parameters, "responses": null});
        let pointer = format!("/paths/{} ~1a", method.to_uppercase());
        pointers.extend((0..4).map(|index| format!("{pointer}/parameters/{index}")));
        pointers.push(pointer);
        item.insert(method.to_owned(), operation);
    }
    let spec = json!({
        "openapi": "3.1.0", "info": {"title": "t", "version": "1"},
        "security": null, "paths": {"/a": item},
    });
    let pointers: Vec<&str> = pointers.iter().map(String::as_str).collect();
    let (dir, output) = export_document(&spec, &pointers);
    let operations = exported_operations(&dir, &output);
    assert_eq!(operations["TRACE /a"]["responses"], json!({}));
}
