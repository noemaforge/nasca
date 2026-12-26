//! End-to-end tests for issue #139: `nasca changes --profile port` strict
//! port conformance gate in both git and plain-files modes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::changes::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING, PORT_EXIT_SKEW};
use nasca::fingerprint::fingerprint;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Plain,
    Git,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Git => "git",
        }
    }
}

#[derive(Debug, Clone)]
struct Scenario {
    spec_a: Value,
    spec_b: Value,
    evidence_a: Option<Value>,
    evidence_b: Option<Value>,
    fingerprint_b_version: Option<u32>,
}

impl Scenario {
    fn identical() -> Self {
        let spec = base_spec();
        Self {
            spec_a: spec.clone(),
            spec_b: spec,
            evidence_a: Some(evidence(5, 6)),
            evidence_b: Some(evidence(5, 6)),
            fingerprint_b_version: None,
        }
    }
}

fn base_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "Port Fixture", "version": "1.0.0" },
        "paths": {
            "/users/{id}": {
                "get": {
                    "operationId": "getUser",
                    "summary": "Get one user",
                    "description": "Original prose description.",
                    "tags": ["users"],
                    "externalDocs": { "url": "https://example.com/users" },
                    "parameters": [
                        {
                            "name": "id",
                            "in": "path",
                            "required": true,
                            "description": "User identifier",
                            "schema": { "type": "string", "example": "abc" }
                        }
                    ],
                    "responses": {
                        "200": {
                            "description": "ok",
                            "headers": {
                                "X-Request-Id": {
                                    "description": "correlation id",
                                    "schema": { "type": "string" }
                                }
                            },
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/User" }
                                }
                            }
                        }
                    },
                    "security": [{ "bearer": [] }]
                }
            },
            "/widgets": {
                "get": {
                    "operationId": "listWidgets",
                    "responses": {
                        "200": {
                            "description": "ok",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/Widget" }
                                }
                            }
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "User": {
                    "type": "object",
                    "description": "A user",
                    "required": ["id", "email"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid", "description": "identifier" },
                        "email": { "type": "string", "examples": ["a@example.com"] },
                        "score": {
                            "type": "number",
                            "default": 0,
                            "nullable": false,
                            "minimum": 0
                        }
                    }
                },
                "Widget": {
                    "type": "object",
                    "required": ["id"],
                    "properties": { "id": { "type": "string" } }
                },
                "Unused": {
                    "type": "object",
                    "properties": { "note": { "type": "string" } }
                }
            }
        }
    })
}

fn evidence(id_line: u32, email_line: u32) -> Value {
    json!({
        "format_version": "1.0",
        "elements": {
            "/paths/GET ~1users~1{id}": {"evidence": "cited", "citation": {"file": "src/server.rs", "start_line": 10, "end_line": 10}},
            "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
            "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": id_line, "end_line": id_line}},
            "/components/schemas/User/properties/email": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": email_line, "end_line": email_line}},
            "/components/schemas/Widget": {"evidence": "static", "citation": {"file": "src/widgets.rs", "start_line": 20, "end_line": 20}},
            "/components/schemas/Unused": {"evidence": "static", "citation": {"file": "src/unused.rs", "start_line": 1, "end_line": 1}}
        }
    })
}

fn prose_edit(spec: &mut Value) {
    spec["info"]["description"] = json!("Rewritten info prose.");
    spec["paths"]["/users/{id}"]["get"]["summary"] = json!("Fetch one user");
    spec["paths"]["/users/{id}"]["get"]["description"] = json!("Completely different prose.");
    spec["paths"]["/users/{id}"]["get"]["tags"] = json!(["people", "accounts"]);
    spec["paths"]["/users/{id}"]["get"]["externalDocs"]["url"] = json!("https://example.org/other");
    spec["paths"]["/users/{id}"]["get"]["parameters"][0]["description"] =
        json!("Changed parameter prose");
    spec["paths"]["/users/{id}"]["get"]["parameters"][0]["schema"]["example"] = json!("xyz");
    spec["paths"]["/users/{id}"]["get"]["responses"]["200"]["description"] =
        json!("changed response prose");
    spec["paths"]["/users/{id}"]["get"]["responses"]["200"]["headers"]["X-Request-Id"]["description"] =
        json!("changed header prose");
    spec["components"]["schemas"]["User"]["description"] = json!("Rewritten schema prose");
    spec["components"]["schemas"]["User"]["properties"]["id"]["description"] =
        json!("rewritten identifier prose");
    spec["components"]["schemas"]["User"]["properties"]["email"]["examples"] =
        json!(["b@example.com"]);
    spec["components"]["schemas"]["User"]["properties"]["score"]["example"] = json!(7);
}

fn replace_ref(value: &mut Value, old: &str, new: &str) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if key == "$ref"
                    && child
                        .as_str()
                        .is_some_and(|reference| reference == format!("#/components/schemas/{old}"))
                {
                    *child = json!(format!("#/components/schemas/{new}"));
                } else {
                    replace_ref(child, old, new);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                replace_ref(item, old, new);
            }
        }
        _ => {}
    }
}

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue139-git-home-{}-does-not-exist",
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
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

fn git_available() -> bool {
    let mut command = Command::new("git");
    command.arg("--version");
    hermetic_git(&mut command);
    command.output().is_ok_and(|out| out.status.success())
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(args)
        .stdin(std::process::Stdio::null());
    hermetic_git(&mut command);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Give every contract element an evidence entry, so that a scenario about
/// drift or skew is not also a missing-evidence failure (issue #186).
fn complete_evidence(spec: &Value, evidence: &Value) -> Value {
    let mut evidence = evidence.clone();
    evidence["openapi"] = json!("3.1.0");
    evidence["$schema"] = json!(nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL);
    let spec = serde_yaml_ng::to_value(spec).expect("spec value");
    let elements = evidence["elements"].as_object_mut().expect("elements");
    for pointer in nasca::standalone::contract_evidence(&spec, |_| None).required {
        elements.entry(pointer).or_insert_with(|| {
            json!({"evidence": "cited", "citation": {"file": "src/filled.rs", "start_line": 1, "end_line": 1}})
        });
    }
    evidence
}

fn write_side(
    dir: &Path,
    spec: &Value,
    evidence: Option<&Value>,
    fingerprint_version: Option<u32>,
) {
    fs::create_dir_all(dir).expect("side dir");
    let spec_path = dir.join("openapi.yaml");
    fs::write(
        &spec_path,
        serde_json::to_vec_pretty(spec).expect("spec json"),
    )
    .expect("write spec");
    let evidence_path = dir.join("evidence.json");
    match evidence {
        Some(evidence) => {
            fs::write(
                &evidence_path,
                serde_json::to_vec_pretty(&complete_evidence(spec, evidence))
                    .expect("evidence json"),
            )
            .expect("write evidence");
        }
        None => {
            let _ = fs::remove_file(&evidence_path);
        }
    }
    let fingerprint_path = dir.join("fingerprint.json");
    match fingerprint_version {
        Some(version) => {
            let mut document = fingerprint(spec);
            document.fingerprint = version;
            fs::write(
                &fingerprint_path,
                serde_json::to_vec_pretty(&document).expect("fingerprint json"),
            )
            .expect("write fingerprint");
        }
        None => {
            let _ = fs::remove_file(&fingerprint_path);
        }
    }
}

fn run_scenario(mode: Mode, scenario: &Scenario, flags: &[&str], json_output: bool) -> Output {
    match mode {
        Mode::Plain => {
            let dir = tempdir().expect("tempdir");
            let a = dir.path().join("original");
            let b = dir.path().join("port");
            write_side(&a, &scenario.spec_a, scenario.evidence_a.as_ref(), None);
            write_side(
                &b,
                &scenario.spec_b,
                scenario.evidence_b.as_ref(),
                scenario.fingerprint_b_version,
            );
            let mut command = Command::new(BIN);
            command
                .arg("changes")
                .arg("--profile")
                .arg("port")
                .arg("--spec-a")
                .arg(a.join("openapi.yaml"))
                .arg("--spec-b")
                .arg(b.join("openapi.yaml"))
                .arg("--vimanam")
                .arg(NO_VIMANAM)
                .args(flags);
            if json_output {
                command.arg("--json");
            }
            command.env("GIT_CEILING_DIRECTORIES", git_ceiling());
            command.output().expect("spawn nasca")
        }
        Mode::Git => {
            let dir = tempdir().expect("tempdir");
            let repo = dir.path().to_path_buf();
            git(&repo, &["init", "-q"]);
            write_side(&repo, &scenario.spec_a, scenario.evidence_a.as_ref(), None);
            let from = commit(&repo, "original");
            write_side(
                &repo,
                &scenario.spec_b,
                scenario.evidence_b.as_ref(),
                scenario.fingerprint_b_version,
            );
            let to = commit(&repo, "port");
            let mut command = Command::new(BIN);
            command
                .arg("changes")
                .arg("--repo")
                .arg(&repo)
                .arg("--profile")
                .arg("port")
                .arg("--from")
                .arg(&from)
                .arg("--to")
                .arg(&to)
                .arg("--spec")
                .arg("openapi.yaml")
                .arg("--vimanam")
                .arg(NO_VIMANAM)
                .args(flags);
            if json_output {
                command.arg("--json");
            }
            hermetic_git(&mut command);
            command.output().expect("spawn nasca")
        }
    }
}

fn parse_report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): stdout: {} stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn modes() -> Vec<Mode> {
    let mut modes = vec![Mode::Plain];
    if git_available() {
        modes.push(Mode::Git);
    } else {
        eprintln!("skipping git mode: git is not available");
    }
    modes
}

fn assert_gate_failure(output: &Output, report: &Value, code: i32, class: &str) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "expected exit {code}, report: {report}, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "gate failure must not emit an error envelope: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(report["profile"], "port");
    assert_eq!(report["port_gate"]["passed"], false);
    assert_eq!(report["port_gate"]["exit_code"], code);
    assert_eq!(report["port_gate"]["failure_class"], class);
}

fn find_grade<'a>(report: &'a Value, grade: &str) -> Vec<&'a Value> {
    report["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter(|change| change["grade"] == grade)
        .collect()
}

#[test]
fn port_exit_codes_are_distinct_from_existing_semantics() {
    assert_eq!(PORT_EXIT_DRIFT, 3);
    assert_eq!(PORT_EXIT_EVIDENCE_MISSING, 4);
    assert_eq!(PORT_EXIT_SKEW, 5);
}

#[test]
fn port_prose_only_edit_passes_with_zero_flags() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        prose_edit(&mut scenario.spec_b);
        let output = run_scenario(mode, &scenario, &[], true);
        assert!(
            output.status.success(),
            "{}: exit {:?}, report: {}",
            mode.label(),
            output.status.code(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["profile"], "port", "{}", mode.label());
        assert_eq!(report["changes"], json!([]), "{}: {report}", mode.label());
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["exit_code"], 0);
        assert_eq!(report["port_gate"]["added"], 0);
        assert_eq!(report["port_gate"]["missing"], 0);
        assert_eq!(report["port_gate"]["changed"], 0);
        assert_eq!(report["port_gate"]["fingerprint_skew"], false);
        assert_eq!(report["port_gate"]["evidence_missing"], false);
    }
}

#[test]
fn port_strict_default_fails_changed_field_and_allow_flags_do_not_relax_it() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.evidence_b = Some(evidence(7, 6));

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(report["port_gate"]["changed"], 1, "{}", mode.label());
        let drifts = find_grade(&report, "PORT-DRIFT");
        assert_eq!(drifts.len(), 1, "{}: {report}", mode.label());
        let drift = drifts[0];
        assert_eq!(drift["kind"], "schema_type_changed");
        assert_eq!(
            drift["pointer"],
            "/components/schemas/User/properties/id/type"
        );
        assert_eq!(
            drift["evidence_before"]["citation"]["start_line"],
            5,
            "{}",
            mode.label()
        );
        assert_eq!(
            drift["evidence_after"]["citation"]["start_line"],
            7,
            "{}",
            mode.label()
        );

        // Added/missing relaxations never permit a changed field.
        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
    }
}

#[test]
fn port_format_delta_fails_without_any_relaxation() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["format"] =
            json!("int64");
        let output = run_scenario(
            mode,
            &scenario,
            &["--allow-added", "--allow-missing", "--skip-evidence"],
            true,
        );
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT");
        assert!(
            drift
                .iter()
                .any(|change| change["kind"] == "schema_format_changed"),
            "{}: {report}",
            mode.label()
        );
    }
}

#[test]
fn port_added_and_missing_deltas_require_their_own_flags() {
    for mode in modes() {
        // Added schema: fails by default and under only --allow-missing.
        let mut added = Scenario::identical();
        added.spec_b["components"]["schemas"]["Extra"] = json!({
            "type": "object",
            "properties": { "x": { "type": "string" } }
        });
        let output = run_scenario(mode, &added, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(
            find_grade(&report, "PORT-ADDED").len(),
            1,
            "{}",
            mode.label()
        );

        let output = run_scenario(mode, &added, &["--allow-missing"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");

        let output = run_scenario(mode, &added, &["--allow-added"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["added"], 1);
        assert_eq!(find_grade(&report, "PORT-ADDED").len(), 1);

        // Missing schema: fails by default and under only --allow-added.
        let mut missing = Scenario::identical();
        missing.spec_b["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Unused");
        let output = run_scenario(mode, &missing, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(
            find_grade(&report, "PORT-MISSING").len(),
            1,
            "{}",
            mode.label()
        );

        let output = run_scenario(mode, &missing, &["--allow-added"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");

        let output = run_scenario(mode, &missing, &["--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["missing"], 1);
        assert_eq!(find_grade(&report, "PORT-MISSING").len(), 1);
    }
}

#[test]
fn port_schema_rename_passes_only_with_both_flags_and_renders_hint() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        let widget = scenario.spec_b["components"]["schemas"]["Widget"].clone();
        scenario.spec_b["components"]["schemas"]
            .as_object_mut()
            .expect("schemas")
            .remove("Widget");
        scenario.spec_b["components"]["schemas"]["Gadget"] = widget;
        replace_ref(&mut scenario.spec_b, "Widget", "Gadget");
        scenario.evidence_b = Some(evidence(5, 6));

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let missing = find_grade(&report, "PORT-MISSING");
        let added = find_grade(&report, "PORT-ADDED");
        assert_eq!(missing.len(), 1, "{}: {report}", mode.label());
        assert_eq!(added.len(), 1, "{}: {report}", mode.label());
        assert_eq!(missing[0]["kind"], "schema_removed");
        assert_eq!(added[0]["kind"], "schema_added");
        assert_eq!(missing[0]["likely_rename"]["from"], "Widget");
        assert_eq!(missing[0]["likely_rename"]["to"], "Gadget");
        assert_eq!(added[0]["likely_rename"]["from"], "Widget");
        assert_eq!(added[0]["likely_rename"]["to"], "Gadget");
        assert!(
            !report["changes"]
                .as_array()
                .expect("changes")
                .iter()
                .any(|change| change["grade"] == "PORT-DRIFT"),
            "a rename must not be collapsed into a ref drift: {report}"
        );

        for flags in [&["--allow-added"][..], &["--allow-missing"][..]] {
            let output = run_scenario(mode, &scenario, flags, true);
            let report = parse_report(&output);
            assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        }

        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["added"], 1);
        assert_eq!(report["port_gate"]["missing"], 1);

        let human = run_scenario(
            mode,
            &scenario,
            &["--allow-added", "--allow-missing"],
            false,
        );
        assert!(
            human.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&human.stdout)
        );
        let markdown = String::from_utf8_lossy(&human.stdout);
        assert!(markdown.contains("PORT-ADDED"), "{markdown}");
        assert!(markdown.contains("PORT-MISSING"), "{markdown}");
        assert!(
            markdown.contains("likely rename: `Widget` -> `Gadget`"),
            "{markdown}"
        );
    }
}

#[test]
fn port_missing_evidence_fails_with_exit_4_and_skip_evidence_warns() {
    for mode in modes() {
        for missing_side in ["from", "to"] {
            let mut scenario = Scenario::identical();
            if missing_side == "from" {
                scenario.evidence_a = None;
            } else {
                scenario.evidence_b = None;
            }
            let output = run_scenario(mode, &scenario, &[], true);
            let report = parse_report(&output);
            assert_gate_failure(
                &output,
                &report,
                PORT_EXIT_EVIDENCE_MISSING,
                "missing_evidence",
            );
            assert_eq!(report["port_gate"]["evidence_missing"], true);
            assert_eq!(
                find_grade(&report, "EVIDENCE-MISSING").len(),
                1,
                "{} {missing_side}: {report}",
                mode.label()
            );

            let output = run_scenario(mode, &scenario, &["--skip-evidence"], true);
            assert!(
                output.status.success(),
                "{} {missing_side}: exit {:?}, report: {}",
                mode.label(),
                output.status.code(),
                String::from_utf8_lossy(&output.stdout)
            );
            let report = parse_report(&output);
            assert_eq!(report["port_gate"]["passed"], true);
            assert_eq!(report["port_gate"]["evidence_missing"], true);
            assert_eq!(report["port_gate"]["skip_evidence"], true);
            let warnings = report["warnings"].as_array().expect("warnings");
            assert!(
                warnings.iter().any(|warning| warning
                    .as_str()
                    .unwrap_or("")
                    .contains("--skip-evidence set")
                    && warning
                        .as_str()
                        .unwrap_or("")
                        .contains("evidence.json missing")),
                "{} {missing_side}: {report}",
                mode.label()
            );
            assert_eq!(find_grade(&report, "EVIDENCE-MISSING").len(), 1);
        }
    }
}

#[test]
fn port_fingerprint_skew_fails_naming_changed_fields_and_accepts_exact_pair() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.fingerprint_b_version = Some(2);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["from_fingerprint"], 1);
        assert_eq!(report["port_gate"]["to_fingerprint"], 2);
        let skew = find_grade(&report, "FINGERPRINT-SKEW");
        assert_eq!(skew.len(), 1, "{}: {report}", mode.label());
        let detail = skew[0]["detail"].as_str().expect("skew detail");
        assert!(detail.contains("operation.deprecated"), "{detail}");
        assert!(
            !detail.contains("schema.readOnly"),
            "schema.readOnly is already retained in v1: {detail}"
        );
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| warning
                    .as_str()
                    .unwrap_or("")
                    .contains("operation.deprecated")),
            "{}: {report}",
            mode.label()
        );
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| {
                    let warning = warning.as_str().unwrap_or("");
                    warning.contains("fingerprint sidecar") && warning.contains("trusted as-is")
                }),
            "{}: sidecar warning missing: {report}",
            mode.label()
        );

        // Wrong version pair stays scoped and does not suppress skew.
        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:3"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");

        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        assert!(
            output.status.success(),
            "{}: exit {:?}, report: {}",
            mode.label(),
            output.status.code(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["accepted_skew"], "1:2");
        assert!(
            report["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(
                    |warning| warning.as_str().unwrap_or("").contains("best-effort")
                        && warning
                            .as_str()
                            .unwrap_or("")
                            .contains("operation.deprecated")
                ),
            "{}: {report}",
            mode.label()
        );

        let human = run_scenario(mode, &scenario, &[], false);
        assert_eq!(human.status.code(), Some(PORT_EXIT_SKEW));
        let markdown = String::from_utf8_lossy(&human.stdout);
        assert!(markdown.contains("FINGERPRINT-SKEW"), "{markdown}");
        assert!(markdown.contains("operation.deprecated"), "{markdown}");
    }
}

#[test]
fn port_accepted_skew_is_best_effort_and_still_fails_drift() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.fingerprint_b_version = Some(2);
        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(report["port_gate"]["fingerprint_skew"], true);
        assert_eq!(report["port_gate"]["accepted_skew"], "1:2");
        assert!(!find_grade(&report, "PORT-DRIFT").is_empty());
    }
}

#[test]
fn port_failure_priority_is_skew_then_evidence_then_drift() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_b["components"]["schemas"]["User"]["properties"]["id"]["type"] =
            json!("integer");
        scenario.evidence_b = None;
        scenario.fingerprint_b_version = Some(2);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_SKEW, "fingerprint_skew");

        let output = run_scenario(mode, &scenario, &["--accept-fingerprint-skew", "1:2"], true);
        let report = parse_report(&output);
        assert_gate_failure(
            &output,
            &report,
            PORT_EXIT_EVIDENCE_MISSING,
            "missing_evidence",
        );

        let output = run_scenario(
            mode,
            &scenario,
            &["--accept-fingerprint-skew", "1:2", "--skip-evidence"],
            true,
        );
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
    }
}

#[test]
fn port_flags_require_port_profile_and_standard_output_is_unchanged() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    write_side(&a, &base_spec(), Some(&evidence(5, 6)), None);
    write_side(&b, &base_spec(), Some(&evidence(5, 6)), None);
    let spec_a = a.join("openapi.yaml");
    let spec_b = b.join("openapi.yaml");

    let default_json = Command::new(BIN)
        .args([
            "changes",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .output()
        .expect("default");
    let explicit_json = Command::new(BIN)
        .args([
            "changes",
            "--profile",
            "standard",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .output()
        .expect("explicit standard");
    assert!(default_json.status.success());
    assert!(explicit_json.status.success());
    assert_eq!(default_json.stdout, explicit_json.stdout);
    let report = parse_report(&default_json);
    assert!(report.get("profile").is_none(), "{report}");
    assert!(report.get("port_gate").is_none(), "{report}");
    assert_eq!(report["mode"], "plain");

    let default_human = Command::new(BIN)
        .args([
            "changes",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
        ])
        .output()
        .expect("default human");
    let explicit_human = Command::new(BIN)
        .args([
            "changes",
            "--profile",
            "standard",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
        ])
        .output()
        .expect("explicit standard human");
    assert!(default_human.status.success());
    assert_eq!(default_human.stdout, explicit_human.stdout);

    let bad = Command::new(BIN)
        .args([
            "changes",
            "--allow-added",
            "--spec-a",
            spec_a.to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
        ])
        .output()
        .expect("bad flags");
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("--profile port"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
}

fn self_referential_spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": { "title": "T", "version": "1" },
        "paths": { "/nodes": { "get": {
            "operationId": "listNodes",
            "responses": { "200": { "description": "ok", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/Node" }
            } } } }
        } } },
        "components": { "schemas": {
            "Node": {
                "type": "object",
                "required": ["children"],
                "properties": {
                    "children": { "type": "array", "items": { "$ref": "#/components/schemas/Node" } }
                }
            }
        } }
    })
}

#[test]
fn port_self_referential_rename_passes_with_both_allow_flags() {
    for mode in modes() {
        let mut scenario = Scenario::identical();
        scenario.spec_a = self_referential_spec();
        scenario.spec_b = self_referential_spec();
        let schema = scenario.spec_b["components"]["schemas"]["Node"].clone();
        scenario.spec_b["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("Node");
        scenario.spec_b["components"]["schemas"]["TreeNode"] = schema;
        replace_ref(&mut scenario.spec_b, "Node", "TreeNode");
        let mut evidence_a = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1nodes": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1nodes/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/Node": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}}
            }
        });
        let mut evidence_b = evidence_a.clone();
        let node = evidence_b["elements"]
            .as_object_mut()
            .unwrap()
            .remove("/components/schemas/Node")
            .unwrap();
        evidence_b["elements"]
            .as_object_mut()
            .unwrap()
            .insert("/components/schemas/TreeNode".to_owned(), node);
        evidence_a["format_version"] = json!("1.0");
        scenario.evidence_a = Some(evidence_a);
        scenario.evidence_b = Some(evidence_b);

        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert_eq!(find_grade(&report, "PORT-MISSING").len(), 1);
        assert_eq!(find_grade(&report, "PORT-ADDED").len(), 1);
        assert!(find_grade(&report, "PORT-DRIFT").is_empty(), "{report}");
        assert_eq!(
            find_grade(&report, "PORT-MISSING")[0]["likely_rename"]["to"],
            "TreeNode"
        );

        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
        let report = parse_report(&output);
        assert_eq!(report["port_gate"]["passed"], true);
        assert_eq!(report["port_gate"]["added"], 1);
        assert_eq!(report["port_gate"]["missing"], 1);
    }
}

#[test]
fn port_cascade_rename_passes_with_both_allow_flags() {
    for mode in modes() {
        let old = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/a": { "get": {
                "operationId": "getA",
                "responses": { "200": { "description": "ok", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/A" }
                } } } }
            } } },
            "components": { "schemas": {
                "A": {
                    "type": "object",
                    "required": ["b"],
                    "properties": { "b": { "$ref": "#/components/schemas/B" } }
                },
                "B": {
                    "type": "object",
                    "properties": { "value": { "type": "string" } }
                }
            } }
        });
        let mut new = old.clone();
        let old_a = old["components"]["schemas"]["A"].clone();
        let old_b = old["components"]["schemas"]["B"].clone();
        new["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .remove("A");
        let mut new_b = old_a;
        replace_ref(&mut new_b, "B", "C");
        new["components"]["schemas"]["B"] = new_b;
        new["components"]["schemas"]["C"] = old_b;
        replace_ref(&mut new, "A", "B");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1a": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1a/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/A": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}},
                "/components/schemas/B": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 4, "end_line": 4}}
            }
        });
        let scenario = Scenario {
            spec_a: old,
            spec_b: new,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert!(find_grade(&report, "PORT-DRIFT").is_empty(), "{report}");
        assert_eq!(
            find_grade(&report, "PORT-MISSING")[0]["likely_rename"]["to"],
            "B"
        );
        assert_eq!(
            find_grade(&report, "PORT-ADDED")[0]["likely_rename"]["from"],
            "B"
        );
        let output = run_scenario(mode, &scenario, &["--allow-added", "--allow-missing"], true);
        assert!(
            output.status.success(),
            "{}: {}",
            mode.label(),
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[test]
fn port_changed_same_name_with_added_old_shape_is_drift_without_rename_hint() {
    for mode in modes() {
        let old = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/a": { "get": {
                "operationId": "getA",
                "responses": { "200": { "description": "ok", "content": { "application/json": {
                    "schema": { "$ref": "#/components/schemas/A" }
                } } } }
            } } },
            "components": { "schemas": {
                "A": { "type": "string" }
            } }
        });
        let mut new = old.clone();
        new["components"]["schemas"]["A"] = json!({ "type": "integer" });
        new["components"]["schemas"]["B"] = json!({ "type": "string" });
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1a": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1a/responses/200": {"evidence": "cited", "citation": {"file": "src/main.rs", "start_line": 2, "end_line": 2}},
                "/components/schemas/A": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 3, "end_line": 3}},
                "/components/schemas/B": {"evidence": "static", "citation": {"file": "src/main.rs", "start_line": 4, "end_line": 4}}
            }
        });
        let scenario = Scenario {
            spec_a: old,
            spec_b: new,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &["--allow-added"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        assert!(
            find_grade(&report, "PORT-DRIFT").iter().any(|change| {
                change["kind"] == "schema_type_changed"
                    && change["pointer"] == "/components/schemas/A/type"
            }),
            "{}: {report}",
            mode.label()
        );
        assert!(
            report["changes"]
                .as_array()
                .expect("changes")
                .iter()
                .all(|change| change.get("likely_rename").is_none()),
            "{}: unvacated name must not carry a rename hint: {report}",
            mode.label()
        );
    }
}

#[test]
fn port_pure_schema_permutations_fail_without_flags() {
    let old = json!({
        "openapi": "3.1.0",
        "info": { "title": "T", "version": "1" },
        "paths": { "/a": { "get": {
            "operationId": "getA",
            "responses": { "200": { "description": "ok", "content": { "application/json": {
                "schema": { "$ref": "#/components/schemas/A" }
            } } } }
        } } },
        "components": { "schemas": {
            "A": { "type": "string" },
            "B": { "type": "integer" }
        } }
    });
    let mut swap = old.clone();
    swap["components"]["schemas"]["A"] = json!({ "type": "integer" });
    swap["components"]["schemas"]["B"] = json!({ "type": "string" });
    replace_ref(&mut swap, "A", "B");

    let mut cycle_old = old.clone();
    cycle_old["components"]["schemas"]["C"] = json!({ "type": "boolean" });
    let mut cycle = swap.clone();
    cycle["components"]["schemas"]["B"] = json!({ "type": "boolean" });
    cycle["components"]["schemas"]["C"] = json!({ "type": "string" });
    replace_ref(&mut cycle, "B", "C");

    let mut swap_with_anchor_old = old.clone();
    swap_with_anchor_old["components"]["schemas"]["Old"] = json!({ "type": "boolean" });
    let mut swap_with_anchor = swap.clone();
    swap_with_anchor["components"]["schemas"]["New"] = json!({ "type": "boolean" });

    let evidence = json!({ "format_version": "1.0", "elements": {} });
    for (label, spec_a, spec_b) in [
        ("swap", old, swap),
        ("three-cycle", cycle_old, cycle),
        (
            "swap-with-unrelated-anchor",
            swap_with_anchor_old,
            swap_with_anchor,
        ),
    ] {
        for mode in modes() {
            let scenario = Scenario {
                spec_a: spec_a.clone(),
                spec_b: spec_b.clone(),
                evidence_a: Some(evidence.clone()),
                evidence_b: Some(evidence.clone()),
                fingerprint_b_version: None,
            };
            let output = run_scenario(mode, &scenario, &[], true);
            let report = parse_report(&output);
            assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
            let drift = find_grade(&report, "PORT-DRIFT");
            for kind in ["schema_type_changed", "schema_ref_changed"] {
                assert!(
                    drift.iter().any(|change| change["kind"] == kind),
                    "{} {label}: missing {kind}: {report}",
                    mode.label()
                );
            }
        }
    }
}

#[test]
fn port_one_of_change_joins_property_evidence() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": {},
            "components": { "schemas": {
                "Choice": {
                    "type": "object",
                    "properties": {
                        "value": {
                            "oneOf": [{"type": "string"}, {"type": "number"}]
                        }
                    }
                }
            } }
        });
        let mut changed = spec.clone();
        changed["components"]["schemas"]["Choice"]["properties"]["value"]["oneOf"] =
            json!([{"type": "string"}, {"type": "boolean"}]);
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/components/schemas/Choice": {"evidence": "static", "citation": {"file": "src/choice.rs", "start_line": 1, "end_line": 1}},
                "/components/schemas/Choice/properties/value": {"evidence": "cited", "citation": {"file": "src/choice.rs", "start_line": 5, "end_line": 5}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_one_of_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        assert_eq!(
            drift["pointer"],
            "/components/schemas/Choice/properties/value/oneOf"
        );
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/components/schemas/Choice/properties/value",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(
                drift[side]["citation"]["file"],
                "src/choice.rs",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["start_line"], 5);
        }
    }
}

#[test]
fn port_path_item_parameters_join_path_item_evidence_pointers() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": {
                "parameters": [
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "string" } },
                    { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                ],
                "get": {
                    "operationId": "getItem",
                    "responses": { "200": { "description": "ok" } }
                }
            } }
        });
        let mut changed = spec.clone();
        changed["paths"]["/items"]["parameters"][1]["schema"]["type"] = json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1items/responses/200": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 2, "end_line": 2}},
                "/paths/~1items/parameters/0": {"evidence": "cited", "citation": {"file": "src/limit.rs", "start_line": 10, "end_line": 10}},
                "/paths/~1items/parameters/1": {"evidence": "cited", "citation": {"file": "src/id.rs", "start_line": 20, "end_line": 20}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        // Raw path-item order is [limit, id], while the fingerprint sorts
        // (in, name) with path `id` first; the public pointer and evidence
        // both use the raw path-item pointer for `id`.
        assert_eq!(drift["pointer"], "/paths/~1items/parameters/1/type");
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/paths/~1items/parameters/1",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["file"], "src/id.rs");
            assert_eq!(drift[side]["citation"]["start_line"], 20);
        }
    }
}

#[test]
fn port_referenced_path_item_parameters_join_target_evidence_pointers() {
    // An empty `parameters:` beside the reference is not the one that counts.
    for (mode, empty) in modes()
        .into_iter()
        .flat_map(|mode| [(mode, false), (mode, true)])
    {
        let mut spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": { "$ref": "#/components/pathItems/Item" } },
            "components": { "pathItems": { "Item": {
                "parameters": [
                    { "name": "limit", "in": "query", "required": false, "schema": { "type": "string" } }
                ],
                "get": {
                    "operationId": "getItem",
                    "responses": { "200": { "description": "ok" } }
                }
            } } }
        });
        if empty {
            spec["paths"]["/items"]["parameters"] = Value::Null;
        }
        let mut changed = spec.clone();
        changed["components"]["pathItems"]["Item"]["parameters"][0]["schema"]["type"] =
            json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 1, "end_line": 1}},
                "/paths/GET ~1items/responses/200": {"evidence": "cited", "citation": {"file": "src/items.rs", "start_line": 2, "end_line": 2}},
                "/components/pathItems/Item/parameters/0": {"evidence": "cited", "citation": {"file": "src/limit.rs", "start_line": 10, "end_line": 10}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        // The evidence format has no pointers under /components/pathItems, so
        // the gate refuses this sidecar (issue #186). The join still finds it.
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(
            &output,
            &report,
            PORT_EXIT_EVIDENCE_MISSING,
            "missing_evidence",
        );
        let output = run_scenario(mode, &scenario, &["--skip-evidence"], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        assert_eq!(
            drift["pointer"],
            "/components/pathItems/Item/parameters/0/type"
        );
        for side in ["evidence_before", "evidence_after"] {
            assert_eq!(
                drift[side]["pointer"],
                "/components/pathItems/Item/parameters/0",
                "{}: {report}",
                mode.label()
            );
            assert_eq!(drift[side]["citation"]["file"], "src/limit.rs");
        }
    }
}

#[test]
fn port_reordered_parameters_join_correct_raw_evidence_pointers() {
    for mode in modes() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": { "title": "T", "version": "1" },
            "paths": { "/items": { "get": {
                "operationId": "listItems",
                "parameters": [
                    { "name": "verbose", "in": "query", "required": true, "schema": { "type": "boolean" } },
                    { "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }
                ],
                "responses": { "200": { "description": "ok" } }
            } } }
        });
        let mut changed = spec.clone();
        changed["paths"]["/items"]["get"]["parameters"][1]["schema"]["type"] = json!("integer");
        let evidence = json!({
            "format_version": "1.0",
            "elements": {
                "/paths/GET ~1items/parameters/0": {"evidence": "cited", "citation": {"file": "src/verbose.rs", "start_line": 10, "end_line": 10}},
                "/paths/GET ~1items/parameters/1": {"evidence": "cited", "citation": {"file": "src/id.rs", "start_line": 20, "end_line": 20}}
            }
        });
        let scenario = Scenario {
            spec_a: spec,
            spec_b: changed,
            evidence_a: Some(evidence.clone()),
            evidence_b: Some(evidence),
            fingerprint_b_version: None,
        };
        let output = run_scenario(mode, &scenario, &[], true);
        let report = parse_report(&output);
        assert_gate_failure(&output, &report, PORT_EXIT_DRIFT, "structural_drift");
        let drift = find_grade(&report, "PORT-DRIFT")
            .into_iter()
            .find(|change| change["kind"] == "schema_type_changed")
            .unwrap_or_else(|| panic!("{}: {report}", mode.label()));
        // `id` is raw parameter 1 in the contract; the pointer must resolve
        // against OpenAPI rather than the fingerprint's sorted index 0.
        assert_eq!(drift["pointer"], "/paths/GET ~1items/parameters/1/type");
        assert_eq!(
            drift["evidence_before"]["citation"]["file"],
            "src/id.rs",
            "{}: verbose evidence misattributed: {report}",
            mode.label()
        );
        assert_eq!(drift["evidence_before"]["citation"]["start_line"], 20);
        assert_eq!(drift["evidence_after"]["citation"]["file"], "src/id.rs");
        assert_eq!(drift["evidence_after"]["citation"]["start_line"], 20);
    }
}
