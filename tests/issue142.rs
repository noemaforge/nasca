//! Issue #142: a probe plan is checked against the port's contract, and two
//! real probe runs of the port-conformance pair are compared.
//!
//! The servers below are stand-ins: they answer as `axum/src/main.rs` and
//! `fastapi/main.py` do, including how the two differ.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

#[path = "support/port_fixture.rs"]
mod port_fixture;
use port_fixture::{fixture, seed_workspace};

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NIL: &str = "00000000-0000-0000-0000-000000000000";
const ID: &str = "7d9f4f0e-3c1f-4f7e-9d55-0d3a0f1f2b11";

const STEPS: &str = r#"
[auth]
header = "Authorization"
value = "Bearer ${NASCA_PROBE_TOKEN}"

[[steps]]
name = "list"
method = "GET"
path = "/nodes"

[[steps]]
name = "create"
method = "POST"
path = "/nodes"
expect_status = [201]
save = { node_id = "$.id" }
json = { id = "7d9f4f0e-3c1f-4f7e-9d55-0d3a0f1f2b11", label = "a", children = [] }

[[steps]]
name = "read"
method = "GET"
path = "/nodes/{{node_id}}"

[[steps]]
name = "create-nil"
method = "POST"
path = "/nodes"
expect_status = [201]
save = { nil_id = "$.id" }
json = { id = "00000000-0000-0000-0000-000000000000", label = "b", children = [] }

[[steps]]
name = "read-nil"
method = "GET"
path = "/nodes/{{nil_id}}"
expect_status = [404]
"#;

fn nasca(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .env("NASCA_PROBE_TOKEN", "test-token")
        .output()
        .expect("spawn nasca")
}

fn stdout_json(output: &Output, exit: i32) -> Value {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("json stdout")
}

fn error_code(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let value: Value = serde_json::from_slice(&output.stderr).expect("json stderr");
    value["error"]["code"].as_str().unwrap().to_owned()
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

/// Read one request: method, path, whether it has credentials, and its body.
fn request(stream: &mut TcpStream) -> Option<(String, String, bool, String)> {
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        bytes.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let header = |name: &str| {
            head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
        };
        let length: usize = header("content-length").map_or(0, |v| v.parse().unwrap());
        if body.len() < length {
            continue;
        }
        let mut line = head.split_whitespace();
        return Some((
            line.next()?.to_owned(),
            line.next()?.to_owned(),
            header("authorization").is_some(),
            body.to_owned(),
        ));
    }
}

/// Answer as one side of the example pair does. The thread ends with the test
/// process.
fn serve(side: &'static str) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let Some((method, path, authorized, body)) = request(&mut stream) else {
                continue;
            };
            let (status, body) = match (method.as_str(), path.as_str()) {
                ("GET", "/nodes") => (200, json!({"items": []}).to_string()),
                ("POST", "/nodes") => (201, body),
                ("GET", path) => {
                    let id = path.trim_start_matches("/nodes/");
                    // Older FastAPI releases answer 403 here.
                    let refused = if side == "axum" { 401 } else { 403 };
                    if !authorized {
                        (refused, json!({"detail": "Not authenticated"}).to_string())
                    } else if side == "axum" && id == NIL {
                        // The FastAPI port has no such check.
                        (404, json!({"detail": "missing"}).to_string())
                    } else {
                        let node = json!({"id": id, "label": "root", "children": []});
                        (200, node.to_string())
                    }
                }
                other => panic!("unexpected request {other:?}"),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

/// Seed one side's workspace and probe `side`'s stand-in server with `steps`.
fn probed(side: &'static str, dir: &TempDir, steps: &str) -> PathBuf {
    let repo = dir.path().join(side);
    drop(seed_workspace(side, &repo));
    probe(&repo, side, steps);
    repo
}

fn probe(repo: &Path, side: &'static str, steps: &str) -> Value {
    let plan = format!("base_url = \"{}\"\n{steps}", serve(side));
    fs::write(repo.join("nasca.probe.toml"), plan).expect("plan");
    stdout_json(
        &nasca(&[
            "--repo",
            text(repo),
            "probe",
            "--check-unauthenticated",
            "--json",
        ]),
        0,
    )
}

fn compare(original: &Path, port: &Path) -> Output {
    nasca(&[
        "port",
        "compare-probes",
        "--original",
        text(original),
        "--port",
        text(port),
        "--json",
    ])
}

fn row<'a>(report: &'a Value, table: &str, key: &str, value: &str) -> &'a Value {
    report[table]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[key] == value)
        .unwrap_or_else(|| panic!("no {value} in {:#}", report[table]))
}

#[test]
fn two_real_runs_are_joined_per_element() {
    let dir = tempdir().expect("tempdir");
    let axum = probed("axum", &dir, STEPS);
    let fastapi = probed("fastapi", &dir, STEPS);
    let before = fs::read(axum.join(".nasca/state.db")).expect("store");
    let report = stdout_json(&compare(&axum, &fastapi), 0);
    assert_eq!(before, fs::read(axum.join(".nasca/state.db")).unwrap());
    assert_eq!(report["advisory"], true);
    assert_eq!(report["warnings"], json!([]));

    // Same behaviour on both sides.
    for (pointer, seen) in [
        ("/components/schemas/Node/properties/id", "string"),
        ("/components/schemas/Node/properties/children", "array"),
        ("/components/schemas/NodeList/properties/items", "array"),
        ("/paths/GET ~1nodes/responses/200", "200"),
        ("/paths/POST ~1nodes/responses/201", "201"),
    ] {
        let element = row(&report, "elements", "pointer", pointer);
        assert_eq!(element["result"], "agreement", "{element}");
        assert_eq!(element["port"], json!([format!("confirmed ({seen})")]));
    }
    // Both refuse a request without credentials, with different statuses.
    let security = row(
        &report,
        "elements",
        "pointer",
        "/paths/GET ~1nodes~1{id}/security",
    );
    assert_eq!(security["result"], "mismatch");
    assert_eq!(security["original"], json!(["confirmed (401)"]));
    assert_eq!(security["port"], json!(["confirmed (403)"]));
    // Only the original has the nil-id check.
    for pointer in [
        "/paths/GET ~1nodes~1{id}/responses/404",
        "/components/schemas/Error/properties/detail",
    ] {
        let element = row(&report, "elements", "pointer", pointer);
        assert_eq!(element["result"], "original_only", "{element}");
        assert_eq!(element["port"], json!([]));
    }
    let operation = row(&report, "elements", "pointer", "/paths/GET ~1nodes~1{id}");
    assert_eq!(operation["result"], "port_only");
    assert_eq!(operation["port"], json!(["unexpectedStatus (200)"]));

    let step = row(&report, "steps", "step", "read-nil");
    assert_eq!(step["result"], "mismatch");
    assert!(step["original"].as_array().unwrap().contains(&json!("404")));
    assert!(step["port"].as_array().unwrap().contains(&json!("200")));
    assert_eq!(row(&report, "steps", "step", "list")["result"], "agreement");
    assert_eq!(report["summary"]["operations"], 3);
    assert_eq!(report["summary"]["operations_reached_on_both"], 3);

    // Requeue tasks and values stay out of the report, and `nasca report` is
    // unchanged by the recorded observations.
    assert!(!report.to_string().contains(ID));
    let stored = stdout_json(&nasca(&["--repo", text(&axum), "report", "--json"]), 0);
    let summary = &stored["probes"]["entries"][0]["summary"];
    assert_eq!(summary["steps"].as_array().unwrap().len(), 5);
    assert!(summary.get("observations").is_none());

    let human = nasca(&[
        "port",
        "compare-probes",
        "--original",
        text(&axum),
        "--port",
        text(&fastapi),
    ]);
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("advisory"), "{human}");
    assert!(human.contains("MISMATCH read-nil"), "{human}");
}

#[test]
fn partial_and_unlike_runs_are_reported() {
    let dir = tempdir().expect("tempdir");
    let axum = probed("axum", &dir, STEPS);
    let list_only = "[[steps]]\nname = \"list\"\nmethod = \"GET\"\npath = \"/nodes\"\n";
    let fastapi = probed("fastapi", &dir, list_only);
    let report = stdout_json(&compare(&axum, &fastapi), 0);
    assert!(
        report["warnings"][0]
            .as_str()
            .unwrap()
            .contains("same plan"),
        "{report}"
    );
    assert_eq!(
        row(&report, "steps", "step", "read")["result"],
        "original_only"
    );
    let read = row(&report, "operations", "path", "/nodes/{id}");
    assert_eq!(
        (&read["original"], &read["port"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(report["summary"]["operations_reached_on_both"], 1);

    // The latest run of each workspace is compared.
    probe(&fastapi, "fastapi", STEPS);
    let report = stdout_json(&compare(&axum, &fastapi), 0);
    assert_eq!(report["port"]["run_id"], 2);
    assert_eq!(report["warnings"], json!([]));
}

/// Probe `side` against a port where nothing listens.
fn probe_dead(side: &'static str, dir: &TempDir, port: u16) -> PathBuf {
    let repo = dir.path().join(format!("{side}-dead"));
    drop(seed_workspace(side, &repo));
    let plan = format!("base_url = \"http://127.0.0.1:{port}\"\n{STEPS}");
    fs::write(repo.join("nasca.probe.toml"), plan).expect("plan");
    nasca(&["--repo", text(&repo), "probe", "--json"]);
    repo
}

#[test]
fn a_server_that_does_not_answer_is_not_an_agreement() {
    let dir = tempdir().expect("tempdir");
    // Two ports that were free a moment ago.
    let sockets = [0, 0].map(|port| TcpListener::bind(("127.0.0.1", port)).expect("bind"));
    let [first, second] = [0, 1].map(|at: usize| sockets[at].local_addr().unwrap().port());
    drop(sockets);
    let axum = probe_dead("axum", &dir, first);
    let fastapi = probe_dead("fastapi", &dir, second);

    let report = stdout_json(&compare(&axum, &fastapi), 0);
    let counts = &report["summary"]["steps"];
    assert_eq!(counts["agreement"], 0, "{report:#}");
    assert!(counts["unobserved"].as_u64().unwrap() > 0, "{report:#}");
    let list = row(&report, "steps", "step", "list");
    assert_eq!(list["result"], "unobserved");
    assert_eq!((&list["original"], &list["port"]), (&json!([]), &json!([])));
    let warnings = report["warnings"].as_array().unwrap();
    for side in ["original", "port"] {
        assert!(
            warnings.iter().any(|warning| {
                let warning = warning.as_str().unwrap();
                warning.starts_with(&format!("the {side}'s run")) && warning.contains("list")
            }),
            "{report:#}"
        );
    }
    let human = nasca(&[
        "port",
        "compare-probes",
        "--original",
        text(&axum),
        "--port",
        text(&fastapi),
    ]);
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("UNOBSERVED list"), "{human}");

    // One dead side: only the other observed something.
    let alive = probed("fastapi", &dir, STEPS);
    let report = stdout_json(&compare(&axum, &alive), 0);
    assert_eq!(
        row(&report, "steps", "step", "list")["result"],
        "port_only",
        "{report:#}"
    );
    let report = stdout_json(&compare(&alive, &axum), 0);
    assert_eq!(
        row(&report, "steps", "step", "list")["result"],
        "original_only"
    );
    assert_eq!(report["summary"]["steps"]["mismatch"], 0);
    assert_eq!(report["summary"]["steps"]["agreement"], 0);
}

#[test]
fn a_status_without_credentials_is_compared_only_when_both_have_it() {
    let dir = tempdir().expect("tempdir");
    let axum = probed("axum", &dir, STEPS);
    let fastapi = dir.path().join("fastapi");
    drop(seed_workspace("fastapi", &fastapi));
    let plan = format!("base_url = \"{}\"\n{STEPS}", serve("fastapi"));
    fs::write(fastapi.join("nasca.probe.toml"), plan).expect("plan");
    stdout_json(&nasca(&["--repo", text(&fastapi), "probe", "--json"]), 0);
    let report = stdout_json(&compare(&axum, &fastapi), 0);
    assert_eq!(row(&report, "steps", "step", "read")["result"], "agreement");
    assert!(
        report["warnings"][0]
            .as_str()
            .unwrap()
            .contains("without credentials"),
        "{report:#}"
    );
}

#[test]
fn unusable_workspaces_are_errors() {
    let dir = tempdir().expect("tempdir");
    let (axum, empty) = (dir.path().join("axum"), dir.path().join("empty"));
    drop(seed_workspace("axum", &axum));
    fs::create_dir(&empty).expect("empty");
    assert_eq!(
        error_code(&compare(&axum, &empty)),
        "workspace_not_initialized"
    );
    assert!(!empty.join(".nasca").exists());
    assert_eq!(error_code(&compare(&axum, &axum)), "invalid_arguments");
    let fastapi = dir.path().join("fastapi");
    drop(seed_workspace("fastapi", &fastapi));
    assert_eq!(error_code(&compare(&axum, &fastapi)), "no_probe_run");
}

fn check_plan(dir: &Path, steps: &str, spec: &Path) -> Output {
    let plan = dir.join("plan.toml");
    fs::write(&plan, format!("base_url = \"http://127.0.0.1:9\"\n{steps}")).expect("plan");
    nasca(&[
        "port",
        "check-plan",
        "--config",
        text(&plan),
        "--spec",
        text(spec),
        "--json",
    ])
}

#[test]
fn plan_check_names_the_step_that_the_port_does_not_cover() {
    let dir = tempdir().expect("tempdir");
    let spec = fixture("fastapi").join("openapi.yaml");
    let check = stdout_json(&check_plan(dir.path(), STEPS, &spec), 0);
    assert_eq!(
        check,
        json!({"compatible": true, "steps": 5, "problems": []})
    );

    // A concrete id is a value for `{id}`.
    let literal = format!("[[steps]]\nname = \"one\"\nmethod = \"GET\"\npath = \"/nodes/{ID}\"\n");
    stdout_json(&check_plan(dir.path(), &literal, &spec), 0);

    for (step, problem, needle) in [
        (
            "method = \"GET\"\npath = \"/edges\"",
            "undeclared_operation",
            "GET /edges",
        ),
        (
            "method = \"PUT\"\npath = \"/nodes\"",
            "undeclared_operation",
            "PUT /nodes",
        ),
        (
            "method = \"GET\"\npath = \"/nodes?limit=5\"",
            "undeclared_parameter",
            "query parameter \"limit\"",
        ),
        (
            "method = \"GET\"\npath = \"/nodes\"\nheaders = { Accept = \"*/*\", X-Tenant = \"a\" }",
            "undeclared_parameter",
            "header parameter \"x-tenant\"",
        ),
        (
            "method = \"GET\"\npath = \"/nodes\"\nexpect_status = [200, 404]",
            "undeclared_status",
            "404",
        ),
        (
            "method = \"GET\"\npath = \"/nodes\"\njson = { a = 1 }",
            "undeclared_body",
            "request body",
        ),
    ] {
        let steps = format!(
            "[[steps]]\nname = \"fine\"\nmethod = \"GET\"\npath = \"/nodes\"\n\n[[steps]]\nname = \"culprit\"\n{step}\n"
        );
        let check = stdout_json(&check_plan(dir.path(), &steps, &spec), 1);
        assert_eq!(check["problems"].as_array().unwrap().len(), 1, "{check}");
        let found = &check["problems"][0];
        assert_eq!(found["step_index"], 1);
        assert_eq!(found["problem"], problem);
        let message = found["message"].as_str().unwrap();
        assert!(
            message.contains("culprit") && message.contains(needle),
            "{message}"
        );
    }
}
