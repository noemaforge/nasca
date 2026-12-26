//! Issues #158 and #163: completeness rows use the pointers of the emitted
//! contract, and `assemble` and `verify` say what the contract leaves open.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use nasca::app::App;
use nasca::query::{FindOperationQuery, ImpactQuery, find_operations, impact};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const APP: &str = r#"const express = require('express');
const app = express();

app.get('/products/:id', getProduct);
app.get('/products', listProducts);
app.post('/products', createProduct);

function getProduct(req, res) {
  const id = req.params.id;
  res.status(200).json({ name: find(id) });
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

/// Three operations, of which only `GET /products/:id` has been drafted. The
/// citation of its response field fails.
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
    let draft = json!({
        "kind": "route",
        "task_id": "route:GET /products/:id",
        "method": "GET",
        "path": "/products/:id",
        "transport": "http",
        "operation_citation": cite(4),
        "handler_citation": cite(8),
        "parameters": [{
            "name": "id", "in": "path", "required": true, "schema_type": "string",
            "citation": cite(9),
        }],
        "responses": {"200": {
            "description": "The product",
            "citation": cite(10),
            "properties": {"name": {"schema_type": "string", "citation": cite(2)}},
        }},
    });
    let result = ok(repo, &["submit", "-", "--claim-id", claim], Some(&draft));
    assert_eq!(result["dropped"], 1, "{result}");
    dir
}

fn rows(repo: &Path) -> Vec<Value> {
    let report = ok(repo, &["report"], None);
    report["completeness"]["rows"]
        .as_array()
        .expect("rows")
        .clone()
}

fn row<'a>(rows: &'a [Value], subject: &str, capability: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["subject"] == subject && row["capability"] == capability)
        .unwrap_or_else(|| panic!("no {capability} of {subject} in {rows:?}"))
}

const EMITTED: &str = "/paths/GET ~1products~1{id}";
const STORED: &str = "/paths/GET ~1products~1:id";

#[test]
fn rows_join_to_the_emitted_evidence() {
    let dir = workspace();
    let repo = dir.path();
    ok(repo, &["assemble"], None);
    let evidence = fs::read_to_string(repo.join("evidence.json")).expect("evidence");
    let evidence: Value = serde_json::from_str(&evidence).expect("json");
    let elements: BTreeSet<&String> = evidence["elements"]
        .as_object()
        .expect("elements")
        .keys()
        .collect();
    let rows = rows(repo);

    let subject = "route:GET /products/:id";
    let operation = row(&rows, subject, "operation");
    assert_eq!(operation["status"], "known");
    assert_eq!(operation["pointer"], EMITTED);
    assert_eq!(operation["stored_pointer"], STORED);
    assert!(elements.contains(&EMITTED.to_owned()), "{elements:?}");
    let parameters = row(&rows, subject, "path_parameters");
    assert_eq!(parameters["pointer"], format!("{EMITTED}/parameters"));

    let response = row(&rows, subject, "response_schema");
    assert_eq!(response["status"], "unknown");
    let reason = response["reason"].as_str().expect("reason");
    assert!(
        reason.contains(&format!("{EMITTED}/responses/200/properties/name")),
        "{reason}"
    );
    for row in &rows {
        assert!(
            !row["pointer"].to_string().contains(":id")
                && !row["reason"].to_string().contains("~1:id"),
            "{row}"
        );
    }
    // Nothing is added where both are the same.
    let plain = row(&rows, "route:POST /products", "operation");
    assert_eq!(plain["pointer"], "/paths/POST ~1products");
    assert_eq!(plain["stored_pointer"], Value::Null);
}

#[test]
fn a_pointer_of_the_contract_finds_the_stored_element() {
    let dir = workspace();
    let repo = dir.path();
    for target in [
        EMITTED,
        STORED,
        "/paths/GET /products/{id}",
        "GET /products/{id}",
    ] {
        let explained = ok(repo, &["explain", target], None);
        assert_eq!(explained["resolved"], true, "{target}: {explained}");
        let evidence = explained["evidence"].as_array().expect("evidence");
        assert!(
            evidence.iter().any(|element| element["pointer"] == STORED),
            "{target}: {explained}"
        );
        assert_eq!(explained["completeness"]["pointer"], EMITTED, "{target}");
    }
    let app = App::open(repo).expect("open");
    for target in [EMITTED, STORED, "GET /products/{id}"] {
        let query = ImpactQuery {
            target: target.to_owned(),
            limit: 20,
            ..ImpactQuery::default()
        };
        let impact = impact(&app, &query).expect("impact");
        assert_eq!(impact.counts.matched_tasks, 1, "{impact:?}");
        assert_eq!(
            impact.matched_tasks[0].task_id, "route:GET /products/:id",
            "{impact:?}"
        );
        assert!(!impact.completeness_unknowns.is_empty(), "{impact:?}");
    }
    let query = FindOperationQuery {
        path: Some("/products/:id".to_owned()),
        limit: 20,
        ..FindOperationQuery::default()
    };
    let found = find_operations(&app, &query).expect("find");
    assert_eq!(found.matches[0].spec_pointer, EMITTED, "{found:?}");
}

#[test]
fn every_row_can_be_explained() {
    let dir = workspace();
    let repo = dir.path();
    let more = APP.replace(
        "app.post(",
        "app.get(/^\\/regex$/, listProducts);\napp.get('/re/:id(\\\\d+)', listProducts);\napp.post(",
    );
    fs::write(repo.join("app.js"), more).expect("source");
    ok(repo, &["discover"], None);
    let rows = rows(repo);
    let excluded: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            row["subject"]
                .as_str()
                .expect("subject")
                .starts_with("exclude:")
        })
        .collect();
    assert_eq!(excluded.len(), 2, "{rows:?}");
    // `assemble` never emits these, and `<unsupported-path>` is no parameter.
    for row in excluded {
        assert_eq!(row["stored_pointer"], Value::Null, "{row}");
        assert!(!row["pointer"].to_string().contains('{'), "{row}");
    }
    for row in &rows {
        if let Some(pointer) = row["pointer"].as_str() {
            let explained = ok(repo, &["explain", pointer], None);
            assert_eq!(explained["resolved"], true, "{row}: {explained}");
            assert_ne!(explained["completeness"], Value::Null, "{row}");
        }
    }
}

#[test]
fn a_sarif_row_keeps_the_line_of_the_element() {
    let dir = workspace();
    let repo = dir.path();
    let sarif = repo.join("report.sarif");
    text(
        repo,
        &["report", "--sarif", sarif.to_str().expect("utf8")],
        None,
    );
    let sarif: Value =
        serde_json::from_str(&fs::read_to_string(sarif).expect("sarif")).expect("json");
    let results = sarif["runs"][0]["results"].as_array().expect("results");
    let probe = results
        .iter()
        .find(|result| {
            result["ruleId"] == "nasca/completeness/unknown"
                && result["properties"]["capability"] == "live_verification"
                && result.to_string().contains(EMITTED)
        })
        .expect("live verification");
    let region = &probe["locations"][0]["physicalLocation"]["region"];
    assert_eq!(region["startLine"], 4, "{probe}");
}

#[test]
fn assemble_and_verify_say_what_is_missing() {
    let dir = workspace();
    let repo = dir.path();
    let assembled = ok(repo, &["assemble"], None);
    let verified = ok(repo, &["verify"], None);
    let summary = &assembled["completeness"];
    assert_eq!(summary, &verified["completeness"]);

    // The parts add up to the report, and the gaps to the unknowns.
    let totals = ok(repo, &["report"], None)["completeness"]["totals"].clone();
    for part in ["known", "unknown", "denominator"] {
        let count = |key: &str| summary[key][part].as_u64().expect("count");
        assert_eq!(
            count("documented") + count("live_verification"),
            totals[part].as_u64().expect("total"),
            "{part}: {summary}"
        );
    }
    let gaps = summary["gaps"].as_array().expect("gaps");
    let listed: u64 = gaps
        .iter()
        .map(|gap| gap["unknown"].as_u64().expect("unknown"))
        .sum();
    assert_eq!(Some(listed), summary["documented"]["unknown"].as_u64());
    assert!(
        !gaps
            .iter()
            .any(|gap| gap["capability"] == "live_verification")
    );
    // Most unknowns first, and then by name.
    assert_eq!(
        gaps[..2],
        [
            json!({"capability": "handler_schema", "unknown": 3}),
            json!({"capability": "response_schema", "unknown": 3}),
        ]
    );
    assert_eq!(summary["live_verification"]["unknown"], 3);

    let documented = &summary["documented"];
    let basis_points = documented["documented_basis_points"].as_u64().expect("bp");
    let head = format!(
        "documented: {}/{} ({}.{:02}%), unknown: {}\n  handler_schema: 3 unknown\n",
        documented["known"],
        documented["denominator"],
        basis_points / 100,
        basis_points % 100,
        documented["unknown"],
    );
    let tail = "confirmed by a live probe: 0/3 operations\nrun `nasca report` for details\n";
    for command in ["assemble", "verify"] {
        let shown = text(repo, &[command], None);
        assert!(shown.contains(&head), "{command}: {shown}");
        assert!(shown.ends_with(tail), "{command}: {shown}");
    }

    let spec = repo.join("openapi.yaml");
    let shown = text(
        repo,
        &["verify", "--spec", spec.to_str().expect("utf8")],
        None,
    );
    assert!(shown.contains("completeness not checked"), "{shown}");
}

#[test]
fn assemble_counts_what_it_dropped() {
    let dir = workspace();
    let repo = dir.path();
    let before = ok(repo, &["verify"], None);
    // The cited line of the path parameter goes away.
    let changed = APP.replace("  const id = req.params.id;\n", "  const id = key(req);\n");
    fs::write(repo.join("app.js"), changed).expect("source");
    let stale = ok(repo, &["verify"], None);
    assert_eq!(
        stale["stale"].as_array().expect("stale").len(),
        1,
        "{stale}"
    );
    assert_eq!(stale["completeness"], before["completeness"]);

    let assembled = ok(repo, &["assemble"], None);
    let unknown = |result: &Value| {
        result["completeness"]["documented"]["unknown"]
            .as_u64()
            .expect("unknown")
    };
    assert!(unknown(&assembled) > unknown(&before), "{assembled}");
    assert_eq!(
        assembled["completeness"],
        ok(repo, &["verify"], None)["completeness"]
    );
}

#[test]
fn an_empty_workspace_claims_nothing() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    ok(repo, &["init", repo.to_str().expect("utf8")], None);
    let shown = text(repo, &["assemble"], None);
    assert!(
        shown.ends_with("completeness: nothing discovered yet\n"),
        "{shown}"
    );
}
