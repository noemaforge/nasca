//! End-to-end CLI workflow tests for `nasca discover --profile cli` and
//! `nasca register-command` (#218).

use nasca::core::cli_contract::{
    CLI_CONTRACT_VERSION, CliContractDoc, cli_contract_fingerprint, cli_fingerprint_sha256,
};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch");
        let path = root.join(format!("cli-disc-wf-{}-{}-{label}", std::process::id(), id));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create scratch dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn nasca_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nasca"))
}

fn run_json(cmd: &mut Command) -> (Output, Value) {
    let output = cmd.output().expect("execute nasca binary");
    let stream = if output.status.success() {
        &output.stdout
    } else {
        &output.stderr
    };
    let text = String::from_utf8_lossy(stream);
    let value: Value = serde_json::from_str(text.trim())
        .unwrap_or_else(|err| panic!("expected JSON output, got error {err}\nraw:\n{text}"));
    (output, value)
}

fn write_fixture_repo(dir: &Path) {
    fs::create_dir_all(dir.join("src")).expect("create fixture src dir");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"demo-cli\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        dir.join("src/main.rs"),
        r#"// deploy
use clap::{Parser, Subcommand};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Status,
}

fn run_custom() {
    let _cmd = Command::new("deploy");
}

fn main() {}
"#,
    )
    .expect("write src/main.rs");
}

#[test]
fn discover_cli_self_writes_contract_and_evidence() {
    let scratch = ScratchDir::new("self");
    let out_dir = scratch.path().join("cli-out");
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let (output, summary) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(repo_root)
            .arg("discover")
            .arg("--profile")
            .arg("cli")
            .arg("--out")
            .arg(&out_dir)
            .arg("--json"),
    );
    assert!(
        output.status.success(),
        "discover --profile cli failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(summary["profile"], "cli");
    assert!(
        summary["adapters_used"]
            .as_array()
            .is_some_and(|list| list.iter().any(|item| item == "rust-clap"))
    );

    let contract_path = out_dir.join("cli-contract.json");
    let evidence_path = out_dir.join("cli-evidence.json");
    assert!(contract_path.is_file(), "cli-contract.json missing");
    assert!(evidence_path.is_file(), "cli-evidence.json missing");

    let contract_text = fs::read_to_string(&contract_path).expect("read cli-contract.json");
    let contract: CliContractDoc =
        serde_json::from_str(&contract_text).expect("parse cli-contract.json");
    assert_eq!(contract.cli_contract_version, CLI_CONTRACT_VERSION);
    contract.validate().expect("contract must validate");
    assert!(
        contract
            .commands
            .iter()
            .any(|cmd| cmd.path == ["discover".to_owned()]),
        "expected nasca discover command in self contract"
    );

    let expected_fp = cli_fingerprint_sha256(&cli_contract_fingerprint(&contract));
    assert_eq!(expected_fp.len(), 64);
    assert_eq!(summary["cli_fingerprint_sha256"], expected_fp);

    let evidence_text = fs::read_to_string(&evidence_path).expect("read cli-evidence.json");
    let evidence: Value = serde_json::from_str(&evidence_text).expect("parse cli-evidence.json");
    assert_eq!(evidence["cli_fingerprint_sha256"], expected_fp);
    assert!(
        evidence["adapters_used"]
            .as_array()
            .is_some_and(|list| list.iter().any(|item| item == "rust-clap"))
    );
    let records = evidence["evidence"]
        .as_array()
        .expect("evidence array present");
    assert!(!records.is_empty(), "expected non-empty evidence records");
    for record in records {
        let start = record["citation"]["start_line"]
            .as_u64()
            .expect("start_line");
        let end = record["citation"]["end_line"].as_u64().expect("end_line");
        assert!(
            end >= start && end - start <= 15,
            "citation span > 16 lines"
        );
    }
}

#[test]
fn register_command_verifies_merges_and_fails_closed() {
    let scratch = ScratchDir::new("register");
    let repo = scratch.path().join("repo");
    let out_dir = scratch.path().join("out");
    write_fixture_repo(&repo);

    // 1. Discover deterministic CLI contract for fixture.
    let (disc_out, _) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(&repo)
            .arg("discover")
            .arg("--profile")
            .arg("cli")
            .arg("--out")
            .arg(&out_dir)
            .arg("--json"),
    );
    assert!(
        disc_out.status.success(),
        "fixture discover failed: {}",
        String::from_utf8_lossy(&disc_out.stderr)
    );
    let contract_path = out_dir.join("cli-contract.json");
    let contract_text = fs::read_to_string(&contract_path).expect("read fixture contract");
    let contract: CliContractDoc =
        serde_json::from_str(&contract_text).expect("parse fixture contract");
    assert!(
        contract
            .commands
            .iter()
            .any(|cmd| cmd.path == ["status".to_owned()]),
        "expected static 'status' command, got {:?}",
        contract
            .commands
            .iter()
            .map(|c| &c.path)
            .collect::<Vec<_>>()
    );

    // 2. Register a valid fallback command not in static contract.
    let good_input = scratch.path().join("good.json");
    fs::write(
        &good_input,
        serde_json::to_string_pretty(&serde_json::json!({
            "command": {
                "path": ["deploy"],
                "citation": {
                    "file": "src/main.rs",
                    "start_line": 16,
                    "end_line": 16,
                    "snippet": "    let _cmd = Command::new(\"deploy\");"
                }
            }
        }))
        .unwrap(),
    )
    .expect("write good.json");
    let merged_path = out_dir.join("merged-contract.json");
    let (reg_out, reg_json) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(&repo)
            .arg("register-command")
            .arg("--input")
            .arg(&good_input)
            .arg("--contract")
            .arg(&contract_path)
            .arg("--out")
            .arg(&merged_path)
            .arg("--json"),
    );
    assert!(
        reg_out.status.success(),
        "register-command should succeed: {}",
        String::from_utf8_lossy(&reg_out.stderr)
    );
    assert_eq!(reg_json["discovery_source"], "agent_registered");
    assert_eq!(reg_json["verified_citations"], 1);
    assert_eq!(reg_json["command"]["path"], serde_json::json!(["deploy"]));

    let merged_text = fs::read_to_string(&merged_path).expect("read merged contract");
    let merged: CliContractDoc = serde_json::from_str(&merged_text).expect("parse merged");
    assert!(
        merged
            .commands
            .iter()
            .any(|c| c.path == ["status".to_owned()])
    );
    assert!(
        merged
            .commands
            .iter()
            .any(|c| c.path == ["deploy".to_owned()])
    );

    // 3. Refuse overriding a deterministically discovered command.
    let override_input = scratch.path().join("override_static.json");
    fs::write(
        &override_input,
        serde_json::to_string_pretty(&serde_json::json!({
            "command": {
                "path": ["status"],
                "citation": {
                    "file": "src/main.rs",
                    "start_line": 12,
                    "end_line": 12,
                    "snippet": "    Status,"
                }
            }
        }))
        .unwrap(),
    )
    .expect("write override_static.json");
    let (ovr_out, ovr_err) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(&repo)
            .arg("register-command")
            .arg("--input")
            .arg(&override_input)
            .arg("--contract")
            .arg(&contract_path)
            .arg("--json"),
    );
    assert!(
        !ovr_out.status.success(),
        "static override must fail closed"
    );
    assert_eq!(ovr_err["error"]["code"], "overrides_deterministic_command");

    // 4. Refuse comment-spoofed command citation.
    let spoof_input = scratch.path().join("comment_spoof.json");
    fs::write(
        &spoof_input,
        serde_json::to_string_pretty(&serde_json::json!({
            "command": {
                "path": ["deploy"],
                "citation": {
                    "file": "src/main.rs",
                    "start_line": 1,
                    "end_line": 1,
                    "snippet": "// deploy"
                }
            }
        }))
        .unwrap(),
    )
    .expect("write comment_spoof.json");
    let (spoof_out, spoof_err) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(&repo)
            .arg("register-command")
            .arg("--input")
            .arg(&spoof_input)
            .arg("--json"),
    );
    assert!(
        !spoof_out.status.success(),
        "comment spoof must fail closed"
    );
    assert_eq!(spoof_err["error"]["code"], "citation_rejected");
}

#[test]
fn discover_profile_flag_guards_preserve_http_default() {
    let scratch = ScratchDir::new("guards");
    let repo = scratch.path();

    // --out without --profile cli is rejected (default profile is http).
    let (out_err, json_err) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(repo)
            .arg("discover")
            .arg("--out")
            .arg("cli-out")
            .arg("--json"),
    );
    assert_eq!(out_err.status.code(), Some(2));
    assert_eq!(json_err["error"]["code"], "usage_error");

    // --include with --profile cli is rejected.
    let (inc_err, json_inc) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(repo)
            .arg("discover")
            .arg("--profile")
            .arg("cli")
            .arg("--include")
            .arg("src/**")
            .arg("--json"),
    );
    assert_eq!(inc_err.status.code(), Some(2));
    assert_eq!(json_inc["error"]["code"], "usage_error");
}
