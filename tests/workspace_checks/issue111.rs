//! SARIF 2.1.0 export (issue #111).
//!
//! Drives the real CLI over the bundled demo workspace and validates every
//! emitted document against the vendored official SARIF 2.1.0 JSON Schema with
//! the `jsonschema` dev-dependency. Also covers determinism, locations,
//! fingerprints, rule indices, stdout/file modes, policy and stale exports,
//! and unchanged error semantics for an invalid workspace.

use crate::harness::BIN;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::FragmentEvidence;
use nasca::io::store::{Store, TaskStatus};
use serde_json::Value;
use tempfile::TempDir;

const SARIF_SCHEMA: &str = include_str!("../fixtures/sarif/sarif-schema-2.1.0.json");

/// Kept demo workspace, removed on drop.
struct DemoWorkspace {
    path: PathBuf,
}

impl DemoWorkspace {
    fn create() -> Self {
        let output = Command::new(BIN)
            .args(["demo", "--keep", "--json"])
            .output()
            .expect("run nasca demo");
        assert!(
            output.status.success(),
            "demo failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout).expect("demo JSON");
        let path = PathBuf::from(
            report["workspace"]
                .as_str()
                .expect("demo --keep reports its workspace"),
        );
        Self { path }
    }

    fn repo(&self) -> PathBuf {
        self.path.join("repo")
    }
}

impl Drop for DemoWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn nasca(repo: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .arg("--repo")
        .arg(repo)
        .args(args)
        .output()
        .expect("run nasca")
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn read_sarif(path: &Path) -> Value {
    let text = fs::read_to_string(path).expect("read SARIF");
    serde_json::from_str(&text).expect("SARIF is JSON")
}

/// Validate a SARIF document against the official 2.1.0 schema.
fn assert_valid_sarif(document: &Value) {
    let schema: Value = serde_json::from_str(SARIF_SCHEMA).expect("vendored SARIF schema is JSON");
    let validator = jsonschema::validator_for(&schema).expect("compile SARIF schema");
    let errors: Vec<String> = validator
        .iter_errors(document)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "SARIF schema validation failed:\n{errors:#?}\n{}",
        serde_json::to_string_pretty(document).unwrap_or_default()
    );
}

/// Structural invariants beyond the schema: rule indices, locations,
/// fingerprints, and rule metadata.
fn assert_sarif_invariants(document: &Value) {
    assert_eq!(document["version"], "2.1.0");
    assert!(
        document["$schema"]
            .as_str()
            .unwrap_or("")
            .starts_with("https://")
    );
    let runs = document["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    let driver = &run["tool"]["driver"];
    assert_eq!(driver["name"], "nasca");
    assert_eq!(driver["informationUri"], "https://vimanam.dev/nasca");
    assert_eq!(driver["version"], env!("CARGO_PKG_VERSION"));

    let rules = driver["rules"].as_array().expect("rules");
    let mut rule_ids = Vec::new();
    for rule in rules {
        let id = rule["id"].as_str().expect("rule id");
        assert!(id.starts_with("nasca/"), "rule id {id}");
        assert!(!rule["name"].as_str().unwrap_or("").is_empty());
        assert!(
            !rule["shortDescription"]["text"]
                .as_str()
                .unwrap_or("")
                .is_empty()
        );
        assert!(
            !rule["fullDescription"]["text"]
                .as_str()
                .unwrap_or("")
                .is_empty()
        );
        assert!(
            matches!(
                rule["defaultConfiguration"]["level"].as_str(),
                Some("error" | "warning" | "note")
            ),
            "rule level: {rule}"
        );
        assert!(
            rule["helpUri"]
                .as_str()
                .unwrap_or("")
                .starts_with("https://vimanam.dev/nasca/"),
            "helpUri: {rule}"
        );
        rule_ids.push(id.to_owned());
    }
    let mut sorted_rule_ids = rule_ids.clone();
    sorted_rule_ids.sort();
    assert_eq!(rule_ids, sorted_rule_ids, "rules are sorted by id");

    let results = run["results"].as_array().expect("results");
    let mut fingerprints = BTreeSet::new();
    for result in results {
        let rule_id = result["ruleId"].as_str().expect("ruleId");
        let index = result["ruleIndex"].as_u64().expect("ruleIndex") as usize;
        assert_eq!(rules[index]["id"], rule_id, "ruleIndex matches ruleId");
        assert!(
            matches!(result["level"].as_str(), Some("error" | "warning" | "note")),
            "result level: {result}"
        );
        assert!(
            !result["message"]["text"].as_str().unwrap_or("").is_empty(),
            "result message"
        );
        let fingerprint = result["partialFingerprints"]["nascaFinding/v1"]
            .as_str()
            .expect("fingerprint");
        assert_eq!(fingerprint.len(), 64);
        assert!(
            fingerprint.chars().all(|ch| ch.is_ascii_hexdigit()),
            "fingerprint is hex"
        );
        assert!(
            fingerprints.insert(fingerprint.to_owned()),
            "unique fingerprint"
        );

        for location in result["locations"].as_array().into_iter().flatten() {
            let physical = &location["physicalLocation"];
            let artifact = &physical["artifactLocation"];
            let uri = artifact["uri"].as_str().expect("uri");
            assert!(!uri.starts_with('/'), "uri is repo-relative: {uri}");
            assert!(!uri.split('/').any(|segment| segment == ".."), "uri: {uri}");
            assert_eq!(artifact["uriBaseId"], "%SRCROOT%");
            let start = physical["region"]["startLine"].as_u64().expect("startLine");
            let end = physical["region"]["endLine"].as_u64().expect("endLine");
            assert!(start >= 1, "startLine is 1-based");
            assert!(end >= start, "endLine >= startLine");
        }
    }
    assert_eq!(
        fingerprints.len(),
        results.len(),
        "the builder deduplicates identical fingerprints"
    );
}

/// Every exported drop must still be unresolved: its task is not done and its
/// pointer is not kept again. (Retirement audit rows are skipped separately by
/// the exporter and never reach the `drops` table export.)
fn assert_no_resolved_findings(repo: &Path, document: &Value) {
    let store = Store::open_workspace(repo).expect("open workspace");
    let done: BTreeSet<String> = store
        .list_tasks(None, None)
        .expect("tasks")
        .into_iter()
        .filter(|task| task.status == TaskStatus::Done)
        .map(|task| task.id)
        .collect();
    let mut kept: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in store.list_verified_fragments().expect("fragments") {
        let Ok(evidence) = serde_json::from_str::<FragmentEvidence>(&row.evidence_json) else {
            continue;
        };
        kept.entry(row.task_id)
            .or_default()
            .extend(evidence.kept.into_iter().map(|kept| kept.pointer));
    }
    for result in document["runs"][0]["results"].as_array().expect("results") {
        let rule = result["ruleId"].as_str().unwrap_or("");
        if !rule.starts_with("nasca/drop/") {
            continue;
        }
        let task = result["properties"]["taskId"].as_str().unwrap_or("");
        let pointer = result["properties"]["pointer"].as_str().unwrap_or("");
        assert!(
            !done.contains(task),
            "a drop on a done task was exported: {result}"
        );
        assert!(
            !kept
                .get(task)
                .is_some_and(|pointers| pointers.contains(pointer)),
            "a drop whose pointer is kept again was exported: {result}"
        );
        assert_ne!(
            result["properties"]["verdict"], "removed_since",
            "retirement audit rows are not active findings"
        );
    }
}

#[test]
fn report_sarif_file_is_valid_deterministic_and_keeps_json_report() {
    let demo = DemoWorkspace::create();
    let repo = demo.repo();
    let output = nasca(&repo, &["report", "--sarif", "report.sarif", "--json"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        stderr_text(&output)
    );
    // A SARIF file does not take over stdout: --json still prints the Report.
    let report: Value = serde_json::from_str(&stdout_text(&output)).expect("Report JSON");
    assert!(report["route_coverage"]["total"].is_number());

    let first = read_sarif(&repo.join("report.sarif"));
    assert_valid_sarif(&first);
    assert_sarif_invariants(&first);
    assert!(
        !first["runs"][0]["results"]
            .as_array()
            .expect("results")
            .is_empty(),
        "the demo workspace has findings"
    );
    let drop_rules: Vec<&str> = first["runs"][0]["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter_map(|result| result["ruleId"].as_str())
        .filter(|rule| rule.starts_with("nasca/drop/"))
        .collect();
    assert!(
        drop_rules.is_empty(),
        "the demo's drops were resolved (done tasks / kept pointers), so none is exported: {drop_rules:?}"
    );
    assert_no_resolved_findings(&repo, &first);

    // Second run: byte-identical output (no timestamps, sorted results/rules).
    let second = nasca(&repo, &["report", "--sarif", "report-2.sarif"]);
    assert_eq!(second.status.code(), Some(0));
    assert_eq!(
        fs::read(repo.join("report.sarif")).expect("first SARIF"),
        fs::read(repo.join("report-2.sarif")).expect("second SARIF"),
        "SARIF export is deterministic"
    );
}

#[test]
fn report_sarif_stdout_and_json_conflict() {
    let demo = DemoWorkspace::create();
    let repo = demo.repo();

    let output = nasca(&repo, &["report", "--sarif"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let document: Value = serde_json::from_str(&stdout_text(&output)).expect("SARIF on stdout");
    assert_valid_sarif(&document);

    let conflicting = nasca(&repo, &["report", "--sarif", "-", "--json"]);
    assert_eq!(conflicting.status.code(), Some(1));
    let error: Value = serde_json::from_str(&stderr_text(&conflicting)).expect("error JSON");
    assert_eq!(error["error"]["code"], "invalid_arguments");
    assert!(stdout_text(&conflicting).is_empty());

    // The flag combination is rejected before any command runs, for all four
    // SARIF commands (the repo path does not even exist).
    let absent = repo.join("does-not-exist");
    for args in [
        vec!["report", "--sarif", "-", "--json"],
        vec!["verify", "--sarif", "-", "--json"],
        vec!["check", "--sarif", "-", "--json"],
        vec!["policy", "check", "--sarif", "-", "--json"],
    ] {
        let output = nasca(&absent, &args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let error: Value = serde_json::from_str(&stderr_text(&output)).expect("error JSON");
        assert_eq!(error["error"]["code"], "invalid_arguments", "{args:?}");
    }
}

#[test]
fn policy_check_sarif_exports_violations_and_keeps_exit_code() {
    let demo = DemoWorkspace::create();
    let repo = demo.repo();
    fs::write(repo.join("nasca.toml"), "[policy]\nmax_drop_rate_bps = 0\n").expect("policy");

    let output = nasca(&repo, &["policy", "check", "--sarif", "policy.sarif"]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "policy violations still fail the command"
    );
    let document = read_sarif(&repo.join("policy.sarif"));
    assert_valid_sarif(&document);
    assert_sarif_invariants(&document);
    let rules: Vec<&str> = document["runs"][0]["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter_map(|result| result["ruleId"].as_str())
        .collect();
    assert!(
        rules.iter().any(|rule| rule.starts_with("nasca/policy/")),
        "policy rules: {rules:?}"
    );

    // `report --sarif` evaluates the effective policy too (read-only).
    let report = nasca(&repo, &["report", "--sarif", "report.sarif"]);
    assert_eq!(report.status.code(), Some(0), "report never gates");
    let document = read_sarif(&repo.join("report.sarif"));
    assert_valid_sarif(&document);
    assert!(
        document["runs"][0]["results"]
            .as_array()
            .expect("results")
            .iter()
            .any(|result| result["ruleId"]
                .as_str()
                .is_some_and(|rule| rule.starts_with("nasca/policy/"))),
        "report SARIF carries policy violations"
    );
}

#[test]
fn verify_sarif_exports_stale_citations_with_locations() {
    let demo = DemoWorkspace::create();
    let repo = demo.repo();
    let models = repo.join("src/models.rs");
    let source = fs::read_to_string(&models).expect("models source");
    fs::write(&models, source.replace("pub name: String", "pub name: u32")).expect("edit source");

    let output = nasca(&repo, &["verify", "--sarif", "verify.sarif"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let document = read_sarif(&repo.join("verify.sarif"));
    assert_valid_sarif(&document);
    assert_sarif_invariants(&document);
    let stale: Vec<&Value> = document["runs"][0]["results"]
        .as_array()
        .expect("results")
        .iter()
        .filter(|result| {
            result["ruleId"]
                .as_str()
                .is_some_and(|rule| rule.starts_with("nasca/stale/"))
        })
        .collect();
    assert!(!stale.is_empty(), "stale citations are exported");
    assert!(
        stale.iter().any(|result| !result["locations"]
            .as_array()
            .map(Vec::is_empty)
            .unwrap_or(true)),
        "stale citations carry their recorded citation"
    );
}

#[test]
fn check_sarif_is_valid_when_vimanam_is_unavailable() {
    let demo = DemoWorkspace::create();
    let repo = demo.repo();
    let output = nasca(&repo, &["check", "--sarif", "check.sarif"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let document = read_sarif(&repo.join("check.sarif"));
    assert_valid_sarif(&document);
    assert_sarif_invariants(&document);
}

#[test]
fn empty_workspace_sarif_has_no_results_and_validates() {
    let dir = TempDir::new().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).expect("repo dir");
    let output = nasca(&repo, &["report", "--sarif", "empty.sarif"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr_text(&output));
    let document = read_sarif(&repo.join("empty.sarif"));
    assert_valid_sarif(&document);
    assert_sarif_invariants(&document);
    assert_eq!(
        document["runs"][0]["tool"]["driver"]["rules"],
        serde_json::json!([])
    );
    assert_eq!(document["runs"][0]["results"], serde_json::json!([]));
}

#[test]
fn invalid_workspace_error_is_unchanged_by_sarif() {
    let dir = TempDir::new().expect("tempdir");
    let not_a_repo = dir.path().join("not-a-repo");
    fs::write(&not_a_repo, "file, not a directory").expect("file");

    let plain = nasca(&not_a_repo, &["report"]);
    let sarif = nasca(&not_a_repo, &["report", "--sarif", "-"]);
    assert_eq!(plain.status.code(), sarif.status.code());
    assert_eq!(stderr_text(&plain), stderr_text(&sarif));
    assert!(stderr_text(&plain).contains("store error"));
}
