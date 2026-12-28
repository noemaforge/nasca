//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::fs;
use std::path::PathBuf;
use std::process::Stdio;

use serde_json::Value;
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn completions_generate_for_every_supported_shell() {
    for shell in ["bash", "zsh", "fish", "powershell", "elvish"] {
        let output = run_args(["completions", shell]);
        assert_exit_code(&output, 0);
        assert!(
            output.stderr.is_empty(),
            "{shell} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.trim().is_empty(), "{shell} produced no completions");
        assert!(
            stdout.contains("nasca"),
            "{shell} completions do not mention nasca: {stdout}"
        );
        for sentinel in ["register-route", "completions"] {
            assert!(
                stdout.contains(sentinel),
                "{shell} completions do not mention {sentinel}: {stdout}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn completions_succeeds_when_stdout_reader_is_gone() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    // A socketpair whose peer is already closed behaves like a pipe with no
    // reader: writes fail with EPIPE (Rust ignores SIGPIPE). This is
    // deterministic, unlike racing a real `| head` consumer.
    let (writer, reader) = UnixStream::pair().expect("socketpair");
    drop(reader);
    let child = nasca_command()
        .args(["completions", "bash"])
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nasca");
    let output = child.wait_with_output().expect("wait for nasca");
    assert!(
        output.status.success(),
        "completions failed on a closed stdout: {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn completions_reject_unknown_or_missing_shell() {
    let unknown = run_args(["completions", "tcsh"]);
    assert_exit_code(&unknown, 2);
    assert!(unknown.stdout.is_empty());

    let missing = run_args(["completions"]);
    assert_exit_code(&missing, 2);
    assert!(missing.stdout.is_empty());
}

#[test]
fn completions_is_listed_in_top_level_help() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("completions"));
}

#[test]
fn no_subcommand_prints_getting_started_guidance() {
    let output = run_args(Vec::<&str>::new());
    assert_exit_code(&output, 2);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for needle in [
        "nasca demo",
        "nasca init",
        "nasca discover",
        "nasca next",
        "nasca submit",
        "nasca assemble",
        "nasca report",
        "nasca doctor",
        "nasca mcp",
        "nasca completions",
    ] {
        assert!(stderr.contains(needle), "missing {needle:?} in: {stderr}");
    }
    assert!(
        stderr.contains("https://vimanam.dev/nasca/quickstart/"),
        "{stderr}"
    );
}

#[test]
fn no_subcommand_with_json_still_emits_usage_error() {
    let output = run_args(["--json"]);
    assert_exit_code(&output, 2);
    assert!(output.stdout.is_empty());
    assert_eq!(parse_stderr_json(&output)["error"]["code"], "usage_error");
}

#[test]
fn init_and_discover_print_the_next_step() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo)]);
    assert_exit_code(&init, 0);
    let stdout = String::from_utf8_lossy(&init.stdout);
    assert!(stdout.contains("next: nasca discover"), "{stdout}");

    let discover = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("next: nasca next"), "{stdout}");
    assert!(stdout.contains("nasca mcp"), "{stdout}");

    // JSON output stays a pure payload: guidance is human-mode only.
    let json = run_args(["discover", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&json, 0);
    let payload = parse_stdout_json(&json);
    assert!(payload.get("tasks_total").is_some(), "{payload}");
}

#[test]
fn next_on_a_fresh_workspace_points_at_init_and_discover() {
    let (_dir, repo) = axum_repo();
    let output = run_args(["next", "--repo", repo_str(&repo)]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("no pending tasks"), "{stdout}");
    assert!(stdout.contains("nasca init"), "{stdout}");
    assert!(stdout.contains("nasca discover"), "{stdout}");
}

#[test]
fn discover_hint_follows_enqueued_task_kinds() {
    // No adapter work at all: point at register-route instead of `next`.
    let (_dir, empty) = write_repo(&[("README.md", "# no framework markers\n")]);
    let discover = run_args(["discover", "--repo", repo_str(&empty)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(stdout.contains("next: no tasks enqueued"), "{stdout}");
    assert!(stdout.contains("register-route"), "{stdout}");

    // Routes but no schemas: the hint must not send the user to `--kind schema`.
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_ROUTE_ONLY_SOURCE),
    ]);
    let discover = run_args(["discover", "--repo", repo_str(&repo)]);
    assert_exit_code(&discover, 0);
    let stdout = String::from_utf8_lossy(&discover.stdout);
    assert!(
        stdout.contains("next: nasca next --kind route --batch 1"),
        "{stdout}"
    );
}

#[test]
fn next_kind_filter_points_at_remaining_work() {
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_ROUTE_ONLY_SOURCE),
    ]);
    init_and_discover(&repo);
    let output = run_args(["next", "--repo", repo_str(&repo), "--kind", "schema"]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("no schema tasks pending"), "{stdout}");
    assert!(stdout.contains("1 route task remains"), "{stdout}");
    assert!(stdout.contains("nasca next --kind route"), "{stdout}");
}

#[test]
fn missing_submit_file_error_names_the_file() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);
    let missing = repo.join("does-not-exist.json");
    let output = run_args([
        "submit",
        repo_str(&missing),
        "--claim-id",
        "claim-1",
        "--repo",
        repo_str(&repo),
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let payload: Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stderr).trim()).expect("json error");
    assert_eq!(payload["error"]["code"], "io_error");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("message")
            .contains("does-not-exist.json")
    );
}

#[test]
fn submit_json_from_stdin_and_assemble_writes_outputs() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&next);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();
    let fragment = minimal_schema_fragment(AXUM_SOURCE);
    let fragment_text = serde_json::to_string(&fragment).expect("serialize fragment");

    let submit = run_args_with_stdin(
        &[
            "submit",
            "-",
            "--repo",
            repo_str(&repo),
            "--claim-id",
            &claim_id,
            "--json",
        ],
        &fragment_text,
    );
    let result = parse_stdout_json(&submit);
    assert_eq!(result["task_id"], "schema:RunSummary");
    assert_eq!(result["claim_id"], claim_id);
    assert_eq!(result["kind"], "schema");
    assert_eq!(result["target_key"], "RunSummary");
    assert_eq!(result["proposed"], 1);
    assert_eq!(result["kept"], 1);
    assert_eq!(result["dropped"], 0);
    assert!(
        result["lease_expires_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z')),
        "submit result missing lease_expires_at: {result}"
    );

    let assemble = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let assembled = parse_stdout_json(&assemble);
    let openapi_path = PathBuf::from(assembled["openapi_path"].as_str().expect("openapi_path"));
    let evidence_path = PathBuf::from(assembled["evidence_path"].as_str().expect("evidence_path"));
    let canonical_repo = fs::canonicalize(&repo).expect("canonicalize");
    assert_eq!(openapi_path, canonical_repo.join("openapi.yaml"));
    assert_eq!(evidence_path, canonical_repo.join("evidence.json"));
    assert!(openapi_path.is_file());
    assert!(evidence_path.is_file());
    assert_eq!(assembled["schemas"], 1);
    let yaml = assembled["yaml"].as_str().expect("yaml string");
    assert!(yaml.contains("3.1.0"), "{yaml}");
    assert!(yaml.contains("RunSummary"), "{yaml}");
    assert!(!yaml.contains("x-evidence"), "{yaml}");

    let inline = run_args([
        "assemble",
        "--repo",
        repo_str(&repo),
        "--inline-evidence",
        "--json",
    ]);
    let inline_result = parse_stdout_json(&inline);
    let inline_yaml = inline_result["yaml"].as_str().expect("inline yaml");
    assert!(inline_yaml.contains("x-evidence"), "{inline_yaml}");
    let written = fs::read_to_string(&openapi_path).expect("read written openapi.yaml");
    assert!(written.contains("x-evidence"), "{written}");
    let written_evidence = fs::read_to_string(&evidence_path).expect("read evidence.json");
    assert_eq!(
        written_evidence,
        inline_result["evidence_json"]
            .as_str()
            .expect("evidence json")
    );

    let human = run_args(["assemble", "--repo", repo_str(&repo)]);
    assert_exit_code(&human, 0);
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("openapi:"), "{stdout}");
    assert!(stdout.contains("evidence:"), "{stdout}");
}

#[test]
fn submit_from_file_with_invalid_fragment_errors_json_exit_1() {
    let (_dir, repo) = axum_repo();
    init_and_discover(&repo);

    let next = run_args(["next", "--repo", repo_str(&repo), "--json"]);
    let batch = parse_stdout_json(&next);
    let claim_id = batch["claim_id"].as_str().expect("claim id").to_owned();

    let fragment_path = repo.join("bad-fragment.json");
    fs::write(&fragment_path, r#"{"kind":"schema"}"#).expect("write invalid fragment");

    let output = run_args([
        "submit",
        fragment_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "json_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty())
    );

    // A valid JSON fragment that fails contract validation is a payload error.
    let bad_contract_path = repo.join("bad-contract.json");
    fs::write(
        &bad_contract_path,
        serde_json::json!({
            "kind": "schema",
            "task_id": "schema:Other",
            "name": "RunSummary",
            "source_kind": "deterministic_static",
            "citation": citation_json(AXUM_SOURCE, "src/server.rs", "pub struct RunSummary {"),
            "properties": {},
        })
        .to_string(),
    )
    .expect("write contract-invalid fragment");
    let output = run_args([
        "submit",
        bad_contract_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "payload_error");

    let human = run_args([
        "submit",
        bad_contract_path.to_str().expect("utf8 path"),
        "--repo",
        repo_str(&repo),
        "--claim-id",
        &claim_id,
    ]);
    assert_exit_code(&human, 1);
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");
}

#[test]
fn runtime_errors_exit_1_with_json_or_human_stderr() {
    let missing = tempdir().expect("tempdir").path().join("does-not-exist");
    let output = run_args(["init", missing.to_str().expect("utf8"), "--json"]);
    assert_exit_code(&output, 1);
    assert!(output.stdout.is_empty());
    let error = parse_stderr_json(&output);
    assert_eq!(error["error"]["code"], "io_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty())
    );

    let human = run_args(["init", missing.to_str().expect("utf8")]);
    assert_exit_code(&human, 1);
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");

    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let bad_glob = run_args([
        "discover",
        "--repo",
        repo_str(&repo),
        "--include",
        "   ",
        "--json",
    ]);
    assert_exit_code(&bad_glob, 1);
    let error = parse_stderr_json(&bad_glob);
    assert_eq!(error["error"]["code"], "invalid_glob_pattern");
}

#[test]
fn assemble_empty_workspace_writes_valid_files() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);

    let output = run_args(["assemble", "--repo", repo_str(&repo), "--json"]);
    let result = parse_stdout_json(&output);
    assert_eq!(result["paths"], 0);
    assert_eq!(result["routes"], 0);
    assert_eq!(result["schemas"], 0);
    assert!(repo.join("openapi.yaml").is_file());
    assert!(repo.join("evidence.json").is_file());
}
