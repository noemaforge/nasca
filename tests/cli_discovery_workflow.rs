//! End-to-end CLI workflow tests for `nasca discover --profile cli` and
//! `nasca register-command` (#218).

use nasca::cli_adapters::{CliDiscoverOptions, discover_cli};
use nasca::core::cli_anchor::CliAnchorTarget;
use nasca::core::cli_contract::{
    CLI_CONTRACT_VERSION, CliContractDoc, cli_contract_fingerprint, cli_fingerprint_sha256,
};
use nasca::core::fragment::Citation;
use nasca::io::citation_reader::verify_cli_citation;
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

#[test]
fn dogfood_nasca_contract_citations_pass_verify_cli_citation() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let discovered =
        discover_cli(repo_root, &CliDiscoverOptions::new()).expect("discover nasca CLI contract");

    let mut checked_cmds = 0usize;
    let mut checked_flags = 0usize;
    for cmd in &discovered.contract.commands {
        if !cmd.path.is_empty()
            && let Some(citation) = &cmd.citation
        {
            let target = CliAnchorTarget::Command {
                path: cmd.path.clone(),
            };
            let res =
                verify_cli_citation(repo_root, citation, &target).expect("verify command citation");
            assert!(
                res.passed(),
                "command {:?} failed verify_cli_citation at {}:{}..={}: {:?} ({})",
                cmd.path,
                citation.file,
                citation.start_line,
                citation.end_line,
                res.failure,
                citation.snippet
            );
            checked_cmds += 1;
        }
        for flag in &cmd.flags {
            if let Some(citation) = &flag.citation {
                let target = CliAnchorTarget::Flag {
                    long: flag.long.clone(),
                    short: flag.short.as_deref().and_then(|s| s.chars().next()),
                };
                let res = verify_cli_citation(repo_root, citation, &target)
                    .expect("verify flag citation");
                assert!(
                    res.passed(),
                    "flag {:?} on {:?} failed verify_cli_citation at {}:{}..={}: {:?} ({})",
                    flag.canonical_id(),
                    cmd.path,
                    citation.file,
                    citation.start_line,
                    citation.end_line,
                    res.failure,
                    citation.snippet
                );
                checked_flags += 1;
            }
        }
    }
    assert!(checked_cmds >= 20, "expected >= 20 nasca commands verified");
    assert!(checked_flags >= 50, "expected >= 50 nasca flags verified");
}

#[test]
fn regressions_backtick_spoof_qualified_builder_multiline_attr_go_short_and_dup_flag() {
    let scratch = ScratchDir::new("regressions");
    let repo = scratch.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("create src");
    fs::write(
        repo.join("src/spoof.go"),
        "package main\nfunc demo() {\n\t_ = `\n\tflag.String(\"spoofed\", \"\", \"\")\n\tos.Exit(42)\n\t`\n\t_ = flag.String(\"f\", \"\", \"file\")\n}\n",
    )
    .expect("write spoof.go");
    fs::write(
        repo.join("src/spoof.js"),
        "const t = `\nprocess.exit(42)\n`;\n",
    )
    .expect("write spoof.js");
    fs::write(
        repo.join("src/cli.rs"),
        "fn build() {\n    let _ = clap::Command::new(\"deploy\");\n    let _ = clap::builder::Command::new(\"ship\");\n    let _ = clap::builder::Arg::new(\"target\");\n}\n#[derive(clap::Args)]\nstruct Opts {\n    #[arg(\n        short,\n        long,\n        help = \"verbose\"\n    )]\n    pub verbose: bool,\n}\n",
    )
    .expect("write cli.rs");

    // 1. Multiline Go backtick string & JS template literal spoofs rejected.
    let go_exit_spoof = Citation {
        file: "src/spoof.go".into(),
        start_line: 5,
        end_line: 5,
        snippet: "\tos.Exit(42)".into(),
    };
    assert!(
        !verify_cli_citation(
            &repo,
            &go_exit_spoof,
            &CliAnchorTarget::ExitCode { code: 42 }
        )
        .unwrap()
        .passed()
    );
    let go_flag_spoof = Citation {
        file: "src/spoof.go".into(),
        start_line: 4,
        end_line: 4,
        snippet: "\tflag.String(\"spoofed\", \"\", \"\")".into(),
    };
    assert!(
        !verify_cli_citation(
            &repo,
            &go_flag_spoof,
            &CliAnchorTarget::Flag {
                long: Some("spoofed".into()),
                short: None,
            }
        )
        .unwrap()
        .passed()
    );
    let js_exit_spoof = Citation {
        file: "src/spoof.js".into(),
        start_line: 2,
        end_line: 2,
        snippet: "process.exit(42)".into(),
    };
    assert!(
        !verify_cli_citation(
            &repo,
            &js_exit_spoof,
            &CliAnchorTarget::ExitCode { code: 42 }
        )
        .unwrap()
        .passed()
    );

    // 3. Qualified clap::Command::new, clap::builder::Command::new, clap::builder::Arg::new pass.
    assert!(
        verify_cli_citation(
            &repo,
            &Citation {
                file: "src/cli.rs".into(),
                start_line: 2,
                end_line: 2,
                snippet: "    let _ = clap::Command::new(\"deploy\");".into(),
            },
            &CliAnchorTarget::Command {
                path: vec!["deploy".into()],
            }
        )
        .unwrap()
        .passed()
    );
    assert!(
        verify_cli_citation(
            &repo,
            &Citation {
                file: "src/cli.rs".into(),
                start_line: 3,
                end_line: 3,
                snippet: "    let _ = clap::builder::Command::new(\"ship\");".into(),
            },
            &CliAnchorTarget::Command {
                path: vec!["ship".into()],
            }
        )
        .unwrap()
        .passed()
    );
    assert!(
        verify_cli_citation(
            &repo,
            &Citation {
                file: "src/cli.rs".into(),
                start_line: 4,
                end_line: 4,
                snippet: "    let _ = clap::builder::Arg::new(\"target\");".into(),
            },
            &CliAnchorTarget::Positional {
                name: "target".into(),
            }
        )
        .unwrap()
        .passed()
    );

    // 4. Multiline bare #[arg(short, long, ...)] passes.
    assert!(
        verify_cli_citation(
            &repo,
            &Citation {
                file: "src/cli.rs".into(),
                start_line: 8,
                end_line: 13,
                snippet: "    #[arg(\n        short,\n        long,\n        help = \"verbose\"\n    )]\n    pub verbose: bool,".into(),
            },
            &CliAnchorTarget::Flag {
                long: Some("verbose".into()),
                short: Some('v'),
            }
        )
        .unwrap()
        .passed()
    );

    // 5. Go stdlib single-char flag.String("f", ...) passes short flag anchor.
    assert!(
        verify_cli_citation(
            &repo,
            &Citation {
                file: "src/spoof.go".into(),
                start_line: 7,
                end_line: 7,
                snippet: "\t_ = flag.String(\"f\", \"\", \"file\")".into(),
            },
            &CliAnchorTarget::Flag {
                long: None,
                short: Some('f'),
            }
        )
        .unwrap()
        .passed()
    );

    // 6. register-command --out rejects duplicate flags on the merged contract.
    let dup_input = scratch.path().join("dup.json");
    let flag_entry = serde_json::json!({
        "long": "verbose",
        "value_type": "bool",
        "citation": {
            "file": "src/cli.rs",
            "start_line": 8,
            "end_line": 13,
            "snippet": "    #[arg(\n        short,\n        long,\n        help = \"verbose\"\n    )]\n    pub verbose: bool,"
        }
    });
    fs::write(
        &dup_input,
        serde_json::to_string_pretty(&serde_json::json!({
            "command": {
                "path": ["deploy"],
                "citation": {
                    "file": "src/cli.rs",
                    "start_line": 2,
                    "end_line": 2,
                    "snippet": "    let _ = clap::Command::new(\"deploy\");"
                },
                "flags": [flag_entry, flag_entry]
            }
        }))
        .unwrap(),
    )
    .expect("write dup.json");
    let out_contract = scratch.path().join("merged.json");
    let (dup_out, dup_err) = run_json(
        nasca_bin()
            .arg("--repo")
            .arg(&repo)
            .arg("register-command")
            .arg("--input")
            .arg(&dup_input)
            .arg("--out")
            .arg(&out_contract)
            .arg("--json"),
    );
    assert_eq!(dup_out.status.code(), Some(2));
    assert_eq!(dup_err["error"]["code"], "invalid_contract");
    assert!(
        !out_contract.exists(),
        "invalid contract must not be written"
    );
}
