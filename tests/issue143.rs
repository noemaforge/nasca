//! Issue #143: reusable axum + FastAPI port conformance fixture pair.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, DiscoverOptions, SchemaSelection, VerifiedContract};
use nasca::brief::generate;
use nasca::changes::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING};
use nasca::core::evidence::Evidence;
use nasca::core::fragment::Citation;
use nasca::io::openapi_emit::PointerEvidence;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

fn fixture(side: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid report JSON ({err}): stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn gate(spec_b: &Path, evidence_b: Option<&Path>, flags: &[&str]) -> Output {
    let original = fixture("axum");
    let mut command = Command::new(BIN);
    command
        .args([
            "changes",
            "--profile",
            "port",
            "--spec-a",
            original.join("openapi.yaml").to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent");
    if let Some(evidence) = evidence_b {
        command.args(["--evidence-b", evidence.to_str().unwrap()]);
    } else {
        command.args([
            "--evidence-b",
            spec_b
                .with_file_name("missing-evidence.json")
                .to_str()
                .unwrap(),
        ]);
    }
    command.args(flags);
    command.output().expect("spawn gate")
}

fn write_mutation(
    name: &str,
    mutate: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let spec_path = dir.path().join("openapi.yaml");
    let evidence_path = dir.path().join("evidence.json");
    let mut spec: Value = serde_yaml_ng::from_str(
        &fs::read_to_string(fixture("fastapi").join("openapi.yaml")).expect("fixture spec"),
    )
    .expect("parse fixture");
    mutate(&mut spec);
    fs::write(&spec_path, serde_yaml_ng::to_string(&spec).expect("yaml")).expect("spec");
    fs::copy(fixture("fastapi").join("evidence.json"), &evidence_path).expect("evidence");
    assert!(!name.is_empty());
    (dir, spec_path, evidence_path)
}

fn assert_drift(output: &Output, kind: &str, grade: &str) {
    assert_eq!(
        output.status.code(),
        Some(PORT_EXIT_DRIFT),
        "stdout {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report = report(output);
    assert_eq!(report["port_gate"]["failure_class"], "structural_drift");
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| { change["kind"] == kind && change["grade"] == grade }),
        "{report}"
    );
}

#[test]
fn faithful_pair_passes_and_planted_mutations_fail_with_expected_class() {
    let fastapi = fixture("fastapi");
    let clean = gate(
        &fastapi.join("openapi.yaml"),
        Some(&fastapi.join("evidence.json")),
        &[],
    );
    assert!(
        clean.status.success(),
        "stdout {} stderr {}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    let clean_report = report(&clean);
    assert_eq!(clean_report["changes"], json!([]));
    assert_eq!(clean_report["port_gate"]["passed"], true);

    let (_dir, spec, evidence) = write_mutation("removed field", |spec| {
        spec["components"]["schemas"]["Node"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("label");
        let required = spec["components"]["schemas"]["Node"]["required"]
            .as_array_mut()
            .unwrap();
        required.retain(|name| name != "label");
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "schema_property_removed",
        "PORT-MISSING",
    );

    let (_dir, spec, evidence) = write_mutation("added endpoint", |spec| {
        spec["paths"]["/health"] = json!({"get": {
            "operationId": "health",
            "responses": {"200": {"description": "ok"}}
        }});
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "operation_added",
        "PORT-ADDED",
    );

    let (_dir, spec, evidence) = write_mutation("format drift", |spec| {
        spec["components"]["schemas"]["Node"]["properties"]["id"]["format"] = json!("int64");
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "schema_format_changed",
        "PORT-DRIFT",
    );
}

#[test]
fn missing_evidence_fails_and_skip_evidence_is_explicit() {
    let fastapi = fixture("fastapi");
    let spec = fastapi.join("openapi.yaml");
    let missing = gate(&spec, None, &[]);
    assert_eq!(missing.status.code(), Some(PORT_EXIT_EVIDENCE_MISSING));
    let missing_report = report(&missing);
    assert_eq!(
        missing_report["port_gate"]["failure_class"],
        "missing_evidence"
    );

    let skipped = gate(&spec, None, &["--skip-evidence"]);
    assert!(
        skipped.status.success(),
        "stdout {}",
        String::from_utf8_lossy(&skipped.stdout)
    );
    let skipped_report = report(&skipped);
    assert_eq!(skipped_report["port_gate"]["passed"], true);
    assert_eq!(skipped_report["port_gate"]["skip_evidence"], true);
}

fn pointer_evidence(side: &str) -> Vec<PointerEvidence> {
    let root = fixture(side);
    let source_name = if side == "axum" {
        "src/main.rs"
    } else {
        "main.py"
    };
    let source = fs::read_to_string(root.join(source_name)).expect("source");
    let lines: Vec<&str> = source.lines().collect();
    let sidecar: Value =
        serde_json::from_slice(&fs::read(root.join("evidence.json")).expect("evidence"))
            .expect("evidence json");
    sidecar["elements"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(pointer, element)| {
            let citation = &element["citation"];
            let start = citation["start_line"].as_u64().unwrap() as usize;
            let end = citation["end_line"].as_u64().unwrap() as usize;
            let snippet = lines[start - 1..end].join("\n");
            PointerEvidence::new(
                pointer,
                match element["evidence"].as_str().unwrap() {
                    "static" => Evidence::Static,
                    "cited" => Evidence::Cited,
                    other => panic!("unexpected fixture evidence grade {other}"),
                },
            )
            .with_citation(Citation {
                file: citation["file"].as_str().unwrap().to_owned(),
                start_line: start as u32,
                end_line: end as u32,
                snippet,
            })
        })
        .collect()
}

#[test]
fn axum_fixture_brief_retains_recursive_node_as_named_cycle() {
    let input = VerifiedContract {
        yaml: fs::read_to_string(fixture("axum").join("openapi.yaml")).expect("spec"),
        commit: "fixture".to_owned(),
        schemas: Vec::new(),
        routes: Vec::new(),
        evidence: pointer_evidence("axum"),
    };
    let bundle = generate(&input, &["getNode".to_owned()], false).expect("brief");
    assert_eq!(bundle.manifest.operations.len(), 1);
    assert_eq!(
        bundle.manifest.operations[0].operation_id.as_deref(),
        Some("getNode")
    );
    let node = &bundle.shared_schemas["Node"];
    assert_eq!(node.cycle_markers.len(), 1);
    assert_eq!(node.cycle_markers[0].target, "Node");
    assert_eq!(
        node.cycle_markers[0].pointer,
        "/components/schemas/Node/properties/children/items/$ref"
    );
    assert!(bundle.shared_schemas.contains_key("Error"));
    assert!(!bundle.shared_schemas.contains_key("NodeList"));
}

fn copy_source(side: &str, destination: &Path) {
    let source = fixture(side);
    fs::create_dir_all(destination).expect("destination");
    if side == "axum" {
        fs::create_dir_all(destination.join("src")).expect("src");
        fs::copy(source.join("Cargo.toml"), destination.join("Cargo.toml")).expect("cargo");
        fs::copy(source.join("src/main.rs"), destination.join("src/main.rs")).expect("source");
    } else {
        fs::copy(
            source.join("pyproject.toml"),
            destination.join("pyproject.toml"),
        )
        .expect("pyproject");
        fs::copy(source.join("main.py"), destination.join("main.py")).expect("source");
    }
}

#[test]
fn committed_evidence_reverifies_cleanly_against_both_sources() {
    for side in ["axum", "fastapi"] {
        let root = fixture(side);
        let output = Command::new(BIN)
            .args([
                "verify",
                "--strict",
                "--repo",
                root.to_str().unwrap(),
                "--spec",
                root.join("openapi.yaml").to_str().unwrap(),
                "--evidence",
                root.join("evidence.json").to_str().unwrap(),
                "--json",
            ])
            .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
            .output()
            .expect("portable verify");
        assert!(
            output.status.success(),
            "{side}: stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report = report(&output);
        assert_eq!(report["checked"], 23, "{side}: {report}");
        assert_eq!(report["valid"], 23, "{side}: {report}");
        assert_eq!(report["stale"], json!([]), "{side}: {report}");
        assert_eq!(report["missing_evidence"], json!([]), "{side}: {report}");
        assert_eq!(report["orphan_evidence"], json!([]), "{side}: {report}");
    }
}

#[test]
fn both_real_adapters_discover_the_fixture_sources() {
    for side in ["axum", "fastapi"] {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join(side);
        copy_source(side, &repo);
        let mut app = App::init(&repo).expect("init");
        let discovery = app
            .discover_with_options(
                &[],
                DiscoverOptions {
                    schemas: SchemaSelection::All,
                    ..DiscoverOptions::default()
                },
            )
            .unwrap_or_else(|err| panic!("{side} discovery: {err}"));
        assert!(discovery.routes_enqueued >= 3, "{side}: {discovery:?}");
        assert!(discovery.schemas_enqueued >= 3, "{side}: {discovery:?}");
        assert_eq!(discovery.schemas_parked, 0, "{side}: {discovery:?}");
    }
}
