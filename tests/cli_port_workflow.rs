//! End-to-end workflow tests for CLI contract briefs, differential probing,
//! monotone evidence reconciliation, and the `cli-port` conformance gate
//! (issue #219).

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;

use nasca::cli_probe::load_cli_probe_plan;
use nasca::core::cli_contract::{
    CliContractDoc, FingerprintSkew, PortFlags, cli_contract_fingerprint, cli_doc_port_gate,
};
use serde_json::{Value, json};

fn nasca_bin() -> &'static str {
    env!("CARGO_BIN_EXE_nasca")
}

fn scratch_dir(label: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scratch")
        .join("tmp")
        .join("cli-port-workflow")
        .join(format!("{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create scratch test dir");
    dir
}

fn write_exec(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create script parent");
    }
    fs::write(path, body).expect("write script");
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod +x");
    }
}

fn run_nasca(args: &[&str]) -> Output {
    Command::new(nasca_bin())
        .args(args)
        .output()
        .expect("spawn nasca")
}

fn parse_json_stdout(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&text)
        .unwrap_or_else(|err| panic!("expected JSON stdout, got {err}:\nstdout: {text}"))
}

#[cfg(unix)]
#[test]
fn compare_cli_exact_match_upgrades_evidence_monotonically() {
    let dir = scratch_dir("exact-upgrade");
    let work = dir.join("work");
    let orig = dir.join("orig.sh");
    let port = dir.join("port.sh");
    let script = "#!/bin/sh\necho 'hello world'\nexit 0\n";
    write_exec(&orig, script);
    write_exec(&port, script);

    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
[[step]]
id = "greet"
command_path = ["greet"]
args = ["greet"]
expect_exit = 0
stdout_mode = "exact"
stderr_mode = "exact"
"#,
    )
    .expect("write plan");

    let ev_path = dir.join("evidence.json");
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&json!({
            "schema_version": "1.0",
            "evidence": [
                { "command_path": ["greet"], "grade": "cited" }
            ]
        }))
        .expect("serialize evidence"),
    )
    .expect("write evidence");

    // Run 1: cited -> observed:1
    let out1 = run_nasca(&[
        "--json",
        "port",
        "compare-cli",
        "--plan",
        plan.to_str().unwrap(),
        "--original",
        orig.to_str().unwrap(),
        "--ported",
        port.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
        "--evidence",
        ev_path.to_str().unwrap(),
        "--out",
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(out1.status.code(), Some(0), "{out1:?}");
    let j1 = parse_json_stdout(&out1);
    assert_eq!(j1["report"]["all_passed"], true);
    assert_eq!(j1["reconciliation"]["confirmed_commands"], 1);
    assert_eq!(j1["reconciliation"]["updates"][0]["previous"], "cited");
    assert_eq!(j1["reconciliation"]["updates"][0]["next"], "observed:1");

    // Run 2: observed:1 -> observed:2
    let out2 = run_nasca(&[
        "--json",
        "port",
        "compare-cli",
        "--plan",
        plan.to_str().unwrap(),
        "--original",
        orig.to_str().unwrap(),
        "--ported",
        port.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
        "--evidence",
        ev_path.to_str().unwrap(),
        "--out",
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(out2.status.code(), Some(0), "{out2:?}");
    let j2 = parse_json_stdout(&out2);
    assert_eq!(j2["reconciliation"]["updates"][0]["previous"], "observed:1");
    assert_eq!(j2["reconciliation"]["updates"][0]["next"], "observed:2");

    let persisted: Value =
        serde_json::from_str(&fs::read_to_string(&ev_path).expect("read persisted")).expect("json");
    assert_eq!(persisted["evidence"][0]["grade"], "observed:2");

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn compare_cli_detects_exit_stdout_json_and_file_drift_without_upgrading() {
    let dir = scratch_dir("drifts");
    let work = dir.join("work");
    let fixtures = dir.join("fixtures");
    fs::create_dir_all(&fixtures).expect("create fixtures");
    fs::write(fixtures.join("in.txt"), "seed\n").expect("write fixture");

    let orig = dir.join("orig.sh");
    let port = dir.join("port.sh");
    write_exec(
        &orig,
        r#"#!/bin/sh
case "$1" in
  exit) exit 0 ;;
  exact) echo 'alpha beta' ;;
  json-ok) echo '{"a":1,"b":2}' ;;
  json-bad) echo '{"a":1,"b":2}' ;;
  files)
    echo 'from-orig' > out.txt
    echo 'created' > extra.txt
    ;;
esac
"#,
    );
    write_exec(
        &port,
        r#"#!/bin/sh
case "$1" in
  exit) exit 7 ;;
  exact) echo 'alpha gamma' ;;
  json-ok) echo '{"b":2,"a":1}' ;;
  json-bad) echo '{"b":99,"a":1}' ;;
  files)
    echo 'from-port' > out.txt
    ;;
esac
"#,
    );

    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
[[step]]
id = "exit-drift"
command_path = ["exit"]
args = ["exit"]
expect_exit = 0

[[step]]
id = "stdout-exact-drift"
command_path = ["exact"]
args = ["exact"]
stdout_mode = "exact"

[[step]]
id = "stdout-json-reorder-pass"
command_path = ["json-ok"]
args = ["json-ok"]
stdout_mode = "canonical_json"

[[step]]
id = "stdout-json-value-drift"
command_path = ["json-bad"]
args = ["json-bad"]
stdout_mode = "canonical_json"

[[step]]
id = "file-drift"
command_path = ["files"]
args = ["files"]
fixture_dir = "fixtures"
compare_files = true
"#,
    )
    .expect("write plan");

    let ev_path = dir.join("evidence.json");
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&json!({
            "schema_version": "1.0",
            "evidence": [
                { "command_path": ["exit"], "grade": "cited" },
                { "command_path": ["json-ok"], "grade": "cited" },
                { "command_path": ["json-bad"], "grade": "cited" },
                { "command_path": ["files"], "grade": "cited" }
            ]
        }))
        .expect("serialize evidence"),
    )
    .expect("write evidence");

    let out = run_nasca(&[
        "--json",
        "port",
        "compare-cli",
        "--plan",
        plan.to_str().unwrap(),
        "--original",
        orig.to_str().unwrap(),
        "--ported",
        port.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
        "--evidence",
        ev_path.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let j = parse_json_stdout(&out);
    assert_eq!(j["report"]["all_passed"], false);
    assert_eq!(j["report"]["passed_steps"], 1);
    assert_eq!(j["report"]["failed_steps"], 4);

    let steps = j["report"]["steps"].as_array().expect("steps array");
    let find_step = |id: &str| steps.iter().find(|s| s["id"] == id).expect(id);
    assert_eq!(find_step("stdout-json-reorder-pass")["passed"], true);
    assert_eq!(find_step("exit-drift")["exit_matched"], false);
    assert_eq!(find_step("stdout-exact-drift")["stdout"]["matched"], false);
    assert_eq!(
        find_step("stdout-json-value-drift")["stdout"]["matched"],
        false
    );
    assert!(
        !find_step("file-drift")["file_diffs"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Monotone reconciliation: only `json-ok` upgrades; mismatches stay `cited` with requeue.
    let updates = j["reconciliation"]["updates"].as_array().expect("updates");
    let find_update = |cmd: &str| {
        updates
            .iter()
            .find(|u| u["command_path"] == json!([cmd]))
            .expect(cmd)
    };
    assert_eq!(find_update("json-ok")["next"], "observed:1");
    assert_eq!(find_update("exit")["next"], "cited");
    assert_eq!(find_update("json-bad")["next"], "cited");
    assert_eq!(find_update("files")["next"], "cited");

    let mismatches = j["reconciliation"]["mismatches"]
        .as_array()
        .expect("mismatches");
    assert_eq!(mismatches.len(), 4);
    assert!(mismatches.iter().all(|m| m["requeue"] == true));

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn compare_cli_timeout_kills_sleeping_process_promptly() {
    let dir = scratch_dir("timeout");
    let work = dir.join("work");
    let orig = dir.join("orig.sh");
    let port = dir.join("port.sh");
    write_exec(&orig, "#!/bin/sh\necho ok\nexit 0\n");
    write_exec(&port, "#!/bin/sh\nsleep 30\n");

    let plan = dir.join("plan.toml");
    fs::write(
        &plan,
        r#"
timeout_ms = 200

[[step]]
id = "slow"
command_path = ["slow"]
args = ["slow"]
"#,
    )
    .expect("write plan");

    let started = Instant::now();
    let out = run_nasca(&[
        "--json",
        "port",
        "compare-cli",
        "--plan",
        plan.to_str().unwrap(),
        "--original",
        orig.to_str().unwrap(),
        "--ported",
        port.to_str().unwrap(),
        "--work-dir",
        work.to_str().unwrap(),
    ]);
    assert!(
        started.elapsed().as_secs() < 5,
        "timeout took too long: {:?}",
        started.elapsed()
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let j = parse_json_stdout(&out);
    assert_eq!(j["report"]["steps"][0]["orig_timed_out"], false);
    assert_eq!(j["report"]["steps"][0]["port_timed_out"], true);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dogfood_discover_brief_template_and_cli_port_gate_exit_codes() {
    let dir = scratch_dir("dogfood-gate");
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let disc_dir = dir.join("disc");
    let briefs_dir = dir.join("briefs");

    // 1. Dogfood discover --profile cli
    let disc = run_nasca(&[
        "--repo",
        repo_root.to_str().unwrap(),
        "--json",
        "discover",
        "--profile",
        "cli",
        "--out",
        disc_dir.to_str().unwrap(),
    ]);
    assert_eq!(disc.status.code(), Some(0), "{disc:?}");
    let contract_a = disc_dir.join("cli-contract.json");
    let ev_a = disc_dir.join("cli-evidence.json");

    // 2. Scoped brief generation + real Rust TOML parser check via load_cli_probe_plan
    let brief = run_nasca(&[
        "--json",
        "port",
        "brief",
        "--profile",
        "cli",
        "--contract",
        contract_a.to_str().unwrap(),
        "--source",
        repo_root.to_str().unwrap(),
        "--commands",
        "init",
        "--out",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(brief.status.code(), Some(0), "{brief:?}");
    let parsed_plan = load_cli_probe_plan(&briefs_dir.join("probe-plan-template.toml"))
        .expect("probe-plan-template.toml must parse via cli_probe::load_cli_probe_plan");
    assert_eq!(parsed_plan.steps.len(), 1);
    assert_eq!(parsed_plan.steps[0].command_path, vec!["init".to_owned()]);

    // 3. Exit 0: pass with matching contract + valid evidence
    let pass = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_a.to_str().unwrap(),
        "--to-contract",
        contract_a.to_str().unwrap(),
        "--to-evidence",
        ev_a.to_str().unwrap(),
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(pass.status.code(), Some(0), "{pass:?}");

    // 4. Exit 4: missing evidence and stale evidence
    let missing_ev = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_a.to_str().unwrap(),
        "--to-contract",
        contract_a.to_str().unwrap(),
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(missing_ev.status.code(), Some(4), "{missing_ev:?}");

    let stale_ev_path = dir.join("stale-evidence.json");
    fs::write(
        &stale_ev_path,
        serde_json::to_string_pretty(&json!({
            "required": ["command:init"],
            "covered": ["command:init"],
            "stale": ["flag:init:--repin"]
        }))
        .unwrap(),
    )
    .unwrap();
    let stale_ev = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_a.to_str().unwrap(),
        "--to-contract",
        contract_a.to_str().unwrap(),
        "--to-evidence",
        stale_ev_path.to_str().unwrap(),
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(stale_ev.status.code(), Some(4), "{stale_ev:?}");

    // 5. Exit 0 (out-of-scope drift) vs Exit 3 (in-scope drift)
    let raw_contract = fs::read_to_string(&contract_a).unwrap();
    let mut outside_doc: Value = serde_json::from_str(&raw_contract).unwrap();
    for cmd in outside_doc["commands"].as_array_mut().unwrap() {
        if cmd.get("path") == Some(&json!(["doctor"])) {
            cmd.as_object_mut()
                .unwrap()
                .insert("aliases".to_owned(), json!(["diag"]));
        }
    }
    let outside_path = dir.join("outside.json");
    fs::write(&outside_path, serde_json::to_string(&outside_doc).unwrap()).unwrap();
    let out_scope = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_a.to_str().unwrap(),
        "--to-contract",
        outside_path.to_str().unwrap(),
        "--skip-evidence",
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(out_scope.status.code(), Some(0), "{out_scope:?}");

    let mut inside_doc: Value = serde_json::from_str(&raw_contract).unwrap();
    for cmd in inside_doc["commands"].as_array_mut().unwrap() {
        if cmd.get("path") == Some(&json!(["init"])) {
            cmd.as_object_mut()
                .unwrap()
                .insert("aliases".to_owned(), json!(["bootstrap"]));
        }
    }
    let inside_path = dir.join("inside.json");
    fs::write(&inside_path, serde_json::to_string(&inside_doc).unwrap()).unwrap();
    let in_scope = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_a.to_str().unwrap(),
        "--to-contract",
        inside_path.to_str().unwrap(),
        "--skip-evidence",
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(in_scope.status.code(), Some(3), "{in_scope:?}");

    // 6. Exit 5: fingerprint version skew (verified directly against cli_doc_port_gate
    // because concrete CliContractDoc documents always fingerprint at CLI_FINGERPRINT_VERSION).
    let parsed_doc: CliContractDoc = serde_json::from_str(&raw_contract).unwrap();
    let fp1 = cli_contract_fingerprint(&parsed_doc);
    let mut fp2 = fp1.clone();
    fp2.version = fp1.version + 1;
    let skew_decision = cli_doc_port_gate(
        PortFlags {
            skip_evidence: true,
            ..PortFlags::default()
        },
        None,
        &fp1,
        &fp2,
        None,
    );
    assert_eq!(skew_decision.exit_code, 5);
    let accepted = cli_doc_port_gate(
        PortFlags {
            skip_evidence: true,
            accept_skew: Some(FingerprintSkew::parse("1:2").unwrap()),
            ..PortFlags::default()
        },
        None,
        &fp1,
        &fp2,
        None,
    );
    assert_eq!(accepted.exit_code, 0);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn round_trip_discover_evidence_compare_cli_and_changes_gate_with_relative_bins() {
    let dir = scratch_dir("round-trip-218-219");
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let disc_dir = dir.join("disc");
    let briefs_dir = dir.join("briefs");
    let updated_ev = dir.join("updated-evidence.json");
    let work = dir.join("work");

    // 1. Discover Nasca CLI contract + cli-evidence.json (#218).
    let disc = run_nasca(&[
        "--repo",
        repo_root.to_str().unwrap(),
        "--json",
        "discover",
        "--profile",
        "cli",
        "--out",
        disc_dir.to_str().unwrap(),
    ]);
    assert_eq!(disc.status.code(), Some(0), "{disc:?}");
    let contract_path = disc_dir.join("cli-contract.json");
    let sidecar_ev = disc_dir.join("cli-evidence.json");

    // 2. Scope briefs to `init`.
    let brief = run_nasca(&[
        "--json",
        "port",
        "brief",
        "--profile",
        "cli",
        "--contract",
        contract_path.to_str().unwrap(),
        "--commands",
        "init",
        "--out",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(brief.status.code(), Some(0), "{brief:?}");

    // 3. Create executable scripts invoked via RELATIVE `./orig.sh` / `./port.sh`.
    write_exec(&dir.join("orig.sh"), "#!/bin/sh\necho ok\nexit 0\n");
    write_exec(&dir.join("port.sh"), "#!/bin/sh\necho ok\nexit 0\n");
    fs::write(
        dir.join("plan.toml"),
        r#"
[[step]]
id = "init-ok"
command_path = ["init"]
args = ["init"]
expect_exit = 0
"#,
    )
    .expect("write plan");

    // Run from `dir` with relative `./orig.sh` and `./port.sh` AND #218 `cli-evidence.json`.
    let cmp = Command::new(nasca_bin())
        .current_dir(&dir)
        .args([
            "--json",
            "port",
            "compare-cli",
            "--plan",
            "plan.toml",
            "--original",
            "./orig.sh",
            "--ported",
            "./port.sh",
            "--work-dir",
            work.to_str().unwrap(),
            "--evidence",
            sidecar_ev.to_str().unwrap(),
            "--out",
            updated_ev.to_str().unwrap(),
        ])
        .output()
        .expect("run compare-cli with relative binaries");
    assert_eq!(cmp.status.code(), Some(0), "{cmp:?}");
    let cmp_json = parse_json_stdout(&cmp);
    assert_eq!(cmp_json["report"]["all_passed"], true);
    assert_eq!(
        cmp_json["reconciliation"]["updates"][0]["command_path"],
        json!(["init"])
    );
    assert_eq!(
        cmp_json["reconciliation"]["updates"][0]["previous"],
        "cited"
    );
    assert_eq!(
        cmp_json["reconciliation"]["updates"][0]["next"],
        "observed:1"
    );

    // Unprobed commands from cli-evidence.json must be preserved in `--out`.
    let persisted: Value = serde_json::from_str(&fs::read_to_string(&updated_ev).unwrap()).unwrap();
    let entries = persisted["evidence"].as_array().unwrap();
    assert!(entries.len() > 1, "unprobed commands must be preserved");
    assert!(
        entries
            .iter()
            .any(|e| e["command_path"] == json!(["doctor"]) && e["grade"] == "cited")
    );

    // 4. Pass compare-cli's `--out` evidence JSON into `changes --profile cli-port`.
    let gate_pass = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_path.to_str().unwrap(),
        "--to-contract",
        contract_path.to_str().unwrap(),
        "--to-evidence",
        updated_ev.to_str().unwrap(),
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(gate_pass.status.code(), Some(0), "{gate_pass:?}");

    // 5. Bare array with `inferred` grade fails gate with exit 4 (uncovered).
    let inferred_ev = dir.join("inferred.json");
    fs::write(
        &inferred_ev,
        serde_json::to_string(&json!([
            { "command_path": ["init"], "grade": "inferred" }
        ]))
        .unwrap(),
    )
    .unwrap();
    let gate_inf = run_nasca(&[
        "--json",
        "changes",
        "--profile",
        "cli-port",
        "--from-contract",
        contract_path.to_str().unwrap(),
        "--to-contract",
        contract_path.to_str().unwrap(),
        "--to-evidence",
        inferred_ev.to_str().unwrap(),
        "--briefs",
        briefs_dir.to_str().unwrap(),
    ]);
    assert_eq!(gate_inf.status.code(), Some(4), "{gate_inf:?}");

    let _ = fs::remove_dir_all(&dir);
}
