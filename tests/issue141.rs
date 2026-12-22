//! Port-gate CI ergonomics (issue #141): stable JSON, SARIF, and exit classes.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::changes::{
    Change, ChangeReport, PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW, PortGrade,
    Severity, exit_code_class,
};
use nasca::sarif::{SarifFinding, SarifLog};
use serde_json::{Value, json};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const SARIF_SCHEMA: &str = include_str!("fixtures/sarif/sarif-schema-2.1.0.json");

fn fixture(side: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
}

fn copy_side(side: &str, destination: &Path) {
    fs::create_dir_all(destination).expect("create fixture side");
    for file in ["openapi.yaml", "evidence.json"] {
        fs::copy(fixture(side).join(file), destination.join(file)).expect("copy fixture artifact");
    }
}

fn fixture_pair(drift: bool) -> TempDir {
    let dir = TempDir::new().expect("temporary fixture");
    copy_side("axum", &dir.path().join("original"));
    copy_side("fastapi", &dir.path().join("port"));
    if drift {
        let path = dir.path().join("port/openapi.yaml");
        let mut spec: Value = serde_yaml_ng::from_str(
            &fs::read_to_string(&path).expect("read port spec before mutation"),
        )
        .expect("parse port spec");
        spec["components"]["schemas"]["Node"]["properties"]["id"]["format"] = json!("int64");
        fs::write(
            &path,
            serde_yaml_ng::to_string(&spec).expect("serialize drift"),
        )
        .expect("drift");
    }
    dir
}

fn run(root: &Path, extra: &[&str]) -> Output {
    Command::new(BIN)
        .current_dir(root)
        .args([
            "changes",
            "--profile",
            "port",
            "--spec-a",
            "original/openapi.yaml",
            "--spec-b",
            "port/openapi.yaml",
        ])
        .args(extra)
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .expect("run port gate")
}

fn json_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON ({error}): stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn assert_valid_sarif(document: &Value) {
    let schema: Value = serde_json::from_str(SARIF_SCHEMA).expect("SARIF schema JSON");
    let validator = jsonschema::validator_for(&schema).expect("compile SARIF schema");
    let errors: Vec<String> = validator
        .iter_errors(document)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "SARIF schema errors: {errors:#?}\n{}",
        serde_json::to_string_pretty(document).unwrap_or_default()
    );
}

fn assert_snapshot(name: &str, actual: &[u8]) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/changes")
        .join(name);
    if std::env::var_os("NASCA_UPDATE_SNAPSHOTS").is_some() {
        fs::write(&path, actual).expect("update snapshot");
    }
    let expected = fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "read {}: {error}; regenerate with NASCA_UPDATE_SNAPSHOTS=1 cargo test --test issue141",
            path.display()
        )
    });
    assert_eq!(actual, expected, "snapshot {} drifted", path.display());
}

#[test]
fn clean_plain_json_is_stable_and_carries_provenance_hashes() {
    let fixture = fixture_pair(false);
    let first = run(fixture.path(), &["--json"]);
    assert!(
        first.status.success(),
        "stdout {} stderr {}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let report = json_stdout(&first);
    assert_eq!(report["mode"], "plain");
    assert_eq!(report["profile"], "port");
    assert_eq!(report["changes"], json!([]));
    assert_eq!(report["port_gate"]["passed"], true);
    assert_eq!(report["port_gate"]["exit_code"], 0);
    for side in ["from", "to"] {
        assert_eq!(
            report["sides"][side]["spec_sha256"].as_str().unwrap().len(),
            64
        );
        assert_eq!(
            report["sides"][side]["evidence_sha256"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
    }
    let repeated = run(fixture.path(), &["--json"]);
    assert!(repeated.status.success());
    assert_eq!(first.stdout, repeated.stdout, "JSON must be byte-stable");
    assert_snapshot("port-gate-clean.json", &first.stdout);
}

#[test]
fn drift_json_and_sarif_are_stable_valid_and_one_to_one() {
    let fixture = fixture_pair(true);
    let output = run(fixture.path(), &["--json", "--sarif", "port-gate.sarif"]);
    assert_eq!(output.status.code(), Some(PORT_EXIT_DRIFT));
    let report = json_stdout(&output);
    assert_eq!(report["port_gate"]["failure_class"], "structural_drift");
    let changes = report["changes"].as_array().expect("drift records");
    assert_eq!(changes.len(), 1, "{report}");
    assert_eq!(changes[0]["grade"], "PORT-DRIFT");
    assert_eq!(changes[0]["kind"], "schema_format_changed");
    assert!(changes[0]["evidence_before"]["citation"]["file"].is_string());
    assert_snapshot("port-gate-drift.json", &output.stdout);

    let sarif_path = fixture.path().join("port-gate.sarif");
    let first_text = fs::read_to_string(&sarif_path).expect("read SARIF");
    let document: Value = serde_json::from_str(&first_text).expect("SARIF JSON");
    assert_valid_sarif(&document);
    let sarif_run = &document["runs"][0];
    let results = sarif_run["results"].as_array().expect("SARIF results");
    assert_eq!(results.len(), changes.len(), "one result per drift record");
    let result = &results[0];
    assert_eq!(result["ruleId"], "nasca/port/drift");
    assert_eq!(result["level"], "error");
    assert_eq!(result["properties"]["grade"], "PORT-DRIFT");
    assert_eq!(result["properties"]["pointer"], changes[0]["pointer"]);
    let message = result["message"]["text"].as_str().expect("message");
    assert!(
        message.contains(changes[0]["pointer"].as_str().unwrap()),
        "{message}"
    );
    assert!(
        message.contains("original citation: src/main.rs:"),
        "{message}"
    );
    assert!(
        message.contains("port spec: port/openapi.yaml"),
        "{message}"
    );
    let physical = &result["locations"][0]["physicalLocation"];
    assert_eq!(physical["artifactLocation"]["uri"], "port/openapi.yaml");
    assert_eq!(physical["artifactLocation"]["uriBaseId"], "%SRCROOT%");
    assert!(physical.get("region").is_none(), "no invented spec line");
    let fingerprint = result["partialFingerprints"]["nascaFinding/v1"]
        .as_str()
        .expect("fingerprint");
    assert_eq!(fingerprint.len(), 64);
    assert_eq!(
        sarif_run["tool"]["driver"]["rules"][0]["id"],
        "nasca/port/drift"
    );
    assert_eq!(
        sarif_run["tool"]["driver"]["rules"][0]["defaultConfiguration"]["level"],
        "error"
    );

    let repeated = run(
        fixture.path(),
        &["--json", "--sarif", "port-gate-second.sarif"],
    );
    assert_eq!(repeated.status.code(), Some(PORT_EXIT_DRIFT));
    assert_eq!(output.stdout, repeated.stdout, "JSON must be byte-stable");
    assert_eq!(
        first_text,
        fs::read_to_string(fixture.path().join("port-gate-second.sarif")).expect("second SARIF"),
        "SARIF and fingerprints must be byte-stable"
    );
}

#[test]
fn git_mode_sarif_locates_the_to_spec() {
    let repo = TempDir::new().expect("git fixture");
    copy_side("axum", repo.path());
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["add", "openapi.yaml", "evidence.json"]);
    git(&[
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "original",
    ]);
    copy_side("fastapi", repo.path());
    let spec_path = repo.path().join("openapi.yaml");
    let mut spec: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&spec_path).expect("port spec")).expect("YAML");
    spec["components"]["schemas"]["Node"]["properties"]["id"]["format"] = json!("int64");
    fs::write(
        &spec_path,
        serde_yaml_ng::to_string(&spec).expect("drift YAML"),
    )
    .expect("drift");
    git(&["add", "openapi.yaml", "evidence.json"]);
    git(&[
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "port",
    ]);

    let output = Command::new(BIN)
        .current_dir(repo.path())
        .args([
            "changes",
            "--repo",
            ".",
            "--profile",
            "port",
            "--from",
            "HEAD~1",
            "--to",
            "HEAD",
            "--spec",
            "openapi.yaml",
            "--sarif",
            "git.sarif",
        ])
        .output()
        .expect("git port gate");
    assert_eq!(output.status.code(), Some(PORT_EXIT_DRIFT));
    let document: Value =
        serde_json::from_slice(&fs::read(repo.path().join("git.sarif")).expect("read git SARIF"))
            .expect("git SARIF JSON");
    assert_valid_sarif(&document);
    let results = document["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "nasca/port/drift");
    assert_eq!(
        results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "openapi.yaml"
    );
    assert!(
        results[0]["message"]["text"]
            .as_str()
            .unwrap()
            .contains("original citation: src/main.rs:7")
    );
}

#[test]
fn plain_mode_sarif_relativizes_spec_when_cwd_differs_from_repo() {
    let root = TempDir::new().expect("root fixture");
    let repo = root.path().join("repo");
    copy_side("axum", &repo.join("original"));
    copy_side("fastapi", &repo.join("port"));
    let port_spec = repo.join("port/openapi.yaml");
    let mut spec: Value =
        serde_yaml_ng::from_str(&fs::read_to_string(&port_spec).expect("read port spec"))
            .expect("parse port spec");
    spec["components"]["schemas"]["Node"]["properties"]["id"]["format"] = json!("int64");
    fs::write(
        &port_spec,
        serde_yaml_ng::to_string(&spec).expect("serialize drift"),
    )
    .expect("drift");
    let cwd = root.path().join("work");
    fs::create_dir_all(&cwd).expect("cwd dir");

    let output = Command::new(BIN)
        .current_dir(&cwd)
        .args([
            "changes",
            "--repo",
            "../repo",
            "--profile",
            "port",
            "--spec-a",
            "../repo/original/openapi.yaml",
            "--spec-b",
            "../repo/port/openapi.yaml",
            "--sarif",
            "out.sarif",
        ])
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .expect("run port gate");
    assert_eq!(output.status.code(), Some(PORT_EXIT_DRIFT));
    let document: Value =
        serde_json::from_slice(&fs::read(repo.join("out.sarif")).expect("read SARIF"))
            .expect("SARIF JSON");
    assert_valid_sarif(&document);
    let results = document["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "port/openapi.yaml"
    );
}

#[test]
fn sarif_stdout_suppresses_markdown_and_stdout_conflicts_are_rejected() {
    let fixture = fixture_pair(true);
    let output = run(fixture.path(), &["--sarif", "-"]);
    assert_eq!(output.status.code(), Some(PORT_EXIT_DRIFT));
    let document = json_stdout(&output);
    assert_valid_sarif(&document);
    assert_eq!(document["runs"][0]["results"].as_array().unwrap().len(), 1);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Contract change report"));

    let conflict = run(fixture.path(), &["--json", "--sarif", "-"]);
    assert_eq!(conflict.status.code(), Some(1));
    assert!(conflict.stdout.is_empty());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("both write to stdout"));
}

#[test]
fn standard_profile_rejects_sarif_and_keeps_its_existing_behavior() {
    let fixture = fixture_pair(true);
    let rejected = Command::new(BIN)
        .current_dir(fixture.path())
        .args([
            "changes",
            "--spec-a",
            "original/openapi.yaml",
            "--spec-b",
            "port/openapi.yaml",
            "--sarif",
            "standard.sarif",
        ])
        .output()
        .expect("standard SARIF rejection");
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("requires --profile port"));
    assert!(!fixture.path().join("standard.sarif").exists());

    let standard = Command::new(BIN)
        .current_dir(fixture.path())
        .args([
            "changes",
            "--spec-a",
            "original/openapi.yaml",
            "--spec-b",
            "port/openapi.yaml",
            "--json",
        ])
        .output()
        .expect("standard report");
    assert!(standard.status.success());
    let report = json_stdout(&standard);
    assert!(report.get("profile").is_none());
    assert!(report.get("port_gate").is_none());
    assert!(!report["changes"].as_array().unwrap().is_empty());
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|change| change.get("grade").is_none())
    );
}

#[test]
fn every_port_grade_exports_once_with_relaxation_aware_levels() {
    let mut report: ChangeReport =
        serde_json::from_str(include_str!("fixtures/changes/port-gate-clean.json"))
            .expect("clean report fixture");
    report.changes = [
        PortGrade::PortDrift,
        PortGrade::PortAdded,
        PortGrade::PortMissing,
        PortGrade::EvidenceMissing,
        PortGrade::FingerprintSkew,
        PortGrade::OutOfScope,
    ]
    .into_iter()
    .enumerate()
    .map(|(index, grade)| {
        Change::new(
            format!("record_{index}"),
            Severity::Review,
            format!("/records/{index}"),
        )
        .with_grade(grade)
    })
    .collect();
    let gate = report.port_gate.as_mut().expect("port gate");
    gate.allowed_added = true;
    gate.allowed_missing = true;
    gate.skip_evidence = true;
    gate.accepted_skew = Some("1:2".to_owned());

    let findings = SarifFinding::all_from_port(&report);
    assert_eq!(findings.len(), report.changes.len());
    let document =
        serde_json::to_value(SarifLog::from_findings(&findings, "test")).expect("serialize SARIF");
    assert_valid_sarif(&document);
    let results = document["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 6);
    let actual: BTreeMap<&str, &str> = results
        .iter()
        .map(|result| {
            (
                result["ruleId"].as_str().unwrap(),
                result["level"].as_str().unwrap(),
            )
        })
        .collect();
    let expected = BTreeMap::from([
        ("nasca/port/drift", "error"),
        ("nasca/port/added", "warning"),
        ("nasca/port/missing", "warning"),
        ("nasca/port/evidence-missing", "warning"),
        ("nasca/port/fingerprint-skew", "warning"),
        ("nasca/port/out-of-scope", "note"),
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn exit_code_classes_cover_gate_usage_and_runtime_failures() {
    assert_eq!(exit_code_class(0), "pass");
    assert_eq!(exit_code_class(PORT_EXIT_DRIFT), "drift");
    assert_eq!(
        exit_code_class(PORT_EXIT_EVIDENCE_MISSING),
        "missing-evidence"
    );
    assert_eq!(exit_code_class(PORT_EXIT_SKEW), "fingerprint-skew");
    assert_eq!(exit_code_class(2), "usage");
    assert_eq!(exit_code_class(1), "error");
    assert_eq!(exit_code_class(99), "error");
}
