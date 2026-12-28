//! A response whose body is a JSON array: the `items` of its draft say what the
//! entries are, by a shared schema or inline.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::core::evidence::ElementKind;
use nasca::io::citation_reader::{AnchorLanguage, AnchorRules, AnchorTarget};
use serde_json::{Value, json};

const GO: &str = r#"package main

import "net/http"

type Attempt struct {
	ID   string `json:"id"`
	Code int    `json:"code"`
}

func routes(mux *http.ServeMux) { mux.HandleFunc("GET /attempts", attempts) }

func attempts(w http.ResponseWriter, r *http.Request) {
	out := make([]Attempt, 0)
	other := load()
	writeJSON(w, http.StatusOK, out)
}
"#;

const BLOOD: &str = r#"fn routes(mut b: http.RouterBuilder) fails { http.RouteConflict } {
    b.route(.Get, "/attempts", attempts)?
}
pub struct Attempt {
    id: str
    code: i64
}
fn attempts(req: http.Request) -> http.Response {
    json_line(200, all().map { r => Attempt { id: r.id, code: r.code } })
}
"#;

/// Checks the two committed files, without the workspace that made them.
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

/// A field of the entries, cited at the line that has `needle`.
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

/// Drafts `GET /attempts` with `items` as the entries of its 200 response, and
/// assembles the contract. Returns what `submit` said of the route.
fn contract(root: &Path, file: &str, source: &str, needle: &str, items: &Value) -> Value {
    fs::write(root.join(file), source).expect("source");
    success(root, &["init"]);
    if file.ends_with(".go") {
        fs::write(root.join("go.mod"), "module example.com/a\n\ngo 1.24\n").expect("module");
        success(root, &["discover", "--schemas", "all"]);
        let claim = success(root, &["next", "--kind", "schema"]);
        let task = &claim["tasks"][0];
        assert_eq!(task["target_key"], "Attempt", "{claim}");
        let said = submit(
            root,
            task,
            &json!({
                "kind": "schema", "task_id": task["task_id"], "name": "Attempt",
                "source_kind": task["source_kind"],
                "citation": task["source_spans"]["declaration_span"],
                "properties": {
                    "id": field("string", file, source, "`json:\"id\"`"),
                    "code": field("integer", file, source, "`json:\"code\"`"),
                },
            }),
        );
        assert_eq!(said["dropped"], 0, "{said}");
    } else {
        let route = cite(file, source, "\"/attempts\"");
        let line = route["start_line"].to_string();
        let snippet = route["snippet"].as_str().expect("snippet");
        #[rustfmt::skip]
        success(root, &[
            "register-route", "--method", "GET", "--path", "/attempts", "--file", file,
            "--start-line", &line, "--end-line", &line, "--snippet", snippet,
        ]);
    }
    let claim = success(root, &["next", "--kind", "route"]);
    let task = &claim["tasks"][0];
    let route = cite(file, source, "/attempts\"");
    let said = submit(
        root,
        task,
        &json!({
            "kind": "route", "task_id": task["task_id"], "method": "GET", "path": "/attempts",
            "transport": "http", "operation_citation": route, "handler_citation": route,
            "responses": {"200": {
                "content_type": "application/json", "items": items,
                "citation": cite(file, source, needle),
            }},
        }),
    );
    success(root, &["assemble"]);
    said
}

fn go_items(needle: &str) -> Value {
    json!({"schema_type": "object", "schema_ref": "Attempt",
           "citation": cite("main.go", GO, needle)})
}

fn go(items: &Value) -> (tempfile::TempDir, Value) {
    let root = tempfile::tempdir().expect("directory");
    let said = contract(root.path(), "main.go", GO, "StatusOK", items);
    (root, said)
}

fn blood_items(citation: &Value) -> Value {
    let source = BLOOD;
    json!({"schema_type": "object", "citation": citation, "properties": {
        "id": field("string", "main.blood", source, "    id: str"),
        "code": field("integer", "main.blood", source, "    code: i64"),
    }})
}

fn blood(items: &Value) -> (tempfile::TempDir, Value) {
    let root = tempfile::tempdir().expect("directory");
    let said = contract(root.path(), "main.blood", BLOOD, "json_line(200", items);
    (root, said)
}

fn port_gate(from: &Path, to: &Path) -> Output {
    let spec = |root: &Path| root.join("openapi.yaml").display().to_string();
    let source = to.display().to_string();
    #[rustfmt::skip]
    let output = nasca(from, &[
        "changes", "--profile", "port", "--spec-a", &spec(from), "--spec-b", &spec(to),
        "--port-source", &source,
    ]);
    output
}

fn spec(root: &Path) -> Value {
    let text = fs::read_to_string(root.join("openapi.yaml")).expect("contract");
    serde_yaml_ng::from_str(&text).expect("yaml")
}

fn body(root: &Path) -> Value {
    let response = &spec(root)["paths"]["/attempts"]["get"]["responses"]["200"];
    response["content"]["application/json"]["schema"].clone()
}

#[test]
fn a_port_with_the_same_list_passes_the_gate() {
    let (from, said) = go(&go_items("make([]Attempt"));
    assert_eq!(said["dropped"], 0, "{said}");
    assert_eq!(
        body(from.path()),
        json!({"type": "array", "items": {"$ref": "#/components/schemas/Attempt"}})
    );
    let (to, said) = blood(&blood_items(&cite("main.blood", BLOOD, "json_line(200")));
    assert_eq!(said["dropped"], 0, "{said}");
    let schema = body(to.path());
    assert_eq!(schema["type"], "array");
    assert_eq!(schema["items"]["required"], json!(["code", "id"]));
    for root in [&from, &to] {
        let output = nasca(root.path(), STANDALONE);
        let verified: Value = serde_json::from_slice(&output.stdout).expect("json");
        assert_eq!(verified["stale"], json!([]), "{verified}");
        assert_eq!(verified["missing_evidence"], json!([]), "{verified}");
        assert_eq!(verified["orphan_evidence"], json!([]), "{verified}");
    }
    let output = port_gate(from.path(), to.path());
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_port_whose_entries_differ_fails_the_gate() {
    let (from, _) = go(&go_items("make([]Attempt"));
    let mut items = blood_items(&cite("main.blood", BLOOD, "json_line(200"));
    items["properties"]
        .as_object_mut()
        .expect("fields")
        .remove("code");
    let (to, said) = blood(&items);
    assert_eq!(said["dropped"], 0, "{said}");
    let output = port_gate(from.path(), to.path());
    assert_eq!(output.status.code(), Some(3), "{output:?}");
}

#[test]
fn entries_are_dropped_when_the_citation_does_not_show_their_schema() {
    // The line shows the response, which is enough for its status only.
    let (root, said) = go(&go_items("StatusOK"));
    assert_eq!(said["dropped"], 1, "{said}");
    let drop = &said["drops"][0];
    assert_eq!(drop["pointer"], "/paths/GET ~1attempts/responses/200/items");
    assert_eq!(drop["drop_reason"], "anchorMismatch");
    assert_eq!(body(root.path()), Value::Null);
}

#[test]
fn inline_entries_are_dropped_when_the_citation_does_not_show_the_response() {
    let (root, said) = blood(&blood_items(&cite("main.blood", BLOOD, "    id: str")));
    assert_eq!(said["dropped"], 1, "{said}");
    assert_eq!(body(root.path()), Value::Null);
}

#[test]
fn verify_finds_entries_whose_citation_does_not_show_their_schema() {
    let (root, _) = go(&go_items("make([]Attempt"));
    // The evidence is moved to a line without the name.
    let path = root.path().join("evidence.json");
    let mut evidence: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("evidence")).expect("json");
    let element = &mut evidence["elements"]["/paths/GET ~1attempts/responses/200/items"];
    assert!(element.is_object(), "{evidence}");
    let line = cite("main.go", GO, "load()")["start_line"].clone();
    element["citation"]["start_line"] = line.clone();
    element["citation"]["end_line"] = line;
    fs::write(&path, evidence.to_string()).expect("evidence");
    let output = nasca(root.path(), STANDALONE);
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(said.contains("anchorMismatch"), "{said}");
    assert!(said.contains("responses/200/items"), "{said}");
}

#[test]
fn a_status_that_does_not_exist_matches_no_entries() {
    let anchors = |code, text| {
        AnchorRules::empty().matches_in(
            ElementKind::ResponseField,
            &AnchorTarget::StatusCode(code),
            text,
            AnchorLanguage::Go,
        )
    };
    assert!(anchors(200, "write(w, 200, out)"));
    assert!(!anchors(201, "write(w, 200, out)"));
    // 0 stands for a target that no citation can show.
    assert!(!anchors(0, "write(w, 0, out)"));
}
