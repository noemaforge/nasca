//! Issue #148: responses that a probe captured, as examples in the contract. They
//! never count as evidence, and nothing sensitive is shown.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use nasca::core::fingerprint::{diff_fingerprints, fingerprint};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const APP: &str = r#"const express = require('express');
const app = express();

app.get('/users/:id', getUser);
app.get('/logo', getLogo);

function getUser(req, res) {
  const id = Number(req.params.id);
  const email = 'someone';
  const title = 'x';
  const tags = ['a'];
  res.status(200).json({ id, email, title, tags });
}

function getLogo(req, res) {
  res.status(200).json({ ok: true });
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

fn ok(repo: &Path, args: &[&str]) -> Value {
    submit(repo, args, None)
}

fn submit(repo: &Path, args: &[&str], input: Option<&Value>) -> Value {
    let output = nasca(repo, &[args, &["--json"]].concat(), input);
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stdout}{stderr}");
    serde_json::from_str(&stdout).expect(&stdout)
}

fn cite(line: usize) -> Value {
    let snippet = APP.lines().nth(line - 1).expect("line");
    json!({"file": "app.js", "start_line": line, "end_line": line, "snippet": snippet})
}

/// `GET /users/{id}` with a schema for its response, and `GET /logo` without.
fn workspace() -> TempDir {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::write(
        repo.join("package.json"),
        r#"{"dependencies": {"express": "4"}}"#,
    )
    .expect("package");
    fs::write(repo.join("app.js"), APP).expect("source");
    ok(repo, &["init", repo.to_str().expect("utf8")]);
    ok(repo, &["discover"]);
    let batch = ok(repo, &["next", "--kind", "route", "--batch", "9"]);
    let claim = batch["claim_id"].as_str().expect("claim");
    let user = json!({
        "kind": "route",
        "task_id": "route:GET /users/:id",
        "method": "GET",
        "path": "/users/:id",
        "transport": "http",
        "operation_citation": cite(4),
        "handler_citation": cite(7),
        "parameters": [{
            "name": "id", "in": "path", "required": true, "schema_type": "integer",
            "citation": cite(8),
        }],
        "responses": {"200": {
            "content_type": "application/json",
            "citation": cite(12),
            "properties": {
                "id": {"schema_type": "integer", "required": true, "citation": cite(8)},
                "email": {"schema_type": "string", "required": true, "citation": cite(9)},
                "title": {"schema_type": "string", "citation": cite(10)},
                "tags": {"schema_type": "array", "citation": cite(11),
                    "items": {"schema_type": "string", "citation": cite(11)}},
            },
        }},
    });
    let logo = json!({
        "kind": "route",
        "task_id": "route:GET /logo",
        "method": "GET",
        "path": "/logo",
        "transport": "http",
        "operation_citation": cite(5),
        "handler_citation": cite(15),
        "responses": {"200": {"citation": cite(16)}},
    });
    for draft in [user, logo] {
        let result = submit(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
        assert_eq!(result["dropped"], 0, "{result}");
    }
    dir
}

/// Serve what `answer` holds for `/users/…`, and point a plan at it.
fn serve(repo: &Path) -> Arc<Mutex<(u16, String)>> {
    let answer = Arc::new(Mutex::new((200, user().to_string())));
    let shared = Arc::clone(&answer);
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let plan = format!(
        "base_url = \"http://{}\"\n\n\
         [[steps]]\nname = \"logo\"\nmethod = \"GET\"\npath = \"/logo\"\n\
         save = {{ user = \"$.id\" }}\n\n\
         [[steps]]\nname = \"get user: 7\"\nmethod = \"GET\"\npath = \"/users/{{{{user}}}}\"\n",
        listener.local_addr().expect("address")
    );
    fs::write(repo.join("nasca.probe.toml"), plan).expect("plan");
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("connection");
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                }
            }
            let (status, body) = if request.starts_with(b"GET /users/") {
                shared.lock().expect("answer").clone()
            } else {
                (200, "{\"id\":7}".to_owned())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    answer
}

const POINTER: &str = "/paths/GET ~1users~1{id}/responses/200";

fn user() -> Value {
    json!({
        "id": 7,
        "email": "alice@example.com",
        "title": "Engineer: \"lead\"\n",
        "tags": ["a", "b"],
        "bob@example.com": {"password": "hunter2"},
    })
}

fn read(repo: &Path, name: &str) -> String {
    fs::read_to_string(repo.join(name)).expect(name)
}

fn contract(repo: &Path) -> Value {
    serde_yaml_ng::from_str(&read(repo, "openapi.yaml")).expect("yaml")
}

fn sidecar(repo: &Path) -> Value {
    serde_json::from_str(&read(repo, "evidence.json")).expect("json")
}

/// The examples of `GET /users/{id}`.
fn examples(repo: &Path) -> Value {
    contract(repo)["paths"]["/users/{id}"]["get"]["responses"]["200"]["content"]["application/json"]
        ["examples"]
        .clone()
}

fn decision<'a>(result: &'a Value, pointer: &str) -> &'a Value {
    result["examples"]["decisions"]
        .as_array()
        .expect("decisions")
        .iter()
        .find(|decision| decision["pointer"] == pointer)
        .expect("decision")
}

/// Nothing of the captured secrets is anywhere in the text.
fn assert_clean(text: &str) {
    for secret in ["alice", "bob@", "hunter2", "password"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[test]
fn a_captured_response_is_shown_without_what_is_sensitive() {
    let dir = workspace();
    let repo = dir.path();
    let _server = serve(repo);
    let before = ok(repo, &["assemble"]);
    assert!(before.get("examples").is_none(), "{before}");
    let (old, old_evidence) = (contract(repo), sidecar(repo));

    // Bodies are only kept when asked for.
    assert!(ok(repo, &["probe"]).get("captured_examples").is_none());
    assert!(ok(repo, &["assemble"]).get("examples").is_none());
    let probed = ok(repo, &["probe", "--capture-examples"]);
    assert_eq!(probed["captured_examples"], 2, "{probed}");
    assert_clean(&probed.to_string());

    // And only shown when asked for.
    let unasked = ok(repo, &["assemble"]);
    assert_eq!(unasked["examples"]["captured"], 2, "{unasked}");
    assert_eq!(unasked["examples"]["merged"], 0, "{unasked}");
    assert!(examples(repo).is_null());

    let result = ok(repo, &["assemble", "--examples", "redact"]);
    assert_clean(&result.to_string());
    assert_clean(&read(repo, "openapi.yaml"));
    assert_clean(&read(repo, "evidence.json"));
    assert_eq!(
        examples(repo),
        json!({"get user: 7": {"value": {
            "id": 7,
            "email": "[redacted:pii]",
            "title": "Engineer: \"lead\"\n",
            "tags": ["a", "b"],
        }}})
    );
    let hidden = json!([
        {"path": "", "action": "left_out"},
        {"path": "/email", "action": "redacted", "category": "pii"},
    ]);
    let user = decision(&result, POINTER);
    assert_eq!(user["merged"], true, "{user}");
    assert_eq!(user["hidden"], hidden, "{user}");
    let logo = decision(&result, "/paths/GET ~1logo/responses/200");
    assert_eq!(logo["skipped"], "undocumented", "{logo}");

    // The sidecar says where it comes from, apart from the evidence.
    let evidence = sidecar(repo);
    let records = evidence["examples"].as_array().expect("examples");
    assert_eq!(records.len(), 1, "{evidence}");
    assert_eq!(records[0]["pointer"], POINTER);
    assert_eq!(records[0]["step"], "get user: 7");
    assert_eq!(records[0]["evidence"], "observed-example");
    assert_eq!(records[0]["run"], probed["probe_run_id"]);
    assert_eq!(records[0]["hidden"], hidden);
    let pointers = |evidence: &Value| -> Vec<String> {
        let elements = evidence["elements"].as_object().expect("elements");
        elements.keys().cloned().collect()
    };
    assert_eq!(pointers(&evidence), pointers(&old_evidence));

    // The contract is the same one.
    let (old, new) = (fingerprint(&old), fingerprint(&contract(repo)));
    assert!(diff_fingerprints(&old, &new).is_empty());
    let schema: Value = serde_json::from_str(include_str!("../../schemas/evidence-v1.schema.json"))
        .expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("validator");
    assert!(validator.is_valid(&evidence), "{evidence}");
}

#[test]
fn later_assemblies_keep_the_examples_and_filter_them_again() {
    let dir = workspace();
    let repo = dir.path();
    let answer = serve(repo);
    ok(repo, &["probe", "--capture-examples"]);
    ok(repo, &["assemble", "--examples", "redact"]);
    let (shown, evidence) = (examples(repo), sidecar(repo));

    // A probe without capture, a check and an assembly (#131).
    ok(repo, &["probe"]);
    ok(repo, &["verify"]);
    ok(repo, &["assemble"]);
    assert_eq!(examples(repo), shown);
    assert_eq!(sidecar(repo)["examples"], evidence["examples"]);

    // Citations that move reset the grades, but not the examples.
    fs::write(repo.join("app.js"), format!("// moved\n{APP}")).expect("source");
    let moved = ok(repo, &["assemble"]);
    assert!(
        !moved["observed_resets"]
            .as_array()
            .expect("resets")
            .is_empty()
    );
    assert_eq!(examples(repo), shown);
    assert_eq!(sidecar(repo)["examples"], evidence["examples"]);

    // New rules count for what was captured before them.
    let rules = |title: bool| {
        format!(
            "[[override]]\nname = \"email\"\nsensitive = false\nreason = \"made up\"\n\n\
             [[override]]\nname = \"title\"\nsensitive = {title}\n{}reason = \"a person's\"\n",
            if title {
                "category = \"health\"\nconfidence = \"low\"\n"
            } else {
                ""
            }
        )
    };
    let file = repo.join("security-overrides.toml");
    fs::write(&file, rules(true)).expect("rules");
    ok(repo, &["assemble"]);
    let value = &examples(repo)["get user: 7"]["value"];
    assert_eq!(value["email"], "alice@example.com");
    assert_eq!(value["title"], "[redacted:health]");

    // Rules that cannot be read stop the assembly.
    let contract = read(repo, "openapi.yaml");
    fs::write(&file, "nonsense").expect("rules");
    let output = nasca(repo, &["assemble", "--json"], None);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid_overrides"), "{stderr}");
    assert_eq!(read(repo, "openapi.yaml"), contract);
    fs::write(&file, rules(false)).expect("rules");

    // A later response takes the place of the earlier one. A failed one does not.
    *answer.lock().expect("answer") = (200, json!({"id": 8, "email": "x"}).to_string());
    ok(repo, &["probe", "--capture-examples"]);
    *answer.lock().expect("answer") = (500, json!({"id": 9, "email": "y"}).to_string());
    ok(repo, &["probe", "--capture-examples"]);
    ok(repo, &["assemble"]);
    let latest = json!({"get user: 7": {"value": {"id": 8, "email": "x"}}});
    assert_eq!(examples(repo), latest);

    // A mode that this version does not know stops the assembly.
    let store = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("store");
    let mode = |mode: &str| {
        store
            .execute("UPDATE meta SET examples_mode = ?1", [mode])
            .expect("mode");
    };
    mode("raw");
    assert!(!nasca(repo, &["assemble"], None).status.success());
    assert_eq!(examples(repo), latest);
    mode("redact");
    drop(store);

    let dropped = ok(repo, &["assemble", "--examples", "drop"]);
    assert_eq!(dropped["examples"]["captured"], 2, "{dropped}");
    assert!(examples(repo).is_null());
    assert!(sidecar(repo).get("examples").is_none());
    assert!(ok(repo, &["assemble"]).get("examples").is_none());
    for file in fs::read_dir(repo.join(".nasca")).expect("workspace") {
        let bytes = fs::read(file.expect("file").path()).unwrap_or_default();
        assert!(!bytes.windows(7).any(|part| part == b"hunter2"));
    }

    // A failure that the plan expects is no example.
    let plan = read(repo, "nasca.probe.toml");
    let expecting = format!("{plan}expect_status = [404]\n");
    fs::write(repo.join("nasca.probe.toml"), expecting).expect("plan");
    *answer.lock().expect("answer") = (404, user().to_string());
    let probed = ok(repo, &["probe", "--capture-examples"]);
    assert_eq!(probed["captured_examples"], 1, "{probed}");
}

/// The status, claim and payload of each requeue task.
fn requeued(repo: &Path) -> Vec<(String, Option<String>, Value)> {
    let store = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("store");
    let mut rows = store
        .prepare(
            "SELECT status, claim_id, payload_json FROM tasks WHERE kind = 'requeue' ORDER BY id",
        )
        .expect("query");
    rows.query_map([], |row| {
        let payload: String = row.get(2)?;
        let payload = serde_json::from_str(&payload).expect("payload");
        Ok((row.get(0)?, row.get(1)?, payload))
    })
    .expect("rows")
    .map(|row| row.expect("row"))
    .collect()
}

#[test]
fn drop_deletes_the_excerpts_in_requeue_tasks() {
    let dir = workspace();
    let repo = dir.path();
    let answer = serve(repo);
    let holds = |text: &str| {
        fs::read_dir(repo.join(".nasca"))
            .expect("workspace")
            .any(|file| {
                let bytes = fs::read(file.expect("file").path()).unwrap_or_default();
                bytes
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
            })
    };
    // Nothing is captured, but the mismatches keep what the server said.
    *answer.lock().expect("answer") = (500, json!({"note": "Mallory Q"}).to_string());
    ok(repo, &["probe"]);
    let batch = ok(repo, &["next", "--kind", "requeue", "--batch", "1"]);
    assert!(batch["claim_id"].is_string(), "{batch}");
    let before = requeued(repo);
    let kept = |rows: &[(String, Option<String>, Value)]| {
        rows.iter()
            .filter(|(_, _, payload)| payload.get("response_json").is_some())
            .count()
    };
    assert!(kept(&before) > 0, "{before:?}");
    assert!(before.iter().any(|(status, ..)| status == "claimed"));
    assert!(holds("Mallory Q"));
    // Nasca 0.7.0 did not overwrite what it deleted.
    let store = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("store");
    store
        .execute_batch(
            "PRAGMA secure_delete = OFF;
             INSERT INTO tasks (id, kind, target_key, status, payload_json)
             VALUES ('requeue:old', 'requeue', 'old', 'done',
                     replace(hex(zeroblob(50000)), '00', 'Trent Q '));
             DELETE FROM tasks WHERE id = 'requeue:old';
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .expect("old store");
    drop(store);
    assert!(holds("Trent Q"));

    // Other choices leave them alone.
    ok(repo, &["assemble", "--examples", "skip"]);
    assert_eq!(requeued(repo), before);

    let dropped = ok(repo, &["assemble", "--examples", "drop"]);
    assert_eq!(dropped["examples"]["captured"], 0, "{dropped}");
    assert_eq!(dropped["examples"]["excerpts"], kept(&before), "{dropped}");
    assert!(dropped["examples"].get("uncleared").is_none(), "{dropped}");
    assert!(!holds("Mallory Q"));
    assert!(!holds("Trent Q"));
    // Everything else about the tasks stays.
    let mut expected = before;
    for (_, _, payload) in &mut expected {
        payload
            .as_object_mut()
            .expect("object")
            .remove("response_json");
    }
    assert_eq!(requeued(repo), expected);

    // There is nothing left to delete, and a payload that is not JSON is no error.
    let store = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("store");
    store
        .execute(
            "INSERT INTO tasks (id, kind, target_key, status, payload_json)
             VALUES ('requeue:x', 'requeue', 'x', 'done', 'nonsense')",
            [],
        )
        .expect("task");
    // Someone who still reads the workspace keeps the old text there.
    store.execute_batch("BEGIN").expect("begin");
    store
        .query_row("SELECT count(*) FROM tasks", [], |_| Ok(()))
        .expect("read");
    let output = nasca(repo, &["assemble", "--examples", "drop"], None);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8([output.stdout, output.stderr].concat()).expect("utf8");
    assert!(said.contains("deleted text may remain"), "{said}");
    drop(store);
    let output = nasca(repo, &["assemble", "--examples", "drop"], None);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8([output.stdout, output.stderr].concat()).expect("utf8");
    assert!(!said.contains("may remain"), "{said}");
    assert!(said.contains("requeue tasks: 0 deleted"), "{said}");
}

#[test]
fn what_is_skipped_is_said() {
    let dir = workspace();
    let repo = dir.path();
    let answer = serve(repo);
    ok(repo, &["probe", "--capture-examples"]);
    let result = ok(repo, &["assemble", "--examples", "skip"]);
    assert_eq!(decision(&result, POINTER)["skipped"], "sensitive");
    assert_eq!(result["examples"]["merged"], 0);
    assert_eq!(result["examples"]["skipped"], 2);
    assert!(examples(repo).is_null());

    // Also when only something that is not shown is sensitive, or has a type that
    // the contract does not know.
    for (body, skipped) in [
        (json!({"id": 1, "title": "x"}), Value::Null),
        (json!({"id": 1, "extra": 1}), Value::Null),
        (json!({"id": "1"}), json!("unfit")),
        (json!({"id": 1.5}), json!("unfit")),
        (json!({"id": 1, "title": null}), json!("unfit")),
        (json!([1]), json!("unfit")),
        (
            json!({"id": 1, "title": "x".repeat(70_000)}),
            json!("unfit"),
        ),
    ] {
        *answer.lock().expect("answer") = (200, body.to_string());
        ok(repo, &["probe", "--capture-examples"]);
        let result = ok(repo, &["assemble"]);
        assert_eq!(
            decision(&result, POINTER)["skipped"],
            skipped,
            "{body:.99} {result:.999}"
        );
        assert_eq!(examples(repo).is_null(), !skipped.is_null());
    }

    let output = nasca(repo, &["assemble", "--examples", "redact"], None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("0 merged, 2 skipped"), "{stdout}");
    *answer.lock().expect("answer") = (200, user().to_string());
    ok(repo, &["probe", "--capture-examples"]);
    let output = nasca(repo, &["assemble"], None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("1 merged, 1 skipped"), "{stdout}");
    assert!(stdout.contains("sensitive \"/email\" (pii)"), "{stdout}");
    assert!(stderr.contains("captured data"), "{stderr}");
    assert_clean(&stdout);
}

/// The report of `nasca verify --strict` for the files alone.
fn standalone(repo: &Path) -> Value {
    let (spec, evidence) = (repo.join("openapi.yaml"), repo.join("evidence.json"));
    let args = [
        "verify",
        "--strict",
        "--json",
        "--spec",
        spec.to_str().expect("utf8"),
        "--evidence",
        evidence.to_str().expect("utf8"),
    ];
    let output = nasca(repo, &args, None);
    serde_json::from_slice(&output.stdout).expect("report")
}

#[test]
fn examples_and_their_records_belong_together() {
    let dir = workspace();
    let repo = dir.path();
    let _server = serve(repo);
    ok(repo, &["probe", "--capture-examples"]);
    ok(repo, &["assemble", "--examples", "redact"]);
    let example = format!("{POINTER}/examples/get user: 7");
    let report = standalone(repo);
    assert_eq!(report["evidence_errors"], json!([]), "{report}");
    assert_eq!(report["orphan_evidence"], json!([]), "{report}");
    assert_eq!(report["missing_evidence"], json!([]), "{report}");

    ok(repo, &["export", "--out", "bundle"]);
    assert_clean(&read(repo, "bundle/openapi.yaml"));

    let good = sidecar(repo);
    let write = |evidence: &Value| {
        fs::write(repo.join("evidence.json"), evidence.to_string()).expect("evidence");
    };
    let mut other = good.clone();
    other["examples"][0]["step"] = json!("another");
    write(&other);
    let report = standalone(repo);
    assert_eq!(report["missing_evidence"], json!([example]), "{report}");
    assert_eq!(
        report["orphan_evidence"],
        json!([format!("{POINTER}/examples/another")])
    );

    // Without records the examples are somebody's own.
    let mut none = good.clone();
    none.as_object_mut().expect("root").remove("examples");
    write(&none);
    assert_eq!(standalone(repo)["missing_evidence"], json!([]));

    for (key, value) in [
        ("evidence", json!("static")),
        ("evidence", json!("observed:1")),
        ("run", json!(0)),
        ("captured_at", json!("yesterday")),
        ("pointer", json!("/info")),
        ("step", json!("")),
        ("hidden", json!([{"path": "", "action": "lost"}])),
        (
            "hidden",
            json!([{"path": "", "action": "redacted", "value": "alice@example.com"}]),
        ),
        (
            "hidden",
            json!([{"path": "", "action": "redacted", "category": null}]),
        ),
        ("citation", json!({})),
    ] {
        let mut bad = good.clone();
        bad["examples"][0][key] = value.clone();
        write(&bad);
        let report = standalone(repo);
        let errors = report["evidence_errors"].as_array().expect("errors");
        assert!(!errors.is_empty(), "{key} {value}");
    }
}
