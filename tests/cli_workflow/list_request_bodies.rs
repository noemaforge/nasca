//! A request body that is a JSON array: the `items` of its draft describe
//! one entry, by a shared schema or inline.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

const GO_LIST_REQ: &str = r#"package main

import "net/http"

type BatchItem struct {
	ID   string `json:"id"`
	Code int    `json:"code"`
}

func routes(mux *http.ServeMux) { mux.HandleFunc("POST /batches", createBatches) }

func createBatches(w http.ResponseWriter, r *http.Request) {
	var items []BatchItem
	decode(r, &items)
	writeStatus(w, http.StatusCreated)
}
"#;

const STANDALONE: &[&str] = &[
    "verify",
    "--strict",
    "--spec",
    "openapi.yaml",
    "--evidence",
    "evidence.json",
];

fn nasca(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
        .current_dir(root)
        .env("GIT_CEILING_DIRECTORIES", root)
        .args(args)
        .arg("--json")
        .output()
        .expect("nasca")
}

fn success(root: &Path, args: &[&str]) -> Value {
    let output = nasca(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).expect("json")
}

fn cite(file: &str, source: &str, needle: &str) -> Value {
    let (at, line) = source
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains(needle))
        .expect("line");
    json!({"file": file, "start_line": at + 1, "end_line": at + 1, "snippet": line})
}

fn field(kind: &str, file: &str, source: &str, needle: &str) -> Value {
    json!({"schema_type": kind, "required": true, "citation": cite(file, source, needle)})
}

fn submit(root: &Path, task: &Value, draft: &Value) -> Value {
    let path = root.join("draft.json");
    fs::write(&path, draft.to_string()).expect("draft");
    let claim = task["claim_id"].as_str().expect("claim");
    let draft = path.to_str().expect("path");
    success(root, &["submit", draft, "--claim-id", claim])
}

#[test]
fn list_request_body_ref_and_inline_roundtrip_verify_probe_and_port_gate() {
    // 1. Go repo with `$ref` list request body (`[]BatchItem`).
    let go_dir = tempfile::tempdir().expect("go tempdir");
    let go_root = go_dir.path();
    fs::write(go_root.join("main.go"), GO_LIST_REQ).expect("main.go");
    fs::write(go_root.join("go.mod"), "module example.com/b\n\ngo 1.24\n").expect("go.mod");
    success(go_root, &["init"]);
    success(go_root, &["discover", "--schemas", "all"]);

    let schema_claim = success(go_root, &["next", "--kind", "schema"]);
    let schema_task = &schema_claim["tasks"][0];
    let schema_said = submit(
        go_root,
        schema_task,
        &json!({
            "kind": "schema",
            "task_id": schema_task["task_id"],
            "name": "BatchItem",
            "source_kind": schema_task["source_kind"],
            "citation": schema_task["source_spans"]["declaration_span"],
            "properties": {
                "id": field("string", "main.go", GO_LIST_REQ, "`json:\"id\"`"),
                "code": field("integer", "main.go", GO_LIST_REQ, "`json:\"code\"`"),
            },
        }),
    );
    assert_eq!(schema_said["dropped"], 0, "{schema_said}");

    let route_claim = success(go_root, &["next", "--kind", "route"]);
    let route_task = &route_claim["tasks"][0];
    let route_cite = cite("main.go", GO_LIST_REQ, "/batches\"");
    let items_cite = cite("main.go", GO_LIST_REQ, "var items []BatchItem");
    let route_said = submit(
        go_root,
        route_task,
        &json!({
            "kind": "route",
            "task_id": route_task["task_id"],
            "method": "POST",
            "path": "/batches",
            "transport": "http",
            "operation_citation": route_cite,
            "handler_citation": route_cite,
            "request_body": {
                "content_type": "application/json",
                "required": true,
                "items": {
                    "schema_type": "object",
                    "schema_ref": "BatchItem",
                    "citation": items_cite,
                },
                "citation": items_cite,
            },
            "responses": {
                "201": {
                    "citation": cite("main.go", GO_LIST_REQ, "StatusCreated"),
                },
            },
        }),
    );
    assert_eq!(route_said["dropped"], 0, "{route_said}");

    success(go_root, &["assemble"]);
    let yaml = fs::read_to_string(go_root.join("openapi.yaml")).expect("openapi.yaml");
    assert!(yaml.contains("type: \"array\""), "{yaml}");
    assert!(yaml.contains("#/components/schemas/BatchItem"), "{yaml}");

    // Standalone strict verification passes.
    let verify = success(go_root, STANDALONE);
    assert_eq!(
        verify["stale"].as_array().map(Vec::len),
        Some(0),
        "{verify}"
    );

    // Probe plan emits an array JSON example body with schema fields.
    let plan = success(go_root, &["probe", "--plan-from-spec"]);
    let plan_path = plan["path"]
        .as_str()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| go_root.join("nasca.probe.toml"));
    let plan_toml = fs::read_to_string(&plan_path).expect("plan toml");
    assert!(plan_toml.contains("code = 0"), "{plan_toml}");

    // 2. Second repo with inline object list request body matching the same shape.
    let inline_dir = tempfile::tempdir().expect("inline tempdir");
    let inline_root = inline_dir.path();
    fs::write(inline_root.join("main.go"), GO_LIST_REQ).expect("main.go");
    fs::write(
        inline_root.join("go.mod"),
        "module example.com/b\n\ngo 1.24\n",
    )
    .expect("go.mod");
    success(inline_root, &["init"]);
    success(inline_root, &["discover", "--schemas", "all"]);
    let route_claim2 = success(inline_root, &["next", "--kind", "route"]);
    let route_task2 = &route_claim2["tasks"][0];
    let route_said2 = submit(
        inline_root,
        route_task2,
        &json!({
            "kind": "route",
            "task_id": route_task2["task_id"],
            "method": "POST",
            "path": "/batches",
            "transport": "http",
            "operation_citation": route_cite,
            "handler_citation": route_cite,
            "request_body": {
                "content_type": "application/json",
                "required": true,
                "items": {
                    "schema_type": "object",
                    "properties": {
                        "id": field("string", "main.go", GO_LIST_REQ, "`json:\"id\"`"),
                        "code": field("integer", "main.go", GO_LIST_REQ, "`json:\"code\"`"),
                    },
                    "citation": items_cite,
                },
                "citation": items_cite,
            },
            "responses": {
                "201": {
                    "citation": cite("main.go", GO_LIST_REQ, "StatusCreated"),
                },
            },
        }),
    );
    assert_eq!(route_said2["dropped"], 0, "{route_said2}");
    success(inline_root, &["assemble"]);
    let verify2 = success(inline_root, STANDALONE);
    assert_eq!(
        verify2["stale"].as_array().map(Vec::len),
        Some(0),
        "{verify2}"
    );

    // Port gate accepts `$ref` list request body vs inline list request body of equal shape.
    let gate = nasca(
        go_root,
        &[
            "changes",
            "--profile",
            "port",
            "--spec-a",
            go_root.join("openapi.yaml").to_str().expect("a"),
            "--spec-b",
            inline_root.join("openapi.yaml").to_str().expect("b"),
            "--evidence-a",
            go_root.join("evidence.json").to_str().expect("ea"),
            "--evidence-b",
            inline_root.join("evidence.json").to_str().expect("eb"),
            "--repo",
            inline_root.to_str().expect("repo"),
        ],
    );
    assert!(
        gate.status.success(),
        "port gate failed: {}\n{}",
        String::from_utf8_lossy(&gate.stdout),
        String::from_utf8_lossy(&gate.stderr)
    );
}
