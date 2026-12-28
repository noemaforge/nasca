//! End-to-end tests for `nasca demo` (issue #112).
//!
//! The demo is a tutorial command, so its contract is the narration itself:
//! deterministic text (no timestamps, claim ids, or absolute temporary paths),
//! every stage present, and the same output from any working directory. The
//! bundled fixture also has to survive `cargo package`, or `cargo install
//! nasca` would produce a binary whose demo cannot run.

use crate::harness::BIN;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn run_demo(args: &[&str], cwd: &Path) -> Output {
    run_demo_with_env(args, cwd, &[])
}

fn run_demo_with_env(args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(BIN);
    command.arg("demo").args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("spawn nasca demo")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("UTF-8 stdout")
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "nasca demo failed: {:?}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "demo wrote to stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn demo_output_is_deterministic_and_matches_the_snapshot() {
    let from_manifest = run_demo(&[], &manifest_dir());
    assert_success(&from_manifest);
    let first = stdout(&from_manifest);

    // A second run, from an unrelated working directory, must be identical:
    // the fixture copy's temporary path never leaks into the narration.
    let scratch = std::env::temp_dir();
    let from_elsewhere = run_demo(&[], &scratch);
    assert_success(&from_elsewhere);
    assert_eq!(first, stdout(&from_elsewhere), "demo output is not stable");

    let repeated = run_demo(&[], &manifest_dir());
    assert_success(&repeated);
    assert_eq!(first, stdout(&repeated), "demo output is not stable");

    // Snapshot: regenerate deliberately with
    // `cargo run -- demo > tests/fixtures/demo/expected.txt` after an intended
    // change.
    let expected = include_str!("../fixtures/demo/expected.txt");
    assert_eq!(first, expected, "demo snapshot drifted");

    // No wall-clock or workspace-path leakage.
    assert!(!first.contains("nasca-demo-"), "{first}");
    assert!(!first.contains(&std::env::temp_dir().to_string_lossy().to_string()));
    assert!(!first.contains("claimed at"), "{first}");
    assert!(!first.contains("verified at"), "{first}");

    for heading in [
        "[1/10] init",
        "[2/10] discover",
        "[3/10] schemas (shared components)",
        "[4/10] routes (operations)",
        "[5/10] probe (loopback fixture server)",
        "[6/10] assemble",
        "[7/10] report",
        "[8/10] source drift (re-verification)",
        "[9/10] explain GET /users/{id}",
        "[10/10] next steps",
    ] {
        assert!(first.contains(heading), "missing stage {heading:?}");
    }
    for needle in [
        "prerecorded draft (deliberately invalid)",
        "-> snippetMismatch",
        "-> anchorMismatch",
        "observed:N: 4",
        "wrote openapi.yaml",
        "wrote evidence.json",
        "stale: schema:User",
        "would requeue:",
        "nasca explain GET /users/{id}",
    ] {
        assert!(first.contains(needle), "missing {needle:?} in demo output");
    }
}

#[test]
fn demo_loopback_probe_ignores_environment_proxies() {
    // The loopback probe must not be routed through environment proxies.
    // HTTP(S)_PROXY is the case that actually hijacks ureq (a dead proxy makes
    // the request fail); ALL_PROXY is tried first by ureq and is covered too.
    // NO_PROXY is cleared so a proxy really would apply if the probe agent
    // kept ureq's environment default.
    const CLEARED: [(&str, &str); 8] = [
        ("HTTP_PROXY", ""),
        ("HTTPS_PROXY", ""),
        ("ALL_PROXY", ""),
        ("http_proxy", ""),
        ("https_proxy", ""),
        ("all_proxy", ""),
        ("NO_PROXY", ""),
        ("no_proxy", ""),
    ];
    let expected = include_str!("../fixtures/demo/expected.txt");
    for overrides in [
        vec![
            ("HTTP_PROXY", "http://127.0.0.1:9"),
            ("HTTPS_PROXY", "http://127.0.0.1:9"),
        ],
        vec![("ALL_PROXY", "socks5://127.0.0.1:9")],
        vec![
            ("HTTP_PROXY", "http://127.0.0.1:9"),
            ("ALL_PROXY", "socks5://127.0.0.1:9"),
        ],
    ] {
        let mut envs = CLEARED.to_vec();
        for (key, value) in &overrides {
            if let Some(entry) = envs.iter_mut().find(|(name, _)| name == key) {
                entry.1 = value;
            }
        }
        let output = run_demo_with_env(&[], &manifest_dir(), &envs);
        assert_success(&output);
        assert_eq!(
            stdout(&output),
            expected,
            "proxies changed the demo: {overrides:?}"
        );
    }
}

#[test]
fn demo_json_is_a_structured_summary() {
    let output = run_demo(&["--json"], &manifest_dir());
    assert_success(&output);
    let report: Value = serde_json::from_str(&stdout(&output)).expect("demo JSON parses");
    assert_eq!(report["stages"].as_array().expect("stages").len(), 10);
    assert!(
        report.get("workspace").is_none(),
        "workspace leaked: {report}"
    );
    assert_eq!(
        report["output_files"],
        serde_json::json!(["openapi.yaml", "evidence.json"])
    );
    let summary = &report["summary"];
    assert_eq!(summary["paths"], 2);
    assert_eq!(summary["operations"], 2);
    assert_eq!(summary["component_schemas"], 2);
    assert_eq!(summary["rejected_drafts"], 2);
    assert_eq!(summary["observed"], 4);
    assert_eq!(summary["dropped"], 2);
    assert!(
        !stdout(&output).contains("nasca-demo-"),
        "temp path leaked into JSON"
    );
}

#[test]
fn demo_keep_retains_the_workspace_and_its_outputs() {
    let output = run_demo(&["--keep"], &manifest_dir());
    assert_success(&output);
    let text = stdout(&output);
    let workspace = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("workspace kept at: "))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("no kept workspace in output:\n{text}"));
    let repo = workspace.join("repo");
    for file in ["openapi.yaml", "evidence.json", ".nasca/state.db"] {
        assert!(repo.join(file).exists(), "kept workspace missing {file}");
    }
    let spec = fs::read_to_string(repo.join("openapi.yaml")).expect("read openapi.yaml");
    assert!(spec.contains("Demo Users API"), "{spec}");
    fs::remove_dir_all(&workspace).expect("remove kept workspace");
}

#[test]
fn demo_fixture_ships_in_the_packaged_crate() {
    // `cargo package --list` is the published-crate file set; every fixture
    // file the demo embeds with include_str! must be in it, or installing from
    // crates.io would ship a demo that cannot compile (caught earlier) or a
    // snapshot that is missing (caught here).
    let manifest = manifest_dir();
    let expected = [
        "src/demo/mod.rs",
        "src/demo/fixture.rs",
        "src/demo/fixture/repo/Cargo.toml.fixture",
        "src/demo/fixture/repo/src/main.rs",
        "src/demo/fixture/repo/src/models.rs",
        "schemas/evidence-v1.schema.json",
        "tests/cli_workflow/demo.rs",
        "tests/fixtures/demo/expected.txt",
    ];
    // Running from an unpacked .crate (`cargo package` + tar x): this tree is
    // already the published layout, and cargo refuses to package it again
    // because of the reserved Cargo.toml.orig. The files below being present
    // is the proof.
    if manifest.join("Cargo.toml.orig").exists() {
        for file in expected {
            assert!(
                manifest.join(file).exists(),
                "unpacked crate is missing {file}"
            );
        }
        return;
    }
    let output = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["package", "--list", "--allow-dirty", "--offline"])
        .current_dir(&manifest)
        .output()
        .expect("run cargo package --list");
    assert!(
        output.status.success(),
        "cargo package --list failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listing = String::from_utf8(output.stdout).expect("UTF-8 listing");
    for file in expected {
        assert!(
            listing.lines().any(|line| line == file),
            "packaged crate is missing {file}"
        );
    }
}
