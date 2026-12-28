//! End-to-end tests for issue #139: `nasca changes --profile port` strict
//! port conformance gate in both git and plain-files modes.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use nasca::fingerprint::fingerprint;
use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{BIN, git, git_available, git_ceiling, hermetic_git};

pub(super) const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Plain,
    Git,
}

impl Mode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Git => "git",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Scenario {
    pub(super) spec_a: Value,
    pub(super) spec_b: Value,
    pub(super) evidence_a: Option<Value>,
    pub(super) evidence_b: Option<Value>,
    pub(super) fingerprint_b_version: Option<u32>,
}

impl Scenario {
    pub(super) fn identical() -> Self {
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

pub(super) fn base_spec() -> Value {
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

pub(super) fn evidence(id_line: u32, email_line: u32) -> Value {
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

pub(super) fn prose_edit(spec: &mut Value) {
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

pub(super) fn replace_ref(value: &mut Value, old: &str, new: &str) {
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

pub(super) fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

/// Give every contract element an evidence entry, so that a scenario about
/// drift or skew is not also a missing-evidence failure (issue #186).
pub(super) fn complete_evidence(spec: &Value, evidence: &Value) -> Value {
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

pub(super) fn write_side(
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

pub(super) fn run_scenario(
    mode: Mode,
    scenario: &Scenario,
    flags: &[&str],
    json_output: bool,
) -> Output {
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

pub(super) fn parse_report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): stdout: {} stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

pub(super) fn modes() -> Vec<Mode> {
    let mut modes = vec![Mode::Plain];
    if git_available() {
        modes.push(Mode::Git);
    } else {
        eprintln!("skipping git mode: git is not available");
    }
    modes
}

pub(super) fn assert_gate_failure(output: &Output, report: &Value, code: i32, class: &str) {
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

pub(super) fn find_grade<'a>(report: &'a Value, grade: &str) -> Vec<&'a Value> {
    report["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .filter(|change| change["grade"] == grade)
        .collect()
}
