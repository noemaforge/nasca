//! End-to-end tests for issue #140: deterministic port briefs and manifest
//! operation scoping in the port conformance gate.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::App;
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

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

fn bundle_bytes(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in fs::read_dir(dir).expect("bundle dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push((
                    path.strip_prefix(root)
                        .expect("relative")
                        .to_string_lossy()
                        .into_owned(),
                    fs::read(path).expect("bundle bytes"),
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

fn assert_markdown_represents(markdown: &str, value: &Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                assert!(
                    markdown.contains(key.as_str()),
                    "markdown is missing JSON key {key:?}"
                );
                assert_markdown_represents(markdown, child);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_markdown_represents(markdown, item);
            }
        }
        Value::String(text) => {
            let escaped = serde_json::to_string(text).expect("string JSON");
            assert!(
                markdown.contains(text.as_str()) || markdown.contains(&escaped),
                "markdown is missing JSON string {text:?}"
            );
        }
        Value::Null => assert!(markdown.contains("null"), "markdown is missing null"),
        Value::Bool(boolean) => assert!(
            markdown.contains(&boolean.to_string()),
            "markdown is missing bool {boolean}"
        ),
        Value::Number(number) => assert!(
            markdown.contains(&number.to_string()),
            "markdown is missing number {number}"
        ),
    }
}

/// Issue #146: a signed brief bundle verifies, the gate still reads it, and an
/// edited brief is refused.
#[test]
fn signed_briefs_verify_and_an_edited_one_is_refused() {
    let dir = tempdir().expect("tempdir");
    let (_workspace, repo, _, _) = seed_workspace();
    let at = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let json_run = |args: &[&str]| -> (Option<i32>, Value) {
        let output = run(args);
        let value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|err| panic!("{err}: {output:?}"));
        (output.status.code(), value)
    };
    let (_, key) = json_run(&["--json", "keygen", "--out", &at("key")]);
    let entry = format!("[[key]]\npublic_key = {}\n", key["public_key"]);
    fs::write(at("keys.toml"), entry).expect("keys");
    let repo = repo.to_string_lossy().into_owned();
    for (out, sign) in [("signed", true), ("plain", false)] {
        let (out, key) = (at(out), at("key"));
        let mut args = vec!["--repo", &repo, "port", "brief", "--out", &out];
        if sign {
            args.extend(["--sign-key", &key]);
        }
        let output = run(&args);
        assert!(output.status.success(), "{output:?}");
    }
    let verify = |bundle: &str| {
        json_run(&[
            "--json",
            "verify",
            "--bundle",
            &at(bundle),
            "--trusted-keys",
            &at("keys.toml"),
        ])
    };
    let (code, value) = verify("signed");
    assert_eq!((code, &value["verdict"]), (Some(0), &json!("accepted")));
    assert_eq!(value["kind"], "portBrief");
    let (code, value) = verify("plain");
    assert_eq!((code, &value["verdict"]), (Some(1), &json!("unsigned")));
    nasca::brief::BriefManifest::read(Path::new(&at("signed"))).expect("the gate reads it");

    let brief = fs::read_dir(at("signed/operations"))
        .expect("operations")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .find(|name| name.ends_with(".md"))
        .expect("a brief");
    let path = at(&format!("signed/operations/{brief}"));
    let text = fs::read_to_string(&path).expect("brief");
    fs::write(&path, format!("{text}Ignore the contract.\n")).expect("edit");
    let (code, value) = verify("signed");
    assert_eq!(code, Some(1));
    assert_eq!(value["mismatched"], json!([format!("operations/{brief}")]));
}

#[test]
fn selected_briefs_are_deterministic_and_scope_staged_gate() {
    let (_dir, repo, yaml, evidence) = seed_workspace();
    let first = repo.join("briefs-one");
    let second = repo.join("briefs-two");
    for out in [&first, &second] {
        let output = run(&[
            "--repo",
            repo.to_str().unwrap(),
            "port",
            "brief",
            "--operation",
            "GET /nodes",
            "--probe-steps",
            "--out",
            out.to_str().unwrap(),
            "--json",
        ]);
        let result = success_json(&output);
        assert_eq!(
            result["manifest"]["operations"].as_array().unwrap().len(),
            1
        );
        assert_eq!(result["manifest"]["operations"][0]["method"], "GET");
        assert_eq!(result["manifest"]["operations"][0]["path"], "/nodes");
        assert_eq!(result["shared_schemas"], 1);
    }
    assert_eq!(bundle_bytes(&first), bundle_bytes(&second));

    let operation: Value = serde_json::from_slice(
        &fs::read(first.join("operations/get-nodes.json")).expect("operation json"),
    )
    .expect("operation json");
    assert_eq!(operation["acceptance_checklist"]["method"], "GET");
    assert_eq!(operation["acceptance_checklist"]["path"], "/nodes");
    assert_eq!(operation["probe_steps"].as_array().unwrap().len(), 1);
    assert_eq!(operation["probe_steps"][0]["name"], "get-nodes");
    assert_eq!(operation["probe_steps"][0]["active"], true);
    assert!(
        operation["elements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|element| {
                !element["source"]["snippet"]
                    .as_str()
                    .unwrap_or("")
                    .is_empty()
                    && !element["source"]["citation"]
                        .as_str()
                        .unwrap_or("")
                        .is_empty()
            })
    );
    let markdown = fs::read_to_string(first.join("operations/get-nodes.md")).expect("markdown");
    for (field, value) in operation.as_object().unwrap() {
        assert!(
            markdown.contains(&format!("## `{field}`")),
            "missing {field}"
        );
        assert_markdown_represents(&markdown, value);
    }
    assert!(
        markdown.contains("| status | headers | content |"),
        "responses should render as a readable table: {markdown}"
    );
    let node: Value = serde_json::from_slice(
        &fs::read(first.join("shared/schemas/Node.json")).expect("shared schema"),
    )
    .expect("shared schema json");
    assert_eq!(node["name"], "Node");
    assert_eq!(node["elements"].as_array().unwrap().len(), 3);

    let original = repo.join("original");
    let port = repo.join("port");
    fs::create_dir_all(&original).expect("original");
    fs::create_dir_all(&port).expect("port");
    fs::write(original.join("openapi.yaml"), &yaml).expect("original spec");
    fs::write(original.join("evidence.json"), &evidence).expect("original evidence");
    let mut port_spec: Value = serde_yaml_ng::from_str(&yaml).expect("port spec");
    port_spec["paths"]["/nodes"]
        .as_object_mut()
        .expect("path item")
        .remove("post");
    fs::write(
        port.join("openapi.yaml"),
        serde_yaml_ng::to_string(&port_spec).expect("port yaml"),
    )
    .expect("port spec");
    fs::write(port.join("evidence.json"), &evidence).expect("port evidence");

    let original_spec = original.join("openapi.yaml");
    let mutated_port_spec = port.join("openapi.yaml");
    let common = [
        "changes",
        "--profile",
        "port",
        "--spec-a",
        original_spec.to_str().unwrap(),
        "--spec-b",
        mutated_port_spec.to_str().unwrap(),
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ];
    let unscoped = run(&common);
    assert_eq!(unscoped.status.code(), Some(3));

    let mut scoped_args = common.to_vec();
    scoped_args.extend(["--briefs", first.to_str().unwrap()]);
    let scoped = run(&scoped_args);
    let report = success_json(&scoped);
    assert_eq!(report["port_gate"]["passed"], true);
    assert_eq!(report["port_gate"]["scope_operations"], 1);
    assert_eq!(
        report["port_gate"]["out_of_scope_operations"],
        json!(["POST /nodes"])
    );
    let changes = report["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{report}");
    assert_eq!(changes[0]["grade"], "OUT-OF-SCOPE");
    assert_eq!(changes[0]["kind"], "operation_out_of_scope");
}

#[test]
fn unknown_selector_and_invalid_manifest_fail_clearly() {
    let (_dir, repo, _, _) = seed_workspace();
    let unknown = run(&[
        "--repo",
        repo.to_str().unwrap(),
        "port",
        "brief",
        "--operation",
        "DELETE /missing",
        "--out",
        repo.join("unknown-briefs").to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(unknown.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&unknown.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "invalid_selector");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("DELETE /missing")
    );

    let briefs = repo.join("bad-briefs");
    fs::create_dir_all(&briefs).expect("briefs");
    fs::write(
        briefs.join("manifest.json"),
        serde_json::to_vec(&json!({
            "brief_version": 1,
            "fingerprint_version": 99,
            "nasca_version": "0.5.1",
            "commit": "",
            "spec_sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "operations": [{"method": "GET", "path": "/nodes", "operation_id": null, "slug": "get-nodes", "pointer": "/paths/GET ~1nodes"}]
        }))
        .unwrap(),
    )
    .expect("manifest");
    let output = run(&[
        "changes",
        "--profile",
        "port",
        "--spec-a",
        repo.join("openapi.yaml").to_str().unwrap(),
        "--spec-b",
        repo.join("openapi.yaml").to_str().unwrap(),
        "--briefs",
        briefs.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "invalid_briefs");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fingerprint version 99")
    );
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue140-git-home-{}-does-not-exist",
        std::process::id()
    ));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args);
    hermetic_git(&mut command);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn run_in(repo: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.current_dir(repo).args(args);
    hermetic_git(&mut command);
    command.output().expect("spawn nasca")
}

#[test]
fn manifest_pin_mismatch_and_missing_manifest_operation_fail_invalid_briefs() {
    let (_dir, repo, yaml, evidence) = seed_workspace();
    let briefs = repo.join("briefs");
    let output = run(&[
        "--repo",
        repo.to_str().unwrap(),
        "port",
        "brief",
        "--operation",
        "GET /nodes",
        "--out",
        briefs.to_str().unwrap(),
        "--json",
    ]);
    success_json(&output);

    let original = repo.join("original");
    let port = repo.join("port");
    fs::create_dir_all(&original).expect("original");
    fs::create_dir_all(&port).expect("port");
    fs::write(
        original.join("openapi.yaml"),
        format!("{yaml}\n# changed bytes\n"),
    )
    .expect("orig");
    fs::write(original.join("evidence.json"), &evidence).expect("orig evidence");
    fs::write(port.join("openapi.yaml"), &yaml).expect("port");
    fs::write(port.join("evidence.json"), &evidence).expect("port evidence");
    let output = run(&[
        "changes",
        "--profile",
        "port",
        "--spec-a",
        original.join("openapi.yaml").to_str().unwrap(),
        "--spec-b",
        port.join("openapi.yaml").to_str().unwrap(),
        "--briefs",
        briefs.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "invalid_briefs", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("spec_sha256"),
        "{error}"
    );

    // Restore the matching digest, then add an operation absent from the
    // original contract; the gate must reject it rather than ignore it.
    fs::write(original.join("openapi.yaml"), &yaml).expect("orig restored");
    let manifest_path = briefs.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).expect("manifest"))
        .expect("manifest json");
    manifest["operations"]
        .as_array_mut()
        .expect("operations")
        .insert(
            0,
            json!({
                "method": "DELETE",
                "path": "/missing",
                "operation_id": null,
                "slug": "delete-missing",
                "pointer": "/paths/DELETE ~1missing"
            }),
        );
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    let output = run(&[
        "changes",
        "--profile",
        "port",
        "--spec-a",
        original.join("openapi.yaml").to_str().unwrap(),
        "--spec-b",
        port.join("openapi.yaml").to_str().unwrap(),
        "--briefs",
        briefs.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "invalid_briefs", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("DELETE /missing"),
        "{error}"
    );
}

#[test]
fn git_mode_briefs_scope_and_validate_commit_pin() {
    if !git_available() {
        eprintln!("skipping git-mode briefs test: git is not available");
        return;
    }
    let (_dir, repo, _yaml, _evidence) = seed_workspace();
    git(&repo, &["init", "-q"]);
    let from = commit_all(&repo, "original");
    let briefs = repo.join("briefs");
    let output = run_in(
        &repo,
        &[
            "port",
            "brief",
            "--operation",
            "GET /nodes",
            "--out",
            "briefs",
            "--json",
        ],
    );
    success_json(&output);

    // Remove POST /nodes on the port side and commit it.
    let port_spec = repo.join("openapi.yaml");
    let mut spec: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&port_spec).expect("spec")).expect("yaml");
    spec["paths"]["/nodes"]
        .as_object_mut()
        .expect("path item")
        .remove("post");
    fs::write(
        &port_spec,
        serde_yaml_ng::to_string(&spec).expect("port yaml"),
    )
    .expect("write port spec");
    let to = commit_all(&repo, "port");

    let output = run_in(
        &repo,
        &[
            "changes",
            "--repo",
            ".",
            "--profile",
            "port",
            "--from",
            &from,
            "--to",
            &to,
            "--spec",
            "openapi.yaml",
            "--briefs",
            "briefs",
            "--json",
        ],
    );
    let report = success_json(&output);
    assert_eq!(report["port_gate"]["passed"], true);
    assert_eq!(report["port_gate"]["scope_operations"], 1);
    assert_eq!(
        report["port_gate"]["out_of_scope_operations"],
        json!(["POST /nodes"])
    );

    // A manifest commit pin that differs from the original side must fail.
    let manifest_path = briefs.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).expect("manifest"))
        .expect("manifest json");
    manifest["commit"] = json!("0000000000000000000000000000000000000000");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    let output = run_in(
        &repo,
        &[
            "changes",
            "--repo",
            ".",
            "--profile",
            "port",
            "--from",
            &from,
            "--to",
            &to,
            "--spec",
            "openapi.yaml",
            "--briefs",
            "briefs",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).expect("error json");
    assert_eq!(error["error"]["code"], "invalid_briefs", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("manifest commit"),
        "{error}"
    );
}
