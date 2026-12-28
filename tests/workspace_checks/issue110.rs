//! End-to-end tests for issue #110: `nasca verify --spec --evidence`
//! re-checks an assembled contract pair against a checkout with no
//! `.nasca/` workspace.
//!
//! Each test assembles a real fixture through [`App`] (init, discover, submit,
//! assemble), copies only `openapi.yaml`, `evidence.json`, and the source tree
//! into a portable directory, and then drives the `nasca` binary there. The
//! portable directory never contains `.nasca/`.

use crate::harness::{BIN, git, git_available, git_ceiling};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::App;
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
"#;

const AXUM_SOURCE: &str = r#"use axum::{http::StatusCode, routing::get, Router};

pub fn build() -> Router {
    Router::new().route("/api/ping", get(ping))
}

async fn ping() -> (StatusCode, &'static str) {
    (StatusCode::OK, "pong")
}
"#;

fn find_line(source: &str, needle: &str) -> (u32, String) {
    let matches: Vec<(u32, String)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line.to_owned()))
        .collect();
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    matches[0].clone()
}

fn citation(source: &str, file: &str, needle: &str) -> Value {
    let (line, snippet) = find_line(source, needle);
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create target dir");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

/// Assemble the axum fixture through the real workspace pipeline and copy the
/// resulting pair plus the source tree into `portable/` (no `.nasca/`).
fn assemble_portable(dir: &tempfile::TempDir) -> PathBuf {
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo dirs");
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("cargo");
    fs::write(repo.join("src/server.rs"), AXUM_SOURCE).expect("source");

    let mut app = App::init(&repo).expect("init");
    app.discover(&[]).expect("discover");
    let batch = app.next(Some(TaskKind::Route), 10).expect("claim");
    assert!(
        batch
            .tasks
            .iter()
            .any(|task| task.task_id == "route:GET /api/ping"),
        "route task not claimed: {:?}",
        batch.tasks
    );
    let payload = json!({
        "kind": "route",
        "task_id": "route:GET /api/ping",
        "method": "GET",
        "path": "/api/ping",
        "transport": "http",
        "operation_citation": citation(
            AXUM_SOURCE,
            "src/server.rs",
            r#".route("/api/ping", get(ping))"#,
        ),
        "handler_citation": citation(
            AXUM_SOURCE,
            "src/server.rs",
            "async fn ping() -> (StatusCode, &'static str) {",
        ),
        "parameters": [],
        "responses": {
            "200": {
                "content_type": "text/plain",
                "headers": {},
                "citation": citation(AXUM_SOURCE, "src/server.rs", r#"(StatusCode::OK, "pong")"#),
            }
        }
    });
    app.submit(&batch.claim_id, &payload.to_string())
        .expect("submit route");
    let assembled = app.assemble(false).expect("assemble");
    assert!(assembled.stale.is_empty(), "{:?}", assembled.stale);

    let portable = dir.path().join("portable");
    fs::create_dir_all(&portable).expect("portable dir");
    fs::write(portable.join("openapi.yaml"), &assembled.yaml).expect("spec");
    fs::write(portable.join("evidence.json"), &assembled.evidence_json).expect("evidence");
    fs::write(portable.join("Cargo.toml"), AXUM_CARGO).expect("cargo copy");
    copy_tree(&repo.join("src"), &portable.join("src"));
    assert!(
        !portable.join(".nasca").exists(),
        "the portable checkout must not contain a workspace"
    );
    portable
}

fn commit_all(repo: &Path) -> String {
    git(repo, &["init", "-q"]);
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "portable artifact"]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn verify(repo: &Path, extra: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command
        .current_dir(repo)
        .args([
            "verify",
            "--spec",
            "openapi.yaml",
            "--evidence",
            "evidence.json",
            "--repo",
            repo.to_str().expect("utf8 path"),
            "--json",
        ])
        .args(extra)
        .env("GIT_CEILING_DIRECTORIES", git_ceiling());
    command.output().expect("spawn nasca")
}

fn verify_json(repo: &Path, extra: &[&str]) -> (Value, Option<i32>) {
    let output = verify(repo, extra);
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "verify stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (value, output.status.code())
}

fn read_evidence(repo: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(repo.join("evidence.json")).expect("read evidence"))
        .expect("parse evidence")
}

fn write_evidence(repo: &Path, evidence: &Value) {
    fs::write(
        repo.join("evidence.json"),
        serde_json::to_vec_pretty(evidence).expect("serialize evidence"),
    )
    .expect("write evidence");
}

#[test]
fn portable_pair_verifies_without_a_workspace() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    assert!(!portable.join(".nasca").exists());

    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["mode"], "standalone");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["checked"], report["valid"]);
    assert!(report["checked"].as_u64().unwrap() > 0, "{report}");
    assert_eq!(report["stale"], json!([]));
    assert_eq!(report["missing_evidence"], json!([]));
    assert_eq!(report["orphan_evidence"], json!([]));
    assert_eq!(report["evidence_errors"], json!([]));
    assert_eq!(
        report["spec_sha256"].as_str().unwrap().len(),
        64,
        "{report}"
    );
    assert_eq!(
        report["evidence_sha256"].as_str().unwrap().len(),
        64,
        "{report}"
    );
    // The fixture has no git history: HEAD is unknown, not mismatched.
    assert!(report["provenance"]["head"].is_null(), "{report}");
    assert!(report["provenance"]["matches_head"].is_null(), "{report}");
}

#[test]
fn source_edit_reports_stale_with_a_reason() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let source = portable.join("src/server.rs");
    let text = fs::read_to_string(&source).expect("source");
    let edited = text.replace(
        r#"    Router::new().route("/api/ping", get(ping))"#,
        "    // the route declaration was removed",
    );
    fs::write(&source, edited).expect("write source");

    // Default mode reports the stale claim without failing the command.
    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["exit_code"], 0);
    let stale = report["stale"].as_array().expect("stale array");
    let operation = stale
        .iter()
        .find(|entry| entry["pointer"] == "/paths/GET ~1api~1ping")
        .unwrap_or_else(|| panic!("operation not stale: {report}"));
    assert_eq!(operation["reason"], "anchorMismatch", "{operation}");
    assert_eq!(operation["element_kind"], "operation", "{operation}");

    // `--strict` turns the same finding into a failure.
    let (strict, code) = verify_json(&portable, &["--strict"]);
    assert_eq!(code, Some(1), "{strict}");
    assert_eq!(strict["exit_code"], 1);
}

#[test]
fn line_range_tamper_is_detected() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let mut evidence = read_evidence(&portable);
    let entry = &mut evidence["elements"]["/paths/GET ~1api~1ping/responses/200"];
    entry["citation"]["start_line"] = json!(500);
    entry["citation"]["end_line"] = json!(500);
    write_evidence(&portable, &evidence);

    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    let stale = report["stale"].as_array().expect("stale array");
    let response = stale
        .iter()
        .find(|entry| entry["pointer"] == "/paths/GET ~1api~1ping/responses/200")
        .unwrap_or_else(|| panic!("response not stale: {report}"));
    assert_eq!(response["reason"], "rangeInvalid", "{response}");

    let (strict, code) = verify_json(&portable, &["--strict"]);
    assert_eq!(code, Some(1), "{strict}");
}

#[test]
fn deleted_evidence_entry_is_missing_and_bogus_pointer_is_orphan() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let mut evidence = read_evidence(&portable);
    let elements = evidence["elements"].as_object_mut().expect("elements");
    elements.remove("/paths/GET ~1api~1ping/responses/200");
    elements.insert(
        "/paths/GET ~1does-not-exist".to_owned(),
        json!({
            "evidence": "cited",
            "citation": {"file": "src/server.rs", "start_line": 1, "end_line": 1},
        }),
    );
    write_evidence(&portable, &evidence);

    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    let missing = report["missing_evidence"].as_array().expect("missing");
    assert!(
        missing
            .iter()
            .any(|pointer| pointer == "/paths/GET ~1api~1ping/responses/200"),
        "{report}"
    );
    let orphan = report["orphan_evidence"].as_array().expect("orphan");
    assert!(
        orphan
            .iter()
            .any(|pointer| pointer == "/paths/GET ~1does-not-exist"),
        "{report}"
    );

    let (strict, code) = verify_json(&portable, &["--strict"]);
    assert_eq!(code, Some(1), "{strict}");
}

#[test]
fn spec_path_tamper_is_detected() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let spec_path = portable.join("openapi.yaml");
    let spec = fs::read_to_string(&spec_path).expect("spec");
    assert!(spec.contains("/api/ping"), "{spec}");
    fs::write(&spec_path, spec.replace("/api/ping", "/api/renamed")).expect("write spec");

    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    let missing = report["missing_evidence"].as_array().expect("missing");
    assert!(
        missing
            .iter()
            .any(|pointer| pointer == "/paths/GET ~1api~1renamed"),
        "{report}"
    );
    let orphan = report["orphan_evidence"].as_array().expect("orphan");
    assert!(
        orphan
            .iter()
            .any(|pointer| pointer == "/paths/GET ~1api~1ping"),
        "{report}"
    );

    let (strict, code) = verify_json(&portable, &["--strict"]);
    assert_eq!(code, Some(1), "{strict}");
}

#[test]
fn provenance_mismatch_is_reported_and_strict_fails() {
    if !git_available() {
        eprintln!("skipping provenance test: git is not available");
        return;
    }
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let head = commit_all(&portable);

    let mut evidence = read_evidence(&portable);
    evidence["provenance"]["commit"] = json!(head);
    write_evidence(&portable, &evidence);
    let (matching, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{matching}");
    assert_eq!(matching["provenance"]["matches_head"], true, "{matching}");

    let other = "0".repeat(40);
    evidence["provenance"]["commit"] = json!(other);
    write_evidence(&portable, &evidence);

    // Default: the mismatch is reported but does not fail the gate.
    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["provenance"]["matches_head"], false, "{report}");
    assert_eq!(report["provenance"]["recorded_commit"], json!(other));
    assert_eq!(report["provenance"]["head"], json!(head));

    // Strict: the same mismatch fails.
    let (strict, code) = verify_json(&portable, &["--strict"]);
    assert_eq!(code, Some(1), "{strict}");
    assert_eq!(strict["exit_code"], 1);
    assert_eq!(strict["provenance"]["matches_head"], false);
}

#[test]
fn invalid_format_version_is_rejected() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let mut evidence = read_evidence(&portable);
    evidence["format_version"] = json!("2.0");
    write_evidence(&portable, &evidence);

    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(1), "{report}");
    assert_eq!(report["checked"], 0);
    let errors = report["evidence_errors"].as_array().expect("errors");
    assert!(
        errors.iter().any(|error| error
            .as_str()
            .unwrap_or_default()
            .contains("format_version")),
        "{report}"
    );
}

#[test]
fn human_output_reports_the_result() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let output = Command::new(BIN)
        .current_dir(&portable)
        .args([
            "verify",
            "--spec",
            "openapi.yaml",
            "--evidence",
            "evidence.json",
            "--repo",
            portable.to_str().expect("utf8 path"),
        ])
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .output()
        .expect("spawn nasca");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("standalone verification"), "{stdout}");
    assert!(stdout.contains("result: pass (exit 0)"), "{stdout}");
    assert!(
        !portable.join(".nasca").exists(),
        "verify must not create a workspace"
    );
}

#[test]
fn observed_and_malformed_evidence_entries_are_reported_without_mutation() {
    let dir = tempdir().expect("tempdir");
    let portable = assemble_portable(&dir);
    let original = read_evidence(&portable);
    let elements = original["elements"].as_object().expect("elements");
    let operation = elements
        .keys()
        .find(|key| key.starts_with("/paths/") && !key["/paths/".len()..].contains('/'))
        .expect("operation pointer")
        .clone();
    let response = elements
        .keys()
        .find(|key| key.contains("/responses/") && elements[*key].get("citation").is_some())
        .expect("response pointer")
        .clone();

    // An observed grade cannot be reproduced without a probe: reported and
    // demoted in the report only.
    let mut evidence = original.clone();
    evidence["elements"][&operation]["evidence"] = json!("observed:2");
    write_evidence(&portable, &evidence);
    let before = fs::read(portable.join("evidence.json")).expect("evidence bytes");
    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert!(
        report["observed_resets"]
            .as_array()
            .expect("observed resets")
            .iter()
            .any(|reset| reset["pointer"] == json!(operation)
                && reset["reason"] == "probeNotReproduced"),
        "{report}"
    );
    assert_eq!(
        fs::read(portable.join("evidence.json")).expect("evidence bytes"),
        before
    );

    // A cited entry without its citation is reported as missingCitation.
    let mut evidence = original.clone();
    evidence["elements"][&response]
        .as_object_mut()
        .expect("entry")
        .remove("citation");
    write_evidence(&portable, &evidence);
    let before = fs::read(portable.join("evidence.json")).expect("evidence bytes");
    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert!(
        report["stale"]
            .as_array()
            .expect("stale")
            .iter()
            .any(|entry| entry["reason"] == "missingCitation"),
        "{report}"
    );
    assert_eq!(
        fs::read(portable.join("evidence.json")).expect("evidence bytes"),
        before
    );

    // An inferred grade on a structural element is inadmissible.
    let mut evidence = original;
    evidence["elements"][&response]["evidence"] = json!("inferred");
    write_evidence(&portable, &evidence);
    let before = fs::read(portable.join("evidence.json")).expect("evidence bytes");
    let (report, code) = verify_json(&portable, &[]);
    assert_eq!(code, Some(0), "{report}");
    assert!(
        report["stale"]
            .as_array()
            .expect("stale")
            .iter()
            .any(|entry| entry["reason"] == "inadmissibleEvidence"),
        "{report}"
    );
    assert_eq!(
        fs::read(portable.join("evidence.json")).expect("evidence bytes"),
        before
    );
}
