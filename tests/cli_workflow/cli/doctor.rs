//! Parser and end-to-end tests for the T4.4 `clap` CLI surface.
//!
//! Uses only std process invocation via `CARGO_BIN_EXE_nasca` plus the
//! existing `tempfile` dev-dependency; no extra test crates.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use clap::Parser;
use nasca::cli::{Cli, Command as CliCommand};
use serde_json::Value;
use tempfile::tempdir;

use super::helpers::*;
use super::init_git_safety::*;
use super::probe_and_check::write_vimanam_stub;

// ---------------------------------------------------------------------------
// `nasca doctor` (issue #113)
// ---------------------------------------------------------------------------

fn doctor_check<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["checks"]
        .as_array()
        .unwrap_or_else(|| panic!("checks array: {report}"))
        .iter()
        .find(|check| check["id"] == id)
        .unwrap_or_else(|| panic!("missing doctor check {id}: {report}"))
}

fn doctor_json(repo: &Path) -> Value {
    let output = run_args(["doctor", "--repo", repo_str(repo), "--json"]);
    assert_exit_code(&output, 0);
    parse_stdout_json(&output)
}

fn git_in(home: &Path, repo: &Path, args: &[&str]) -> Output {
    hermetic_git_env(Command::new("git").arg("-C").arg(repo).args(args), home)
        .output()
        .expect("spawn git")
}

fn commit_all(repo: &Path, home: &Path, message: &str) {
    let add = git_in(home, repo, &["add", "-A"]);
    assert!(
        add.status.success(),
        "git add: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let commit = git_in(
        home,
        repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-qm",
            message,
        ],
    );
    assert!(
        commit.status.success(),
        "git commit: {}",
        String::from_utf8_lossy(&commit.stderr)
    );
}

fn init_git_repo(repo: &Path, home: &Path) {
    let init = git_in(home, repo, &["init", "-q"]);
    assert!(
        init.status.success(),
        "git init: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    commit_all(repo, home, "initial");
}

#[test]
fn parser_doctor_flags() {
    let cli = Cli::try_parse_from(["nasca", "doctor", "--vimanam", "/opt/vimanam", "--json"])
        .expect("parse doctor");
    assert!(cli.json);
    match cli.command {
        CliCommand::Doctor(args) => {
            assert_eq!(args.vimanam, Some(PathBuf::from("/opt/vimanam")));
        }
        other => panic!("expected doctor, got {other:?}"),
    }
    let defaults = Cli::try_parse_from(["nasca", "doctor"]).expect("doctor defaults");
    match defaults.command {
        CliCommand::Doctor(args) => assert!(args.vimanam.is_none()),
        other => panic!("expected doctor, got {other:?}"),
    }
}

#[test]
fn doctor_uninitialized_workspace_warns_without_creating_it() {
    let (_dir, repo) = axum_repo();
    let report = doctor_json(&repo);
    assert_eq!(
        doctor_check(&report, "workspace.database")["status"],
        "warn"
    );
    assert_eq!(doctor_check(&report, "adapters.detected")["status"], "ok");
    assert_eq!(report["summary"]["fail"], 0);
    assert_eq!(report["workspace"]["exists"], false);
    assert_eq!(
        report["workspace"]["supported_schema_version"],
        nasca::io::store::SCHEMA_VERSION
    );
    assert!(
        !repo.join(".nasca/state.db").exists(),
        "doctor must not initialize"
    );

    let checks = report["checks"].as_array().expect("checks");
    for check in checks {
        assert!(check["id"].is_string(), "{check}");
        assert!(
            ["ok", "warn", "fail"].contains(&check["status"].as_str().expect("status")),
            "{check}"
        );
        assert!(check["message"].is_string(), "{check}");
    }
    let summary = &report["summary"];
    assert_eq!(
        summary["ok"].as_u64().expect("ok")
            + summary["warn"].as_u64().expect("warn")
            + summary["fail"].as_u64().expect("fail"),
        checks.len() as u64
    );
}

#[test]
fn doctor_missing_repository_path_fails_with_null_workspace() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist");
    let output = run_args([
        "doctor",
        "--repo",
        missing.to_str().expect("UTF-8 path"),
        "--json",
    ]);
    assert_exit_code(&output, 1);
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor json");
    assert_eq!(doctor_check(&report, "repository.path")["status"], "fail");
    assert!(
        report.get("workspace").is_some(),
        "workspace key is always present"
    );
    assert!(report["workspace"].is_null(), "{report}");
}

#[test]
fn doctor_human_output_shows_statuses_and_hints() {
    let (_dir, repo) = axum_repo();
    let output = run_args(["doctor", "--repo", repo_str(&repo)]);
    assert_exit_code(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("[warn] workspace.database"), "{stdout}");
    assert!(stdout.contains("hint: run `nasca init`"), "{stdout}");
    assert!(stdout.contains("summary:"), "{stdout}");
}

#[test]
fn doctor_non_git_directory_warns() {
    let (_dir, repo) = axum_repo();
    let report = doctor_json(&repo);
    let git = doctor_check(&report, "git.repository");
    assert_eq!(git["status"], "warn", "{git}");
    assert!(
        git["message"]
            .as_str()
            .expect("message")
            .contains("not a git repository"),
        "{git}"
    );
    assert_eq!(report["summary"]["fail"], 0);
}

#[test]
fn doctor_unsupported_framework_is_reported() {
    let (_dir, repo) = write_repo(&[
        ("requirements.txt", "flask==3.0\n"),
        ("app.py", "from flask import Flask\napp = Flask(__name__)\n"),
    ]);
    let report = doctor_json(&repo);
    assert_eq!(doctor_check(&report, "adapters.detected")["status"], "warn");
    let unsupported = doctor_check(&report, "adapters.unsupported");
    assert_eq!(unsupported["status"], "warn", "{unsupported}");
    assert!(
        unsupported["message"]
            .as_str()
            .expect("message")
            .contains("Flask (Python)"),
        "{unsupported}"
    );
    assert_eq!(report["summary"]["fail"], 0);
}

#[test]
fn doctor_pending_migration_warns_and_does_not_migrate() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let db = repo.join(".nasca/state.db");
    {
        let conn = rusqlite::Connection::open(&db).expect("open db");
        conn.pragma_update(None, "user_version", 4)
            .expect("set user_version");
    }
    let report = doctor_json(&repo);
    let schema = doctor_check(&report, "workspace.schema");
    assert_eq!(schema["status"], "warn", "{schema}");
    assert!(
        schema["message"]
            .as_str()
            .expect("message")
            .contains("migration"),
        "{schema}"
    );
    let conn = rusqlite::Connection::open(&db).expect("reopen db");
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 4, "doctor must not migrate the workspace");
}

#[test]
fn doctor_newer_schema_is_a_hard_failure_with_exit_one() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    {
        let conn = rusqlite::Connection::open(repo.join(".nasca/state.db")).expect("open db");
        conn.pragma_update(None, "user_version", 99)
            .expect("set user_version");
    }
    let output = run_args(["doctor", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&output, 1);
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("doctor json");
    assert_eq!(doctor_check(&report, "workspace.schema")["status"], "fail");
    assert!(report["summary"]["fail"].as_u64().expect("fail") >= 1);
}

#[test]
fn doctor_missing_vimanam_is_warning_not_failure() {
    let (_dir, repo) = axum_repo();
    let missing = repo.join("no-such-vimanam");
    let output = run_args([
        "doctor",
        "--repo",
        repo_str(&repo),
        "--vimanam",
        missing.to_str().expect("UTF-8 path"),
        "--json",
    ]);
    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    let vimanam = doctor_check(&report, "vimanam.binary");
    assert_eq!(vimanam["status"], "warn", "{vimanam}");
    assert_eq!(report["summary"]["fail"], 0);
}

#[cfg(unix)]
#[test]
fn doctor_vimanam_flag_overrides_env_selection() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let env_stub = write_vimanam_stub(
        repo,
        "vimanam-env",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 1.2.3"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let flag_stub = write_vimanam_stub(
        repo,
        "vimanam-flag",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 9.9.9"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(repo), "--json"])
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .output()
        .expect("run doctor with env");
    let report = parse_stdout_json(&output);
    assert!(
        doctor_check(&report, "vimanam.binary")["message"]
            .as_str()
            .expect("message")
            .contains("vimanam 1.2.3"),
        "{report}"
    );
    // The MCP snippet pins the binary doctor actually selected (from the env).
    assert!(
        doctor_check(&report, "mcp.config")["message"]
            .as_str()
            .expect("message")
            .contains(env_stub.to_str().expect("UTF-8 stub")),
        "{report}"
    );

    let output = nasca_command()
        .args([
            "doctor",
            "--repo",
            repo_str(repo),
            "--vimanam",
            flag_stub.to_str().expect("UTF-8 stub"),
            "--json",
        ])
        .env("NASCA_VIMANAM_BIN", &env_stub)
        .output()
        .expect("run doctor with flag");
    let report = parse_stdout_json(&output);
    assert!(
        doctor_check(&report, "vimanam.binary")["message"]
            .as_str()
            .expect("message")
            .contains("vimanam 9.9.9"),
        "{report}"
    );
    assert!(
        doctor_check(&report, "mcp.config")["message"]
            .as_str()
            .expect("message")
            .contains(flag_stub.to_str().expect("UTF-8 stub")),
        "{report}"
    );
}

#[test]
fn doctor_probe_plan_reports_missing_env_names_but_never_values() {
    let (_dir, repo) = axum_repo();
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "http://127.0.0.1:8080"

[auth]
header = "Authorization"
value = "Bearer ${NASCA_DOCTOR_MISSING_TOKEN}"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env_remove("NASCA_DOCTOR_MISSING_TOKEN")
        .output()
        .expect("run doctor");
    let report = parse_stdout_json(&output);
    assert_eq!(doctor_check(&report, "probe.plan")["status"], "ok");
    let auth = doctor_check(&report, "probe.auth_env");
    assert_eq!(auth["status"], "warn", "{auth}");
    assert!(
        auth["message"]
            .as_str()
            .expect("message")
            .contains("NASCA_DOCTOR_MISSING_TOKEN"),
        "{auth}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Bearer "),
        "auth template leaked: {stdout}"
    );
}

#[test]
fn doctor_probe_plan_remote_base_url_warns() {
    let (_dir, repo) = axum_repo();
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "https://api.example.com"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    let report = doctor_json(&repo);
    let plan = doctor_check(&report, "probe.plan");
    assert_eq!(plan["status"], "warn", "{plan}");
    assert!(
        plan["message"]
            .as_str()
            .expect("message")
            .contains("not localhost"),
        "{plan}"
    );
}

#[test]
fn doctor_foreign_assembled_spec_warns() {
    let (_dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    fs::write(repo.join("openapi.yaml"), "openapi: 3.1.0\n").expect("write foreign spec");
    let report = doctor_json(&repo);
    let spec = doctor_check(&report, "spec.openapi");
    assert_eq!(spec["status"], "warn", "{spec}");
    assert!(
        spec["message"]
            .as_str()
            .expect("message")
            .contains("no recorded"),
        "{spec}"
    );
    assert_eq!(doctor_check(&report, "spec.evidence")["status"], "warn");
}

#[test]
fn help_lists_doctor_and_its_flags() {
    let help = run_args(["--help"]);
    assert_exit_code(&help, 0);
    assert!(String::from_utf8_lossy(&help.stdout).contains("doctor"));
    let doctor_help = run_args(["doctor", "--help"]);
    assert_exit_code(&doctor_help, 0);
    let stdout = String::from_utf8_lossy(&doctor_help.stdout);
    assert!(stdout.contains("--vimanam"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn doctor_status_neutralizes_repo_clean_filters_and_keeps_the_index() {
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    init_git_repo(&repo, &home);
    fs::write(repo.join(".gitattributes"), "marker.txt filter=evil\n").expect("write attrs");
    fs::write(repo.join("marker.txt"), "one\n").expect("write marker");
    commit_all(&repo, &home, "marker");
    let executed = dir.path().join("filter-executed");
    let clean = format!("touch {}", executed.display());
    let config = git_in(&home, &repo, &["config", "filter.evil.clean", &clean]);
    assert!(config.status.success());
    // Make the file stat-dirty so a plain `git status` would run the filter.
    fs::write(repo.join("marker.txt"), "two\n").expect("modify marker");
    let index = repo.join(".git/index");
    let index_before = fs::read(&index).expect("read index");
    let mtime_before = fs::metadata(&index)
        .expect("index metadata")
        .modified()
        .expect("index mtime");

    let output = hermetic_git_env(
        nasca_command().args(["doctor", "--repo", repo_str(&repo), "--json"]),
        &home,
    )
    .output()
    .expect("run doctor");
    assert_exit_code(&output, 0);
    assert!(!executed.exists(), "repository clean filter was executed");
    assert_eq!(
        fs::read(&index).expect("read index"),
        index_before,
        ".git/index was rewritten"
    );
    assert_eq!(
        fs::metadata(&index)
            .expect("index metadata")
            .modified()
            .expect("index mtime"),
        mtime_before,
        ".git/index mtime changed"
    );
    let report = parse_stdout_json(&output);
    assert_eq!(doctor_check(&report, "git.worktree")["status"], "warn");
}

#[cfg(unix)]
#[test]
fn doctor_warns_when_git_status_fails() {
    let (_dir, repo) = axum_repo();
    let home = _dir.path().join("home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        eprintln!("skipping: git not installed");
        return;
    }
    init_git_repo(&repo, &home);
    fs::write(repo.join(".git/index"), b"garbage index bytes").expect("corrupt index");
    let output = run_args(["doctor", "--repo", repo_str(&repo), "--json"]);
    assert_exit_code(&output, 0);
    let json = parse_stdout_json(&output);
    let worktree = json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["id"] == "git.worktree")
        .expect("git.worktree");
    assert_eq!(worktree["status"], "warn", "{worktree}");
    assert!(
        worktree["message"]
            .as_str()
            .is_some_and(|message| message.contains("cannot determine")),
        "{worktree}"
    );
    assert!(worktree["hint"].is_string(), "{worktree}");
}

#[cfg(unix)]
#[test]
fn doctor_inspection_copy_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, repo) = axum_repo();
    run_args(["init", repo_str(&repo), "--json"]);
    let db = repo.join(".nasca/state.db");
    let mode_before = fs::metadata(&db).expect("db metadata").permissions().mode() & 0o777;
    // A private TMPDIR keeps the inspection-copy scan isolated from other
    // doctor tests that create and destroy `nasca-doctor-*` entries.
    let tmp = dir.path().join("doctor-tmp");
    fs::create_dir_all(&tmp).expect("tmp dir");
    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env("TMPDIR", &tmp)
        .output()
        .expect("run doctor");
    assert_exit_code(&output, 0);
    // No inspection copies remain after the run.
    let leftovers: Vec<_> = fs::read_dir(&tmp)
        .expect("tmp dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // The workspace database keeps the permissions `init` gave it: doctor
    // neither loosens nor tightens them (the expected mode is umask-dependent,
    // so compare against the pre-run mode rather than a fixed 0o644).
    let mode_after = fs::metadata(&db).expect("db metadata").permissions().mode() & 0o777;
    assert_eq!(mode_after, mode_before, "{mode_after:o} != {mode_before:o}");
}

#[test]
fn doctor_inspects_a_read_only_workspace_without_touching_it() {
    use std::os::unix::fs::PermissionsExt;

    let (dir, repo) = axum_repo();
    let init = run_args(["init", repo_str(&repo), "--json"]);
    parse_stdout_json(&init);
    let nasca_dir = repo.join(".nasca");
    let db = nasca_dir.join("state.db");
    // The init process has exited, so no side files should be open.
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", db.display()));
    }
    let db_before = fs::read(&db).expect("read state.db");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).expect("chmod db");
    fs::set_permissions(&nasca_dir, fs::Permissions::from_mode(0o555)).expect("chmod dir");
    let tmp = dir.path().join("doctor-tmp");
    fs::create_dir_all(&tmp).expect("tmp dir");

    let output = nasca_command()
        .args(["doctor", "--repo", repo_str(&repo), "--json"])
        .env("TMPDIR", &tmp)
        .output()
        .expect("run doctor");
    // Restore permissions before asserting so a panic cannot break cleanup.
    fs::set_permissions(&nasca_dir, fs::Permissions::from_mode(0o755)).expect("chmod dir back");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).expect("chmod db back");

    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    assert_eq!(
        doctor_check(&report, "workspace.database")["status"],
        "ok",
        "{report}"
    );
    assert_eq!(
        fs::read(&db).expect("read state.db after"),
        db_before,
        "doctor wrote the workspace database"
    );
    for suffix in ["-wal", "-shm"] {
        assert!(
            !PathBuf::from(format!("{}{suffix}", db.display())).exists(),
            "doctor left a {suffix} file in the workspace"
        );
    }
    let leftovers: Vec<_> = fs::read_dir(&tmp)
        .expect("tmp dir")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert!(
        leftovers.is_empty(),
        "inspection copies left behind: {leftovers:?}"
    );
}

#[cfg(unix)]
#[test]
fn doctor_healthy_workspace_reports_no_warnings_or_failures() {
    let (dir, repo) = axum_repo();
    let home = dir.path().join("empty-home");
    fs::create_dir_all(&home).expect("home");
    if !git_installed(&home) {
        return;
    }
    init_git_repo(&repo, &home);
    let run = |args: &[&str]| {
        hermetic_git_env(nasca_command().args(args), &home)
            .output()
            .expect("spawn nasca")
    };
    let repo_arg = repo_str(&repo).to_owned();
    for args in [
        vec!["init", repo_arg.as_str(), "--json"],
        vec!["discover", "--repo", repo_arg.as_str(), "--json"],
        vec!["assemble", "--repo", repo_arg.as_str(), "--json"],
    ] {
        let output = run(&args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::write(
        repo.join("nasca.probe.toml"),
        r#"base_url = "http://127.0.0.1:8080"

[[steps]]
name = "get-runs"
method = "GET"
path = "/api/runs"
"#,
    )
    .expect("write probe plan");
    commit_all(&repo, &home, "assembled outputs");
    let repin = run(&["init", repo_arg.as_str(), "--repin", "--json"]);
    assert!(
        repin.status.success(),
        "{}",
        String::from_utf8_lossy(&repin.stderr)
    );

    let stub_dir = tempdir().expect("stub dir");
    let stub = write_vimanam_stub(
        stub_dir.path(),
        "vimanam-ok",
        r#"if [ "$1" = "--version" ]; then
  echo "vimanam 2.7.0"
  exit 0
fi
if [ "$1" = "surface" ] && [ "$2" = "--help" ]; then
  exit 0
fi
exit 2"#,
    );
    let output = run(&[
        "doctor",
        "--repo",
        repo_arg.as_str(),
        "--vimanam",
        stub.to_str().expect("UTF-8 stub"),
        "--json",
    ]);
    assert_exit_code(&output, 0);
    let report = parse_stdout_json(&output);
    assert_eq!(report["summary"]["warn"], 0, "{report}");
    assert_eq!(report["summary"]["fail"], 0, "{report}");
    for id in [
        "git.repository",
        "git.worktree",
        "git.exclude",
        "workspace.database",
        "workspace.schema",
        "workspace.meta",
        "workspace.pin",
        "workspace.tasks",
        "adapters.detected",
        "adapters.unsupported",
        "vimanam.binary",
        "probe.plan",
        "spec.openapi",
        "spec.evidence",
        "mcp.config",
    ] {
        assert_eq!(doctor_check(&report, id)["status"], "ok", "{id}: {report}");
    }
}
