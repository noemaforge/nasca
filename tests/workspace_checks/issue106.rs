//! End-to-end tests for issue #106: policy thresholds, machine-readable
//! failure reasons, and a baseline for gradual adoption.
//!
//! Pure config/rule/baseline behavior is unit-tested in `src/policy.rs`; this
//! file drives the real CLI: `nasca policy check|show|baseline`,
//! `nasca report --write-baseline`, and `nasca verify --policy`.

use crate::harness::{BIN, nasca_json, repo_str};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::demo::{DemoOptions, run as run_demo};
use serde_json::{Value, json};
use tempfile::tempdir;

const AXUM_CARGO: &str = r#"[package]
name = "fixture"

[dependencies]
axum = "0.8"
serde = { version = "1", features = ["derive"] }
"#;

const AXUM_SOURCE: &str = r#"use axum::{Router, routing::get, Json};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub id: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/runs", get(get_runs))
}

async fn get_runs() -> Json<RunSummary> {
    Json(RunSummary { id: "run".to_owned() })
}
"#;

fn nasca(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().expect("spawn nasca")
}

fn json_output(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn error_output(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn text(value: &Value, field: &str) -> String {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("missing string field {field}: {value}"))
        .to_owned()
}

fn write_policy(repo: &Path, body: &str) {
    fs::write(repo.join("nasca.toml"), body).expect("write policy");
}

/// Create a small axum fixture, initialize the workspace, and discover.
fn init_repo(source: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().to_path_buf();
    fs::write(repo.join("Cargo.toml"), AXUM_CARGO).expect("write cargo");
    fs::create_dir_all(repo.join("src")).expect("mkdir src");
    fs::write(repo.join("src/server.rs"), source).expect("write source");
    nasca_json(&["init", repo_str(&repo), "--json"]);
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);
    (dir, repo)
}

fn find_citation(source: &str, file: &str, needle: &str) -> Value {
    let matches: Vec<(u32, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, line)| (index as u32 + 1, line))
        .collect();
    assert_eq!(matches.len(), 1, "expected one line for {needle:?}");
    let (line, snippet) = matches[0];
    json!({
        "file": file,
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

fn submit_schema(repo: &Path, source: &str) {
    use std::io::Write;
    use std::process::Stdio;

    let batch = nasca_json(&[
        "next",
        "--repo",
        repo_str(repo),
        "--kind",
        "schema",
        "--json",
    ]);
    let claim_id = text(&batch, "claim_id");
    let fragment = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": find_citation(source, "src/server.rs", "pub struct RunSummary {"),
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": find_citation(source, "src/server.rs", "pub id: String,"),
            }
        }
    });
    let mut child = Command::new(BIN)
        .args([
            "submit",
            "-",
            "--repo",
            repo_str(repo),
            "--claim-id",
            &claim_id,
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn submit");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(fragment.to_string().as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait submit");
    assert!(
        output.status.success(),
        "submit failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn metric_names(current: &Value) -> Vec<&str> {
    current
        .as_object()
        .expect("metrics object")
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn issue106_policy_check_cli_json_shape_and_exit_codes() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);
    write_policy(&repo, "[policy]\nmax_type_mismatches = 0\n");

    let report = nasca_json(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(report["passed"], json!(true));
    assert_eq!(report["violations"], json!([]));
    assert!(
        report.get("baseline").is_none(),
        "no baseline configured: {report}"
    );
    assert_eq!(
        metric_names(&report["current"]),
        [
            "drop_rate",
            "hygiene_requeues",
            "observed_evidence",
            "response_schema_coverage",
            "route_coverage",
            "semantic_findings",
            "stale_citations",
            "type_mismatches",
            "unknown_completeness",
            "unresolved_mounts",
        ]
    );

    // A failing threshold exits 1 with one structured reason.
    write_policy(&repo, "[policy]\nmin_route_coverage = 95\n");
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_output(&output);
    assert_eq!(report["passed"], json!(false));
    let violation = &report["violations"][0];
    assert_eq!(violation["rule"], json!("route_coverage"));
    assert_eq!(violation["limit"], json!(9500));
    assert_eq!(violation["actual"], json!(0));
    assert_eq!(violation["source"], json!("policy"));
    assert!(
        text(violation, "message").contains("route coverage"),
        "{violation}"
    );

    // Human mode keeps the same exit code and explains the failure.
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo)]);
    assert_eq!(output.status.code(), Some(1));
    let human = String::from_utf8_lossy(&output.stdout);
    assert!(human.contains("status: fail"), "{human}");
    assert!(human.contains("route_coverage"), "{human}");

    // A missing policy file is a runtime error, not a policy failure.
    fs::remove_file(repo.join("nasca.toml")).expect("remove policy");
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(error_output(&output)["error"]["code"], json!("policy_io"));
}

#[test]
fn issue106_usage_errors_exit_2() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);

    // verify --baseline requires --policy.
    let output = nasca(&[
        "verify",
        "--repo",
        repo_str(&repo),
        "--baseline",
        "nasca-baseline.json",
    ]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // report --policy requires --write-baseline.
    let output = nasca(&[
        "report",
        "--repo",
        repo_str(&repo),
        "--policy",
        "nasca.toml",
    ]);
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn issue106_invalid_policy_reports_invalid_policy_code() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);

    // Malformed TOML.
    write_policy(&repo, "[policy\n");
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        error_output(&output)["error"]["code"],
        json!("invalid_policy")
    );

    // A misspelled section must not silently disable the gate.
    write_policy(&repo, "[polcy]\nmin_route_coverage = 95\n");
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        error_output(&output)["error"]["code"],
        json!("invalid_policy")
    );
}

#[test]
fn issue106_policy_show_prints_effective_config() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);
    write_policy(
        &repo,
        "[policy]\nmax_drop_rate_bps = 100\nmin_route_coverage = 95\n",
    );
    let shown = nasca_json(&["policy", "show", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(shown["max_drop_rate_bps"], json!(100));
    assert_eq!(shown["min_route_coverage"], json!(95));
    assert_eq!(shown["fail_on_stale"], json!(false));

    let output = nasca(&["policy", "show", "--repo", repo_str(&repo)]);
    assert!(output.status.success());
    let human = String::from_utf8_lossy(&output.stdout);
    assert!(human.contains("[policy]"), "{human}");
    assert!(human.contains("max_drop_rate_bps = 100"), "{human}");
    assert!(human.contains("min_route_coverage = 95"), "{human}");
}

#[test]
fn issue106_baseline_write_read_and_missing_baseline_violation() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);
    write_policy(&repo, "[policy]\nmin_route_coverage = 95\n");

    let baseline = nasca_json(&["policy", "baseline", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(baseline["format_version"], json!(1));
    assert_eq!(baseline["nasca_version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(text(&baseline, "generated_at").ends_with('Z'));
    assert!(repo.join(".nasca/baseline.json").is_file());

    // The baseline grandfathers today's 0 bp coverage instead of failing the
    // 95% floor; it is echoed in the report. `route_coverage` here is 0/1 - a
    // measured 0% - so it is a real baseline limit; an unmeasured 0/0 rate
    // carries no limit and falls back to the policy floor instead.
    let report = nasca_json(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(report["passed"], json!(true));
    assert_eq!(
        report["baseline"]["metrics"]["route_coverage"]["basis_points"],
        json!(0)
    );

    // A configured baseline that does not exist fails closed.
    write_policy(&repo, "[policy]\nbaseline = \"ci/baseline.json\"\n");
    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_output(&output);
    assert_eq!(report["violations"][0]["rule"], json!("baseline"));
    assert_eq!(report["violations"][0]["source"], json!("config"));

    // --baseline overrides the configured path.
    let report = nasca_json(&[
        "policy",
        "check",
        "--repo",
        repo_str(&repo),
        "--baseline",
        ".nasca/baseline.json",
        "--json",
    ]);
    assert_eq!(report["passed"], json!(true));

    // report --write-baseline records the path given with --baseline.
    let report = nasca_json(&[
        "report",
        "--repo",
        repo_str(&repo),
        "--write-baseline",
        "--baseline",
        "ci/recorded.json",
        "--json",
    ]);
    // --json still prints the ordinary Report payload.
    assert!(report.get("route_coverage").is_some(), "{report}");
    assert!(repo.join("ci/recorded.json").is_file());
    let recorded = nasca_json(&[
        "policy",
        "check",
        "--repo",
        repo_str(&repo),
        "--baseline",
        "ci/recorded.json",
        "--json",
    ]);
    assert_eq!(recorded["passed"], json!(true));
}

#[test]
fn issue106_verify_policy_fails_on_stale_citation() {
    let (_dir, repo) = init_repo(AXUM_SOURCE);
    submit_schema(&repo, AXUM_SOURCE);

    let clean = nasca_json(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(clean["stale"], json!([]));

    // Change the cited property line: the stored citation is now stale.
    let edited = AXUM_SOURCE.replace("pub id: String,", "pub id: u128,");
    assert_ne!(edited, AXUM_SOURCE);
    fs::write(repo.join("src/server.rs"), edited).expect("edit source");

    // Without a policy, verify stays a read-only report and exits 0.
    let plain = nasca(&["verify", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(plain.status.code(), Some(0));
    assert_eq!(
        json_output(&plain)["stale"].as_array().map(Vec::len),
        Some(1)
    );

    write_policy(&repo, "[policy]\nfail_on_stale = true\n");
    let output = nasca(&[
        "verify",
        "--repo",
        repo_str(&repo),
        "--policy",
        "nasca.toml",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_output(&output);
    assert_eq!(report["passed"], json!(false));
    assert_eq!(report["violations"][0]["rule"], json!("stale_citations"));
    assert_eq!(report["current"]["stale_citations"], json!(1));
}

#[test]
fn issue106_policy_example_runs_against_demo_benchmark() {
    // The bundled demo is a full benchmark-shaped workspace (verified drafts,
    // a live probe, observed evidence). It runs in CI with the rest of the
    // suite, so this is the issue's "policy example runs in this repo's own
    // CI against a benchmark".
    let demo = run_demo(DemoOptions {
        keep: true,
        json: true,
    })
    .expect("run demo");
    let root = demo.workspace.clone().expect("kept demo workspace");
    let repo = root.join("repo");

    write_policy(
        &repo,
        r#"[policy]
fail_on_stale = true
fail_on_type_mismatch = true
fail_on_unresolved_mounts = true
max_drop_rate_bps = 2000
min_route_coverage = 95
min_response_schema_coverage = 40
max_unknown_completeness = 4
require_probe_observed = true
baseline = ".nasca/baseline.json"
"#,
    );

    let baseline = nasca_json(&["policy", "baseline", "--repo", repo_str(&repo), "--json"]);
    assert!(
        baseline["metrics"]["observed_evidence"]
            .as_u64()
            .unwrap_or(0)
            >= 1,
        "demo probes at least one element: {baseline}"
    );
    assert!(
        baseline["metrics"]["route_coverage"]["basis_points"]
            .as_u64()
            .unwrap_or(0)
            >= 9500
    );

    let report = nasca_json(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(report["passed"], json!(true), "{report}");

    // Add an unverified route: coverage and response-schema coverage fall
    // below the recorded baseline, so the same policy now fails.
    let source = fs::read_to_string(repo.join("src/main.rs")).expect("read demo source");
    let extended = source.replace(
        "        .route(\"/users/{id}\", get(get_user))",
        "        .route(\"/users/{id}\", get(get_user))\n        .route(\"/health\", get(health))",
    ) + "\n/// Health check.\nasync fn health() -> &'static str {\n    \"ok\"\n}\n";
    assert_ne!(extended, source);
    fs::write(repo.join("src/main.rs"), extended).expect("edit demo source");
    nasca_json(&["discover", "--repo", repo_str(&repo), "--json"]);

    let output = nasca(&["policy", "check", "--repo", repo_str(&repo), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_output(&output);
    let rules: Vec<&str> = report["violations"]
        .as_array()
        .expect("violations")
        .iter()
        .map(|violation| violation["rule"].as_str().expect("rule"))
        .collect();
    assert!(rules.contains(&"route_coverage"), "{rules:?}");
    assert!(rules.contains(&"response_schema_coverage"), "{rules:?}");
    assert!(
        report["violations"]
            .as_array()
            .expect("violations")
            .iter()
            .all(|violation| violation["source"] == json!("baseline"))
    );

    fs::remove_dir_all(&root).expect("clean demo workspace");
}
