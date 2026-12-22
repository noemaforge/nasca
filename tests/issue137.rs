//! End-to-end tests for issue #137: `nasca changes` plain-files comparison
//! mode (`--spec-a`/`--spec-b`) across arbitrary paths with no git repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::io::sha256::sha256_hex;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

const BASE_SPEC: &str = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users/{id}:
    get:
      operationId: getUser
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
  /widgets:
    get:
      operationId: listWidgets
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Widget"
components:
  schemas:
    User:
      type: object
      required: [id, email]
      properties:
        id:
          type: string
        email:
          type: string
    Widget:
      type: object
      required: [id]
      properties:
        id:
          type: string
"##;

const NEW_SPEC: &str = r##"openapi: "3.1.0"
info:
  title: Users API
  version: "1.0.0"
paths:
  /users/{id}:
    get:
      operationId: getUser
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
  /widgets:
    get:
      operationId: listWidgets
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/Gadget"
components:
  schemas:
    User:
      type: object
      required: [id]
      properties:
        id:
          type: integer
    Gadget:
      type: object
      required: [id]
      properties:
        id:
          type: string
"##;

fn base_evidence() -> Value {
    json!({
        "format_version": "1.0",
        "elements": {
            "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
            "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 5, "end_line": 5}},
            "/components/schemas/User/properties/email": {"evidence": "observed:12", "citation": {"file": "src/users.rs", "start_line": 6, "end_line": 6}},
            "/components/schemas/Widget": {"evidence": "static", "citation": {"file": "src/widgets.rs", "start_line": 4, "end_line": 4}}
        }
    })
}

fn new_evidence() -> Value {
    json!({
        "format_version": "1.0",
        "elements": {
            "/components/schemas/User": {"evidence": "static", "citation": {"file": "src/users.rs", "start_line": 4, "end_line": 4}},
            "/components/schemas/User/properties/id": {"evidence": "cited", "citation": {"file": "src/users.rs", "start_line": 7, "end_line": 7}},
            "/components/schemas/Gadget": {"evidence": "static", "citation": {"file": "src/widgets.rs", "start_line": 4, "end_line": 4}}
        }
    })
}

fn write_pair(dir: &Path, spec: &str, evidence: &Value) -> (PathBuf, PathBuf) {
    fs::create_dir_all(dir).expect("dir");
    let spec_path = dir.join("openapi.yaml");
    let evidence_path = dir.join("evidence.json");
    fs::write(&spec_path, spec).expect("spec");
    fs::write(
        &evidence_path,
        serde_json::to_vec_pretty(evidence).expect("evidence json"),
    )
    .expect("evidence");
    (spec_path, evidence_path)
}

fn nasca(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
        .output()
        .expect("spawn nasca")
}

fn nasca_json(args: &[&str]) -> Value {
    let output = nasca(args);
    assert!(
        output.status.success(),
        "nasca {args:?} failed: status {:?}, stdout: {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "nasca {args:?} stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf8 path")
}

fn find<'a>(report: &'a Value, kind: &str, pointer: &str) -> &'a Value {
    report["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .find(|change| change["kind"] == kind && change["pointer"] == pointer)
        .unwrap_or_else(|| panic!("missing change {kind} at {pointer}: {report}"))
}

#[test]
fn plain_mode_compares_different_directories_without_git() {
    let dir = tempdir().expect("tempdir");
    let original = dir.path().join("original");
    let port = dir.path().join("port");
    let (spec_a, evidence_a) = write_pair(&original, BASE_SPEC, &base_evidence());
    let (spec_b, evidence_b) = write_pair(&port, NEW_SPEC, &new_evidence());
    assert!(!dir.path().join(".git").exists());

    let report = nasca_json(&[
        "changes",
        "--spec-a",
        path_str(&spec_a),
        "--spec-b",
        path_str(&spec_b),
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);

    assert_eq!(report["mode"], "plain");
    assert!(report.get("profile").is_none(), "{report}");
    assert_eq!(report["sides"]["from"]["source"], "plain");
    assert_eq!(report["sides"]["to"]["source"], "plain");
    assert_eq!(report["sides"]["from"]["spec_path"], path_str(&spec_a));
    assert_eq!(
        report["sides"]["from"]["evidence_path"],
        path_str(&evidence_a)
    );
    assert_eq!(report["sides"]["to"]["spec_path"], path_str(&spec_b));
    assert_eq!(
        report["sides"]["to"]["evidence_path"],
        path_str(&evidence_b)
    );
    assert_eq!(
        report["sides"]["from"]["spec_sha256"],
        sha256_hex(&fs::read(&spec_a).expect("spec a"))
    );
    assert_eq!(
        report["sides"]["from"]["evidence_sha256"],
        sha256_hex(&fs::read(&evidence_a).expect("evidence a"))
    );
    assert_eq!(
        report["sides"]["to"]["spec_sha256"],
        sha256_hex(&fs::read(&spec_b).expect("spec b"))
    );
    assert_eq!(
        report["sides"]["to"]["evidence_sha256"],
        sha256_hex(&fs::read(&evidence_b).expect("evidence b"))
    );
    assert!(
        report
            .get("warnings")
            .and_then(Value::as_array)
            .is_none_or(|warnings| warnings
                .iter()
                .all(|warning| !warning.as_str().unwrap_or("").contains("uncommitted"))),
        "{report}"
    );

    // Removed field with evidence from both directories.
    let removed = find(
        &report,
        "schema_property_removed",
        "/components/schemas/User/properties/email",
    );
    assert_eq!(removed["severity"], "breaking");
    assert_eq!(removed["evidence_before"]["citation"]["start_line"], 6);
    assert!(removed.get("evidence_after").is_none(), "{removed}");

    // Type change joins both sides' evidence.
    let type_changed = find(
        &report,
        "schema_type_changed",
        "/components/schemas/User/properties/id",
    );
    assert_eq!(type_changed["severity"], "breaking");
    assert_eq!(type_changed["evidence_before"]["citation"]["start_line"], 5);
    assert_eq!(type_changed["evidence_after"]["citation"]["start_line"], 7);

    // Schema rename is still paired by the built-in diff.
    let renamed = find(&report, "schema_renamed", "/components/schemas/Gadget");
    assert_eq!(renamed["severity"], "review");
    assert_eq!(renamed["before"], "Widget");
    assert_eq!(renamed["after"], "Gadget");

    // No git workspace or scratch tree was created beside the inputs.
    assert!(!original.join(".scratch").exists());
    assert!(!port.join(".scratch").exists());
    assert!(!dir.path().join(".scratch").exists());
}

#[test]
fn plain_mode_identical_pair_has_no_changes_and_runs_without_git_on_path() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let (spec_a, _) = write_pair(&a, BASE_SPEC, &base_evidence());
    let (spec_b, _) = write_pair(&b, BASE_SPEC, &base_evidence());

    // Empty PATH proves the read-only plain path never spawns git.
    let output = Command::new(BIN)
        .args([
            "changes",
            "--spec-a",
            path_str(&spec_a),
            "--spec-b",
            path_str(&spec_b),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .env("PATH", "")
        .output()
        .expect("spawn nasca");
    assert!(
        output.status.success(),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(report["mode"], "plain");
    assert_eq!(report["changes"], json!([]));
    assert_eq!(report["summary"]["breaking"], 0);

    let human = nasca(&[
        "changes",
        "--spec-a",
        path_str(&spec_a),
        "--spec-b",
        path_str(&spec_b),
        "--vimanam",
        NO_VIMANAM,
    ]);
    assert!(human.status.success());
    let markdown = String::from_utf8_lossy(&human.stdout);
    assert!(markdown.contains("mode: `plain`"), "{markdown}");
    assert!(markdown.contains("No contract changes"), "{markdown}");
    assert!(
        markdown.contains(
            &report["sides"]["from"]["spec_sha256"]
                .as_str()
                .unwrap()
                .to_owned()
        ),
        "{markdown}"
    );
}

#[test]
fn plain_mode_missing_evidence_sidecar_follows_git_behavior() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let (spec_a, _) = write_pair(&a, BASE_SPEC, &base_evidence());
    fs::create_dir_all(&b).expect("b dir");
    let spec_b = b.join("openapi.yaml");
    fs::write(&spec_b, NEW_SPEC).expect("spec b");
    assert!(!b.join("evidence.json").exists());

    let report = nasca_json(&[
        "changes",
        "--spec-a",
        path_str(&spec_a),
        "--spec-b",
        path_str(&spec_b),
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);
    let warnings = report["warnings"].as_array().expect("warnings");
    assert!(
        warnings.iter().any(
            |warning| warning.as_str().unwrap_or("").contains("does not exist")
                && warning
                    .as_str()
                    .unwrap_or("")
                    .contains("no evidence on this side")
        ),
        "{report}"
    );
    assert_eq!(report["sides"]["to"]["evidence_elements"], 0);
    assert!(report["sides"]["to"].get("evidence_sha256").is_none());
    let type_changed = find(
        &report,
        "schema_type_changed",
        "/components/schemas/User/properties/id",
    );
    assert_eq!(type_changed["evidence_before"]["citation"]["start_line"], 5);
    assert!(
        type_changed.get("evidence_after").is_none(),
        "{type_changed}"
    );
}

#[test]
fn plain_mode_explicit_evidence_paths_override_siblings() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let (spec_a, _) = write_pair(&a, BASE_SPEC, &base_evidence());
    let (spec_b, _) = write_pair(&b, NEW_SPEC, &new_evidence());
    let custom_a = dir.path().join("custom-a-evidence.json");
    let custom_b = dir.path().join("custom-b-evidence.json");
    fs::write(
        &custom_a,
        serde_json::to_vec(&base_evidence()).expect("json"),
    )
    .expect("custom a");
    fs::write(
        &custom_b,
        serde_json::to_vec(&new_evidence()).expect("json"),
    )
    .expect("custom b");

    let report = nasca_json(&[
        "changes",
        "--spec-a",
        path_str(&spec_a),
        "--spec-b",
        path_str(&spec_b),
        "--evidence-a",
        path_str(&custom_a),
        "--evidence-b",
        path_str(&custom_b),
        "--vimanam",
        NO_VIMANAM,
        "--json",
    ]);
    assert_eq!(
        report["sides"]["from"]["evidence_path"],
        path_str(&custom_a)
    );
    assert_eq!(report["sides"]["to"]["evidence_path"], path_str(&custom_b));
    let removed = find(
        &report,
        "schema_property_removed",
        "/components/schemas/User/properties/email",
    );
    assert_eq!(removed["evidence_before"]["citation"]["start_line"], 6);
}

#[test]
fn plain_mode_rejects_combined_git_flags_with_exit_2() {
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let (spec_a, _) = write_pair(&a, BASE_SPEC, &base_evidence());
    let (spec_b, _) = write_pair(&b, BASE_SPEC, &base_evidence());

    let cases: Vec<Vec<&str>> = vec![
        vec![
            "changes",
            "--from",
            "HEAD",
            "--spec-a",
            path_str(&spec_a),
            "--spec-b",
            path_str(&spec_b),
        ],
        vec![
            "changes",
            "--to",
            "HEAD",
            "--spec-a",
            path_str(&spec_a),
            "--spec-b",
            path_str(&spec_b),
        ],
        vec![
            "changes",
            "--spec",
            "openapi.yaml",
            "--spec-a",
            path_str(&spec_a),
            "--spec-b",
            path_str(&spec_b),
        ],
        vec!["changes", "--spec-a", path_str(&spec_a)],
        vec!["changes", "--spec-b", path_str(&spec_b)],
    ];
    for args in cases {
        let output = nasca(&args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "args {args:?} should be a clap usage error: stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.trim().is_empty(), "args {args:?} had no error");
    }
}

#[test]
fn plain_mode_real_vimanam_engine_when_configured() {
    let binary = match std::env::var_os("NASCA_TEST_VIMANAM_BIN") {
        Some(value) if !value.to_string_lossy().trim().is_empty() => PathBuf::from(value),
        _ => {
            eprintln!("skipping plain vimanam test: NASCA_TEST_VIMANAM_BIN is not set");
            return;
        }
    };
    let dir = tempdir().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    let (spec_a, _) = write_pair(&a, BASE_SPEC, &base_evidence());
    let (spec_b, _) = write_pair(&b, NEW_SPEC, &new_evidence());
    let report = nasca_json(&[
        "changes",
        "--spec-a",
        path_str(&spec_a),
        "--spec-b",
        path_str(&spec_b),
        "--vimanam",
        binary.to_str().expect("utf8 binary"),
        "--json",
    ]);
    assert_eq!(report["engine"], "vimanam", "{report}");
    assert_eq!(report["mode"], "plain");
    assert!(
        !report["changes"].as_array().expect("changes").is_empty(),
        "{report}"
    );
}
