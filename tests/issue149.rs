//! Issue #149: probe steps that send contract-violating input, expect a
//! refusal, and never count as proof that an operation works.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

use nasca::io::probe_runner::{BaseUrlPolicy, ProbePlan};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const APP: &str = r#"const express = require('express');
const app = express();

app.get('/products', listProducts);
app.post('/products', createProduct);

function listProducts(req, res) {
  const limit = Number(req.query.limit);
  if (!(limit >= 1 && limit <= 100)) return res.status(422).json({});
  res.status(200).json([]);
}

function createProduct(req, res) {
  const name = req.body.name;
  if (typeof name !== 'string') return res.status(422).json({});
  res.status(201).json({});
}
"#;

fn nasca(repo: &Path, args: &[&str], input: Option<&Value>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .args(args)
        .args(["--repo", repo.to_str().expect("utf8")])
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nasca");
    let mut stdin = child.stdin.take().expect("stdin");
    if let Some(input) = input {
        stdin
            .write_all(input.to_string().as_bytes())
            .expect("write input");
    }
    drop(stdin);
    child.wait_with_output().expect("wait")
}

fn text(repo: &Path, args: &[&str], input: Option<&Value>) -> String {
    let output = nasca(repo, args, input);
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stdout}{stderr}");
    stdout
}

fn ok(repo: &Path, args: &[&str], input: Option<&Value>) -> Value {
    let stdout = text(repo, &[args, &["--json"]].concat(), input);
    serde_json::from_str(&stdout).expect(&stdout)
}

fn cite(line: usize) -> Value {
    let snippet = APP.lines().nth(line - 1).expect("line");
    json!({"file": "app.js", "start_line": line, "end_line": line, "snippet": snippet})
}

/// `GET /products?limit=1..100` and `POST /products` with a required name.
fn workspace() -> TempDir {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(
        repo.join("package.json"),
        r#"{"dependencies": {"express": "4"}}"#,
    )
    .expect("package");
    fs::write(repo.join("app.js"), APP).expect("source");
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    ok(repo, &["discover"], None);
    let batch = ok(repo, &["next", "--kind", "route", "--batch", "9"], None);
    let claim = batch["claim_id"].as_str().expect("claim");
    let list = json!({
        "kind": "route",
        "task_id": "route:GET /products",
        "method": "GET",
        "path": "/products",
        "transport": "http",
        "operation_citation": cite(4),
        "handler_citation": cite(7),
        "parameters": [{
            "name": "limit", "in": "query", "required": true, "schema_type": "integer",
            "citation": cite(8),
            "minimum": {"value": 1, "citation": cite(9)},
            "maximum": {"value": 100, "citation": cite(9)},
        }],
        "responses": {"200": {"description": "Products", "citation": cite(10)}},
    });
    let create = json!({
        "kind": "route",
        "task_id": "route:POST /products",
        "method": "POST",
        "path": "/products",
        "transport": "http",
        "operation_citation": cite(5),
        "handler_citation": cite(13),
        "request_body": {
            "content_type": "application/json",
            "required": true,
            "citation": cite(14),
            "properties": {
                "name": {"schema_type": "string", "required": true, "citation": cite(14)},
            },
        },
        "responses": {"201": {"description": "Created", "citation": cite(16)}},
    });
    for draft in [list, create] {
        let result = ok(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
        assert_eq!(result["dropped"], 0, "{result}");
    }
    dir
}

/// Read one request, and give its method, target and body.
fn request(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut data = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let text = String::from_utf8_lossy(&data).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().expect("length"));
            if body.len() >= length {
                let mut first = head.lines().next()?.split(' ');
                let (method, target) = (first.next()?, first.next()?);
                return Some((method.to_owned(), target.to_owned(), body.to_owned()));
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(read) => data.extend_from_slice(&chunk[..read]),
        }
    }
}

/// Serve `answer` on a free port. The thread ends with the test process.
fn serve(answer: fn(&str, &str, &str) -> u16) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let Some((method, target, body)) = request(&mut stream) else {
                continue;
            };
            let status = answer(&method, &target, &body);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            );
        }
    });
    url
}

/// The server that the contract describes.
fn conformant(method: &str, target: &str, body: &str) -> u16 {
    if method == "GET" {
        let limit = target.split_once("limit=").map(|(_, value)| value);
        match limit.and_then(|value| value.parse::<i64>().ok()) {
            Some(1..=100) => 200,
            _ => 422,
        }
    } else {
        let body: Value = serde_json::from_str(body).unwrap_or_default();
        if body["name"].is_string() { 201 } else { 422 }
    }
}

/// Generate a plan with negative steps, and point it at `url`.
fn plan(repo: &Path, url: &str) -> String {
    ok(
        repo,
        &["probe", "--plan-from-spec", "--negative", "--force"],
        None,
    );
    let path = repo.join("nasca.probe.toml");
    let plan = fs::read_to_string(&path).expect("plan");
    let plan = plan.replace("http://127.0.0.1:8080", url);
    fs::write(&path, &plan).expect("plan");
    plan
}

/// Uncomment the steps for `POST`, and allow them when `opt_in` is set.
fn with_mutations(plan: &str, opt_in: bool) -> String {
    let mut steps: Vec<String> = Vec::new();
    for line in plan.lines() {
        let bare = line.strip_prefix("# ").unwrap_or(line);
        let is_toml = bare == "[[steps]]"
            || bare.split_once(" = ").is_some_and(|(key, _)| {
                [
                    "name",
                    "method",
                    "path",
                    "json",
                    "expect_status",
                    "negative",
                ]
                .contains(&key)
            });
        steps.push(if is_toml { bare } else { line }.to_owned());
    }
    steps.join("\n").replace(
        "allow_negative_mutations = false",
        &format!("allow_negative_mutations = {opt_in}"),
    )
}

/// The verdict of each negative step by its rule and field.
fn verdicts(result: &Value) -> BTreeMap<String, String> {
    result["steps"]
        .as_array()
        .expect("steps")
        .iter()
        .filter(|step| !step["negative"].is_null())
        .map(|step| {
            let spec = &step["negative"]["spec"];
            let text = |value: &Value| value.as_str().unwrap_or("none").to_owned();
            (
                format!("{} {}", text(&spec["rule"]), text(&spec["field"])),
                text(&step["negative"]["verdict"]),
            )
        })
        .collect()
}

fn evidence(repo: &Path) -> String {
    ok(repo, &["assemble"], None);
    fs::read_to_string(repo.join("evidence.json")).expect("evidence")
}

#[test]
fn a_conformant_server_passes_and_proves_nothing_else() {
    let dir = workspace();
    let repo = dir.path();
    plan(repo, &serve(conformant));
    let result = ok(repo, &["probe"], None);
    let expected = [
        "maximum limit",
        "minimum limit",
        "required limit",
        "type limit",
    ];
    let verdicts = verdicts(&result);
    assert_eq!(verdicts.keys().collect::<Vec<_>>(), expected, "{result}");
    assert!(verdicts.values().all(|verdict| verdict == "rejected"));
    assert_eq!(
        result["negative"],
        json!({"passed": 4, "failed": 0, "blocked": 0, "unanswered": 0})
    );
    assert_eq!(result["confirmed"], 0);
    assert_eq!(result["requeues_enqueued"], 0);

    // A refusal does not show that the operation works.
    assert!(!evidence(repo).contains("observed"));
    let explained = text(repo, &["explain", "GET /products", "--json"], None);
    assert!(!explained.contains("invalid-limit"), "{explained}");
}

#[test]
fn accepted_garbage_is_a_failure_that_names_the_rule() {
    let dir = workspace();
    let repo = dir.path();
    // Everything goes, and a missing limit crashes the handler.
    let url = serve(|_, target, _| if target.contains('?') { 200 } else { 500 });
    plan(repo, &url);
    let result = ok(repo, &["probe"], None);
    let verdicts = verdicts(&result);
    assert_eq!(verdicts["minimum limit"], "accepted");
    assert_eq!(verdicts["required limit"], "server_error");
    assert_eq!(result["negative"]["failed"], 4);
    assert!(result["requeues_enqueued"].as_u64() >= Some(1), "{result}");
    assert!(!evidence(repo).contains("\"observed"));

    let tasks = text(
        repo,
        &["next", "--kind", "requeue", "--batch", "9", "--json"],
        None,
    );
    assert!(tasks.contains("invalidInput"), "{tasks}");
    assert!(tasks.contains("query parameter"), "{tasks}");

    let human = text(repo, &["probe"], None);
    assert!(
        human.contains("FAILED: accepted input that breaks minimum of query parameter \"limit\""),
        "{human}"
    );
}

#[test]
fn a_refusal_for_another_reason_is_no_pass_and_no_failure() {
    let dir = workspace();
    let repo = dir.path();
    plan(repo, &serve(|_, _, _| 401));
    let result = ok(repo, &["probe"], None);
    assert_eq!(result["negative"]["blocked"], 4);
    assert_eq!(result["requeues_enqueued"], 0);
}

#[test]
fn mutations_need_an_opt_in() {
    let dir = workspace();
    let repo = dir.path();
    let path = repo.join("nasca.probe.toml");
    let generated = plan(repo, &serve(conformant));

    fs::write(&path, with_mutations(&generated, false)).expect("plan");
    let refused = nasca(repo, &["probe"], None);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1));
    assert!(stderr.contains("allow_negative_mutations"), "{stderr}");

    fs::write(&path, with_mutations(&generated, true)).expect("plan");
    let result = ok(repo, &["probe"], None);
    let verdicts = verdicts(&result);
    assert_eq!(verdicts["required name"], "rejected", "{result}");
    assert_eq!(verdicts["type name"], "rejected", "{result}");
}

#[test]
fn the_same_seed_gives_the_same_plan() {
    let dir = workspace();
    let repo = dir.path();
    let generate = |args: &[&str]| {
        let args = [&["probe", "--plan-from-spec", "--force"], args].concat();
        ok(repo, &args, None)["toml"]
            .as_str()
            .expect("toml")
            .to_owned()
    };
    let plan = generate(&["--negative", "--seed", "7"]);
    assert_eq!(plan, generate(&["--negative", "--seed", "7"]));
    assert_ne!(plan, generate(&["--negative", "--seed", "8"]));
    assert!(plan.contains("seed = 7\n"), "{plan}");

    let plain = generate(&[]);
    assert!(
        !plain.contains("negative") && !plain.contains("version"),
        "{plain}"
    );
}

fn load(top: &str, step: &str) -> Result<ProbePlan, String> {
    ProbePlan::from_toml_str_with_policy(
        &format!(
            "{top}\nbase_url = \"http://127.0.0.1:1\"\n[[steps]]\nname = \"a\"\nmethod = \"GET\"\n{step}\n"
        ),
        BaseUrlPolicy::LOCAL_ONLY,
    )
    .map_err(|err| err.to_string())
}

#[test]
fn plans_are_checked_when_loaded() {
    let negative =
        r#"negative = { operation = "/items/{id}", in = "path", field = "id", rule = "type" }"#;
    let step = format!("path = \"/items/xabcd\"\n{negative}");
    load("", "path = \"/items\"").expect("a plan without a version");
    load("version = 2", &step).expect("a negative step");
    load("version = 2", &format!("{step}\nexpect_status = [422]")).expect("a named refusal");

    for (top, step, reason) in [
        ("", step.clone(), "version = 2"),
        ("version = 3", step.clone(), "unsupported plan version 3"),
        (
            "version = 2",
            format!("path = \"/other/xabcd\"\n{negative}"),
            "does not call negative.operation",
        ),
        (
            "version = 2",
            format!("{step}\nexpect_status = [200]"),
            "only have 4xx",
        ),
        (
            "version = 2",
            format!("{step}\nsave = {{ id = \"$.id\" }}"),
            "must not save",
        ),
    ] {
        let err = load(top, &step).expect_err(reason);
        assert!(err.contains(reason), "{err}");
    }
}

const PATHS_APP: &str = r#"from fastapi import FastAPI, Header, Path

app = FastAPI()


@app.get("/items/{item_id:int}")
def item(item_id: int):
    return {}


@app.get("/orders/{order-id}")
def order(order_id: int = Path(alias="order-id")):
    return {}


@app.get("/users/{user_id:int}")
def user(user_id: int):
    return {}


@app.get("/users/{name}")
def named(name: str):
    return {}


@app.get("/files/{file_path:path}")
def file(file_path: str):
    return {}


@app.get("/agent")
def agent(agent: str = Header(alias="User-Agent")):
    return {}
"#;

/// Routes with path parameters: a converter, a name that is no identifier, two
/// routes that overlap, and a path that takes any text.
fn paths_workspace() -> TempDir {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(repo.join("requirements.txt"), "fastapi\n").expect("requirements");
    fs::write(repo.join("main.py"), PATHS_APP).expect("source");
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    ok(repo, &["discover"], None);
    let batch = ok(repo, &["next", "--kind", "route", "--batch", "9"], None);
    let claim = batch["claim_id"].as_str().expect("claim");
    let cite = |line: usize| {
        let snippet = PATHS_APP.lines().nth(line - 1).expect("line");
        json!({"file": "main.py", "start_line": line, "end_line": line, "snippet": snippet})
    };
    for (path, line, name, place, schema_type) in [
        ("/items/{item_id:int}", 6, "item_id", "path", "integer"),
        ("/orders/{order-id}", 11, "order-id", "path", "integer"),
        ("/users/{user_id:int}", 16, "user_id", "path", "integer"),
        ("/users/{name}", 21, "name", "path", "string"),
        ("/files/{file_path:path}", 26, "file_path", "path", "string"),
        ("/agent", 31, "User-Agent", "header", "string"),
    ] {
        let draft = json!({
            "kind": "route",
            "task_id": format!("route:GET {path}"),
            "method": "GET",
            "path": path,
            "transport": "http",
            "operation_citation": cite(line),
            "handler_citation": cite(line + 1),
            "parameters": [{
                "name": name, "in": place, "required": true, "schema_type": schema_type,
                "citation": cite(line + 1),
            }],
            "responses": {"200": {"description": "Found", "citation": cite(line + 2)}},
        });
        let result = ok(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
        assert_eq!(result["dropped"], 0, "{result}");
    }
    dir
}

#[test]
fn path_parameters_get_steps_that_a_correct_server_passes() {
    let dir = paths_workspace();
    let repo = dir.path();
    // As FastAPI answers: each path below exists for any text but the first two.
    let url = serve(|_, target, _| {
        let last = target.rsplit('/').next().unwrap_or_default();
        let checked = target.starts_with("/items/") || target.starts_with("/orders/");
        if checked && last.parse::<u64>().is_err() {
            422
        } else {
            200
        }
    });
    let plan = plan(repo, &url);
    let result = ok(repo, &["probe"], None);
    let verdicts = verdicts(&result);
    assert_eq!(
        verdicts.keys().collect::<Vec<_>>(),
        ["type item_id", "type order-id"],
        "{plan}"
    );
    assert_eq!(result["negative"]["passed"], 2, "{result}");
    assert!(
        plan.contains("`GET /users/{name}` can answer this path instead"),
        "{plan}"
    );
    assert!(
        plan.contains("# - GET /agent: header \\\"User-Agent\\\""),
        "{plan}"
    );

    // A converter is no regular expression in the contract either.
    ok(repo, &["assemble"], None);
    let contract = fs::read_to_string(repo.join("openapi.yaml")).expect("contract");
    assert!(!contract.contains("pattern"), "{contract}");
}

#[test]
fn accepted_path_values_are_requeued_on_the_operation() {
    let dir = paths_workspace();
    let repo = dir.path();
    plan(repo, &serve(|_, _, _| 200));
    let result = ok(repo, &["probe"], None);
    assert_eq!(result["negative"]["failed"], 2, "{result}");
    assert_eq!(result["skipped"], 0, "{result}");
    let tasks = text(
        repo,
        &["next", "--kind", "requeue", "--batch", "9", "--json"],
        None,
    );
    for operation in ["GET /items/{item_id:int}", "GET /orders/{order-id}"] {
        assert!(tasks.contains(&format!("requeue:{operation}")), "{tasks}");
    }
}

/// A chi app with one drafted route and `others` beside it. The plan for it.
fn chi_plan(others: &str) -> String {
    let source = format!(
        r#"package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func item(w http.ResponseWriter, r *http.Request) {{
	id := chi.URLParam(r, "id")
	w.WriteHeader(http.StatusOK)
}}

func other(w http.ResponseWriter, r *http.Request) {{}}

func main() {{
	r := chi.NewRouter()
	r.Get("/items/{{id:[0-9]+}}", item)
	{others}
}}
"#
    );
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(
        repo.join("go.mod"),
        "module x\n\ngo 1.22\n\nrequire github.com/go-chi/chi/v5 v5.0.0\n",
    )
    .expect("module");
    fs::write(repo.join("main.go"), &source).expect("source");
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    ok(repo, &["discover"], None);
    let batch = ok(repo, &["next", "--kind", "route", "--batch", "9"], None);
    let claim = batch["claim_id"].as_str().expect("claim");
    let cite = |line: usize| {
        let snippet = source.lines().nth(line - 1).expect("line");
        json!({"file": "main.go", "start_line": line, "end_line": line, "snippet": snippet})
    };
    let draft = json!({
        "kind": "route",
        "task_id": "route:GET /items/{id:[0-9]+}",
        "method": "GET",
        "path": "/items/{id:[0-9]+}",
        "transport": "http",
        "operation_citation": cite(18),
        "handler_citation": cite(9),
        "parameters": [
            {"name": "id", "in": "path", "required": true, "schema_type": "string",
             "citation": cite(10)},
        ],
        "responses": {"200": {"description": "Found", "citation": cite(11)}},
    });
    let result = ok(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
    assert_eq!(result["dropped"], 0, "{result}");
    ok(repo, &["probe", "--plan-from-spec", "--negative"], None)["toml"]
        .as_str()
        .expect("toml")
        .to_owned()
}

#[test]
fn a_route_that_takes_the_invalid_path_keeps_the_step_inactive() {
    const NEGATIVE: &str = "\nnegative = {";
    let alone = chi_plan("");
    assert!(alone.contains(NEGATIVE), "{alone}");
    assert!(chi_plan(r#"r.Get("/items/new", other)"#).contains(NEGATIVE));
    for other in [
        r#"r.Get("/*", other)"#,
        r#"r.Get("/items/*", other)"#,
        r#"r.Get("/{rest:.*}", other)"#,
        r#"r.Get("/items/{id:[a-z]+}", other)"#,
        r#"r.Mount("/items", http.HandlerFunc(other))"#,
    ] {
        let plan = chi_plan(other);
        assert!(!plan.contains(NEGATIVE), "{other}: {plan}");
        assert!(
            plan.contains("can answer this path instead"),
            "{other}: {plan}"
        );
    }
}
