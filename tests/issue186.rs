//! Issue #186: the port gate must check that the port's `evidence.json`
//! supports its contract, not only that the file exists.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::changes::PORT_EXIT_EVIDENCE_MISSING;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

fn fixture(side: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("read json")).expect("json")
}

/// The committed FastAPI port with `evidence` in place of its own sidecar.
fn port_with(evidence: &Value) -> TempDir {
    let dir = tempdir().expect("tempdir");
    fs::copy(
        fixture("fastapi").join("openapi.yaml"),
        dir.path().join("openapi.yaml"),
    )
    .expect("copy spec");
    fs::write(dir.path().join("evidence.json"), evidence.to_string()).expect("evidence");
    dir
}

fn gate(port: &Path, flags: &[&str]) -> (Output, Value) {
    let output = Command::new(BIN)
        .args(["changes", "--profile", "port", "--json", "--spec-a"])
        .arg(fixture("axum").join("openapi.yaml"))
        .arg("--spec-b")
        .arg(port.join("openapi.yaml"))
        .args(flags)
        .output()
        .expect("spawn nasca");
    let report = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    (output, report)
}

fn count_kind(report: &Value, kind: &str) -> usize {
    report["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter(|change| change["kind"] == kind && change["grade"] == "EVIDENCE-MISSING")
        .count()
}

#[test]
fn a_sidecar_that_supports_nothing_fails_with_exit_4() {
    for evidence in [json!({}), json!({"format_version": "1.0", "elements": {}})] {
        let port = port_with(&evidence);
        let (output, report) = gate(port.path(), &[]);
        assert_eq!(
            output.status.code(),
            Some(PORT_EXIT_EVIDENCE_MISSING),
            "{report}"
        );
        let gate_summary = &report["port_gate"];
        assert_eq!(gate_summary["failure_class"], "missing_evidence");
        assert_eq!(gate_summary["evidence_missing"], true);
        let uncovered = gate_summary["evidence_uncovered"].as_u64().unwrap();
        assert!(uncovered > 0);
        assert_eq!(count_kind(&report, "evidence_uncovered") as u64, uncovered);

        let (relaxed, report) = gate(port.path(), &["--skip-evidence"]);
        assert_eq!(relaxed.status.code(), Some(0), "{report}");
        assert_eq!(report["port_gate"]["evidence_uncovered"], uncovered);
    }
}

#[test]
fn one_unsupported_element_is_named() {
    let pointer = "/components/schemas/Node/properties/id";
    for damage in ["remove", "uncite", "inadmissible"] {
        let mut evidence = read_json(&fixture("fastapi").join("evidence.json"));
        let elements = evidence["elements"].as_object_mut().unwrap();
        assert!(elements.contains_key(pointer), "fixture moved");
        match damage {
            "remove" => {
                elements.remove(pointer);
            }
            "uncite" => {
                elements[pointer]
                    .as_object_mut()
                    .unwrap()
                    .remove("citation");
            }
            _ => elements[pointer]["evidence"] = json!("inferred"),
        }
        let port = port_with(&evidence);
        let (output, report) = gate(port.path(), &[]);
        assert_eq!(output.status.code(), Some(PORT_EXIT_EVIDENCE_MISSING));
        let changes = report["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1, "{damage}: {report}");
        assert_eq!(changes[0]["pointer"], pointer);
        assert_eq!(changes[0]["kind"], "evidence_uncovered");
    }
}

#[test]
fn a_copied_sidecar_is_caught_only_with_the_port_source() {
    let copied = read_json(&fixture("axum").join("evidence.json"));
    let port = port_with(&copied);
    let (output, report) = gate(port.path(), &[]);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert!(report["port_gate"].get("evidence_stale").is_none());

    let source = fixture("fastapi");
    let source = source.to_str().unwrap();
    let (output, report) = gate(port.path(), &["--port-source", source]);
    assert_eq!(
        output.status.code(),
        Some(PORT_EXIT_EVIDENCE_MISSING),
        "{report}"
    );
    let stale = report["port_gate"]["evidence_stale"].as_u64().unwrap();
    assert!(stale > 0);
    assert_eq!(count_kind(&report, "evidence_stale") as u64, stale);
}

#[test]
fn the_faithful_port_passes_against_its_source() {
    let source = fixture("fastapi");
    let (output, report) = gate(&source, &["--port-source", source.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert_eq!(report["port_gate"]["evidence_stale"], 0);
    assert_eq!(report["port_gate"]["evidence_uncovered"], 0);
}

#[test]
fn markdown_says_whether_citations_were_checked() {
    let source = fixture("fastapi");
    let run = |extra: &[&str]| {
        let output = Command::new(BIN)
            .args(["changes", "--profile", "port", "--spec-a"])
            .arg(fixture("axum").join("openapi.yaml"))
            .arg("--spec-b")
            .arg(source.join("openapi.yaml"))
            .args(extra)
            .output()
            .expect("spawn nasca");
        String::from_utf8(output.stdout).expect("utf-8")
    };
    assert!(run(&[]).contains("citations not checked against source"));
    assert!(run(&["--port-source", source.to_str().unwrap()]).contains("0 stale citation(s)"));
}

/// A brief manifest for `GET /nodes/{id}` of the original.
fn write_brief(out: &Path) {
    let original = fs::read(fixture("axum").join("openapi.yaml")).expect("original spec");
    let manifest = json!({
        "brief_version": 1,
        "fingerprint_version": 1,
        "nasca_version": "test",
        "commit": "fixture",
        "spec_sha256": nasca::io::sha256::sha256_hex(&original),
        "operations": [{
            "method": "GET",
            "path": "/nodes/{id}",
            "operation_id": "getNode",
            "slug": "get-node",
            "pointer": "/paths/GET ~1nodes~1{id}"
        }]
    });
    fs::write(out.join("manifest.json"), manifest.to_string()).expect("manifest");
}

#[test]
fn a_brief_scope_limits_the_evidence_that_is_required() {
    let mut evidence = read_json(&fixture("fastapi").join("evidence.json"));
    // Keep only what `GET /nodes/{id}` and its schema closure need.
    evidence["elements"]
        .as_object_mut()
        .unwrap()
        .retain(|pointer, _| {
            pointer.starts_with("/paths/GET ~1nodes~1{id}")
                || (pointer.starts_with("/components/schemas/")
                    && !pointer.starts_with("/components/schemas/NodeList"))
        });
    let port = port_with(&evidence);
    let (output, _) = gate(port.path(), &[]);
    assert_eq!(output.status.code(), Some(PORT_EXIT_EVIDENCE_MISSING));

    let briefs = tempdir().expect("tempdir");
    let out = briefs.path();
    write_brief(out);
    let (output, report) = gate(port.path(), &["--briefs", out.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0), "{report}");
}

/// The FastAPI sidecar with every citation replaced.
fn cited_as(citation: &Value) -> Value {
    let mut evidence = read_json(&fixture("fastapi").join("evidence.json"));
    for entry in evidence["elements"].as_object_mut().unwrap().values_mut() {
        entry["citation"] = citation.clone();
    }
    evidence
}

#[test]
fn malformed_citations_fail_with_or_without_the_port_source() {
    let source = fixture("fastapi");
    let source = source.to_str().unwrap();
    for citation in [
        json!({"file": "", "start_line": 0, "end_line": 0}),
        json!({"file": "/etc/hosts", "start_line": 1, "end_line": 1}),
        json!({"file": "main.py", "start_line": 1, "end_line": 900}),
        json!({"file": "main.py", "start_line": 5, "end_line": 4}),
        json!({"file": "main.py", "start_line": 1}),
        json!("main.py:1"),
    ] {
        let port = port_with(&cited_as(&citation));
        for flags in [&[][..], &["--port-source", source][..]] {
            let (output, report) = gate(port.path(), flags);
            assert_eq!(
                output.status.code(),
                Some(PORT_EXIT_EVIDENCE_MISSING),
                "{citation} {flags:?}: {report}"
            );
            assert!(report["port_gate"]["evidence_uncovered"].as_u64().unwrap() > 0);
            let detail = report["changes"][0]["detail"].as_str().unwrap();
            assert!(detail.contains("citation"), "{detail}");
        }
        let (relaxed, report) = gate(port.path(), &["--skip-evidence"]);
        assert_eq!(relaxed.status.code(), Some(0), "{report}");
    }
}

#[test]
fn a_malformed_document_fails_with_or_without_the_port_source() {
    let source = fixture("fastapi");
    let source = source.to_str().unwrap();
    let whole = read_json(&fixture("fastapi").join("evidence.json"));
    let mut cases = Vec::new();
    for field in ["$schema", "format_version", "openapi"] {
        let mut evidence = whole.clone();
        evidence.as_object_mut().unwrap().remove(field);
        cases.push(evidence);
    }
    for (field, value) in [
        ("format_version", json!("2.0")),
        ("extra", json!(1)),
        ("provenance", json!({"commit": "nope"})),
    ] {
        let mut evidence = whole.clone();
        evidence[field] = value;
        cases.push(evidence);
    }
    // An entry that is not about a contract element.
    let mut evidence = whole.clone();
    evidence["elements"]["not-a-pointer"] = json!({"evidence": "cited"});
    cases.push(evidence);
    for evidence in cases {
        let port = port_with(&evidence);
        for flags in [&[][..], &["--port-source", source][..]] {
            let (output, report) = gate(port.path(), flags);
            assert_eq!(
                output.status.code(),
                Some(PORT_EXIT_EVIDENCE_MISSING),
                "{flags:?}: {report}"
            );
            assert_eq!(report["port_gate"]["evidence_malformed"], 1);
            assert_eq!(report["port_gate"]["evidence_uncovered"], 0);
            assert_eq!(count_kind(&report, "evidence_malformed"), 1, "{report}");
        }
        let (relaxed, report) = gate(port.path(), &["--skip-evidence"]);
        assert_eq!(relaxed.status.code(), Some(0), "{report}");
    }
}

#[test]
fn a_brief_scope_ignores_malformed_entries_outside_it() {
    let briefs = tempdir().expect("tempdir");
    let briefs = briefs.path();
    write_brief(briefs);
    let flags = ["--briefs", briefs.to_str().unwrap()];
    let bad = json!({"file": "", "start_line": 0, "end_line": 0});
    for (pointer, code) in [
        ("/paths/POST ~1nodes", 0),
        ("/paths/GET ~1nodes~1{id}", PORT_EXIT_EVIDENCE_MISSING),
    ] {
        let mut evidence = read_json(&fixture("fastapi").join("evidence.json"));
        evidence["elements"][pointer]["citation"] = bad.clone();
        let port = port_with(&evidence);
        let (output, report) = gate(port.path(), &flags);
        assert_eq!(output.status.code(), Some(code), "{pointer}: {report}");
        let (output, _) = gate(port.path(), &[]);
        assert_eq!(output.status.code(), Some(PORT_EXIT_EVIDENCE_MISSING));
    }
}

#[test]
fn an_identical_sidecar_is_a_warning() {
    let identical = |report: &Value| {
        report["warnings"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|warning| warning.as_str().unwrap().contains("are identical"))
    };
    // A copied sidecar verifies against the source that it was made for.
    let port = tempdir().expect("tempdir");
    for (side, file) in [("fastapi", "openapi.yaml"), ("axum", "evidence.json")] {
        fs::copy(fixture(side).join(file), port.path().join(file)).expect("copy");
    }
    let original = fixture("axum");
    let flags = ["--port-source", original.to_str().unwrap()];
    let (output, report) = gate(port.path(), &flags);
    assert_eq!(output.status.code(), Some(0), "{report}");
    assert!(identical(&report), "{report}");

    let (output, report) = gate(&fixture("fastapi"), &[]);
    assert_eq!(output.status.code(), Some(0));
    assert!(!identical(&report), "{report}");
}

#[test]
fn port_source_needs_the_port_profile_and_plain_files() {
    let source = fixture("fastapi");
    let output = Command::new(BIN)
        .args(["changes", "--spec-a"])
        .arg(fixture("axum").join("openapi.yaml"))
        .arg("--spec-b")
        .arg(source.join("openapi.yaml"))
        .arg("--port-source")
        .arg(&source)
        .output()
        .expect("spawn nasca");
    assert_eq!(output.status.code(), Some(2));
}
