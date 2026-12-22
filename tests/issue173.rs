//! Regression tests for issue #173: opt-in per-claim errors for
//! `nasca verify-citations`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const USERS_SOURCE: &str = "fn users() {\n    let id = 42;\n}\n";

struct Fixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
}

fn hermetic_git(command: &mut Command, dir: &Path) {
    let home = dir.join("git-home-does-not-exist");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", dir)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"));
}

fn git(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .stdin(std::process::Stdio::null());
    hermetic_git(&mut command, repo);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write_str(repo: &Path, rel: &str, content: &str) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture file");
}

fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn fixture() -> Fixture {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    write_str(&repo, "src/users.rs", USERS_SOURCE);
    git(&repo, &["init", "-q"]);
    commit_all(&repo, "base");
    Fixture { _dir: dir, repo }
}

fn write_claims(dir: &Path, claims: &Value) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(
        &path,
        serde_json::to_vec_pretty(claims).expect("serialize claims"),
    )
    .expect("write claims");
    path
}

fn write_raw_claims(dir: &Path, raw: &str) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(&path, raw).expect("write raw claims");
    path
}

fn claim(id: &str, file: &str, start: u32, end: u32, snippet: &str) -> Value {
    json!({
        "id": id,
        "file": file,
        "start_line": start,
        "end_line": end,
        "snippet": snippet,
    })
}

fn run_claims(repo: &Path, claims: &Path, rev: Option<&str>, extra: &[&str], json: bool) -> Output {
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, repo);
    command
        .current_dir(repo)
        .arg("verify-citations")
        .arg(claims);
    if let Some(rev) = rev {
        command.args(["--rev", rev]);
    }
    command.args(extra);
    if json {
        command.arg("--json");
    }
    command.output().expect("spawn nasca")
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "unexpected exit code; stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn parse_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn parse_stderr(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): stderr {}, stdout {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[test]
fn default_mode_still_rejects_first_bad_claim_and_keeps_output_shape() {
    let fixture = fixture();
    let claims = json!([
        claim("good", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("dot", "./src/users.rs", 2, 2, "    let id = 42;"),
        claim("good-2", "src/users.rs", 2, 2, "    let id = 42;"),
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &path, Some("HEAD"), &[], true);
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_input");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(message.contains("index 1"), "{message}");
    assert!(message.contains("./src/users.rs"), "{message}");

    // Valid default runs keep their old result and summary keys.
    let ok = write_claims(
        fixture._dir.path(),
        &json!([claim("good", "src/users.rs", 2, 2, "    let id = 42;")]),
    );
    let output = run_claims(&fixture.repo, &ok, Some("HEAD"), &[], true);
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert!(report["results"][0].get("index").is_none());
    assert!(
        report["summary"]["by_reason"].get("invalidClaim").is_none(),
        "{report}"
    );
}

#[test]
fn per_claim_errors_reports_every_bad_claim_in_one_run() {
    let fixture = fixture();
    let claims = json!([
        claim("good", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("dot", "./src/users.rs", 2, 2, "    let id = 42;"),
        claim("absolute", "/etc/passwd", 1, 1, "root"),
        {
            "id": "unknown-field",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;",
            "note": "agent note"
        },
        {
            "id": "missing-end",
            "file": "src/users.rs",
            "start_line": 2,
            "snippet": "    let id = 42;"
        },
        {
            "id": "string-line",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": "2",
            "snippet": "    let id = 42;"
        },
        claim("empty-snippet", "src/users.rs", 2, 2, ""),
        claim("dup", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("dup", "src/users.rs", 2, 2, "    let id = 42;"),
        {
            "id": "bad-rev",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;",
            "rev": "no-such-ref"
        },
        {
            "id": 123,
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;"
        },
        {
            "id": "bad-symbols",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "symbols": ["not valid"]
        },
        {
            "id": "missing-snippet-symbols",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2
        },
        {
            "id": "bad-symbols-type",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "symbols": "InSpan"
        },
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 14);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["index"], index, "{result}");
    }
    assert_eq!(results[0]["id"], "good");
    assert_eq!(results[0]["valid"], true);
    for result in &results[1..] {
        assert_eq!(result["valid"], false, "{result}");
        assert_eq!(result["reason"], "invalidClaim", "{result}");
        assert!(
            result["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty()),
            "{result}"
        );
    }
    assert_eq!(results[1]["id"], "dot");
    assert_eq!(results[2]["id"], "absolute");
    assert_eq!(results[3]["id"], "unknown-field");
    assert_eq!(results[4]["id"], "missing-end");
    assert_eq!(results[5]["id"], "string-line");
    assert_eq!(results[6]["id"], "empty-snippet");
    assert_eq!(results[7]["id"], "dup");
    assert_eq!(results[8]["id"], "dup");
    assert_eq!(results[7]["reason"], "invalidClaim");
    assert_eq!(results[8]["reason"], "invalidClaim");
    assert_eq!(results[9]["id"], "bad-rev");
    assert!(
        results[9]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("no-such-ref"))
    );
    assert!(
        results[10].get("id").is_none(),
        "non-string id is omitted: {}",
        results[10]
    );
    assert_eq!(results[11]["id"], "bad-symbols");
    assert_eq!(results[12]["id"], "missing-snippet-symbols");
    assert_eq!(results[13]["id"], "bad-symbols-type");

    assert_eq!(report["summary"]["checked"], 14);
    assert_eq!(report["summary"]["valid"], 1);
    assert_eq!(report["summary"]["failed"], 13);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 13);
    assert_eq!(report["exit_code"], 1);
}

#[test]
fn per_claim_errors_handle_bad_per_claim_revs_and_missing_effective_rev() {
    let fixture = fixture();
    let mut short_option = claim("option", "src/users.rs", 2, 2, "    let id = 42;");
    short_option["rev"] = json!("-HEAD");
    let mut unknown = claim("unknown", "src/users.rs", 2, 2, "    let id = 42;");
    unknown["rev"] = json!("no-such-ref");
    let mut empty = claim("empty", "src/users.rs", 2, 2, "    let id = 42;");
    empty["rev"] = json!("");
    let claims = json!([
        claim("good", "src/users.rs", 2, 2, "    let id = 42;"),
        short_option,
        unknown,
        empty
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results[0]["valid"], true);
    for (index, result) in results.iter().enumerate().skip(1) {
        assert_eq!(result["index"], index);
        assert_eq!(result["reason"], "invalidClaim", "{result}");
        assert!(result["detail"].is_string(), "{result}");
    }
    assert_eq!(results[1]["rev"], "-HEAD");
    assert_eq!(results[2]["rev"], "no-such-ref");
    assert!(
        results[3].get("rev").is_none(),
        "empty rev must be omitted, not fall back to --rev: {}",
        results[3]
    );
    assert_eq!(report["summary"]["valid"], 1);
    assert_eq!(report["summary"]["failed"], 3);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 3);

    // A claim with no effective revision is also per-claim invalid when no
    // default --rev is supplied, while a sibling with its own rev still runs.
    let mut own_rev = claim("own-rev", "src/users.rs", 2, 2, "    let id = 42;");
    own_rev["rev"] = json!("HEAD");
    let claims = json!([
        claim("no-rev", "src/users.rs", 2, 2, "    let id = 42;"),
        own_rev
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &path, None, &["--per-claim-errors"], true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["reason"], "invalidClaim");
    assert!(report["results"][0].get("rev").is_none());
    assert_eq!(report["results"][1]["valid"], true);
    assert_eq!(report["summary"]["valid"], 1);
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 1);
}

#[test]
fn duplicate_json_object_keys_reject_default_and_become_per_claim_invalid_claim() {
    let fixture = fixture();
    let raw = r#"[
        {"id":"good","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;"},
        {"id":"dup-key","id":"other","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;"}
    ]"#;
    let path = write_raw_claims(fixture._dir.path(), raw);
    let default_output = run_claims(&fixture.repo, &path, Some("HEAD"), &[], true);
    assert_exit(&default_output, 2);
    assert!(default_output.stdout.is_empty());
    let error = parse_stderr(&default_output);
    assert_eq!(error["error"]["code"], "invalid_input", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("duplicate field")),
        "{error}"
    );

    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["index"], 0);
    assert_eq!(results[0]["valid"], true);
    assert_eq!(results[1]["index"], 1);
    assert_eq!(results[1]["valid"], false);
    assert_eq!(results[1]["reason"], "invalidClaim");
    assert!(
        results[1]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("duplicate field")),
        "{}",
        results[1]
    );
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 1);
}

#[test]
fn non_object_array_elements_are_per_claim_invalid_claims() {
    let fixture = fixture();
    let raw = r#"[42,"text",null,[],true,{"id":"good","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;"}]"#;
    let path = write_raw_claims(fixture._dir.path(), raw);
    let default_output = run_claims(&fixture.repo, &path, Some("HEAD"), &[], true);
    assert_exit(&default_output, 2);
    assert!(default_output.stdout.is_empty());

    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 6);
    for (index, result) in results.iter().enumerate().take(5) {
        assert_eq!(result["index"], index);
        assert_eq!(result["valid"], false);
        assert_eq!(result["reason"], "invalidClaim");
        assert!(result.get("id").is_none(), "{result}");
    }
    assert_eq!(results[5]["index"], 5);
    assert_eq!(results[5]["valid"], true);
    assert_eq!(report["summary"]["valid"], 1);
    assert_eq!(report["summary"]["failed"], 5);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 5);
}

#[test]
fn per_claim_invalid_results_omit_empty_id_file_and_rev() {
    let fixture = fixture();
    let claims = json!([
        {
            "id": "",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;"
        },
        {
            "id": "empty-file",
            "file": "",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;"
        },
        {
            "id": "empty-rev",
            "file": "src/users.rs",
            "start_line": 2,
            "end_line": 2,
            "snippet": "    let id = 42;",
            "rev": ""
        }
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert!(results[0].get("id").is_none(), "{}", results[0]);
    assert_eq!(results[0]["file"], "src/users.rs");
    assert_eq!(results[0]["rev"], "HEAD");
    assert_eq!(results[1]["id"], "empty-file");
    assert!(results[1].get("file").is_none(), "{}", results[1]);
    assert_eq!(results[1]["rev"], "HEAD");
    assert_eq!(results[2]["id"], "empty-rev");
    assert_eq!(results[2]["file"], "src/users.rs");
    assert!(results[2].get("rev").is_none(), "{}", results[2]);
    assert_eq!(report["summary"]["failed"], 3);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 3);
}

#[test]
fn per_claim_errors_human_output_escapes_detail_control_characters() {
    let fixture = fixture();
    let raw = r#"[{"id":"bad","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;","note\nresult: pass (exit 0)\u001b[31m":1}]"#;
    let path = write_raw_claims(fixture._dir.path(), raw);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        false,
    );
    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("invalidClaim"), "{text}");
    assert!(
        text.contains("note\\nresult: pass (exit 0)\\u{1b}[31m"),
        "detail control characters must be escaped: {text}"
    );
    assert!(
        !text.lines().any(|line| line == "result: pass (exit 0)"),
        "detail must not spoof a result line: {text}"
    );
    assert!(text.contains("result: fail (exit 1)"), "{text}");
}

#[test]
fn per_claim_errors_all_valid_run_still_reports_index_and_zero_invalid_claim() {
    let fixture = fixture();
    let claims = json!([
        claim("one", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("two", "src/users.rs", 2, 2, "    let id = 42;")
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["index"], index);
        assert_eq!(result["valid"], true);
        assert!(result.get("reason").is_none());
    }
    assert_eq!(report["summary"]["checked"], 2);
    assert_eq!(report["summary"]["valid"], 2);
    assert_eq!(report["summary"]["failed"], 0);
    assert_eq!(report["summary"]["by_reason"]["invalidClaim"], 0);
    assert_eq!(report["exit_code"], 0);
}

#[test]
fn per_claim_errors_still_reject_list_level_bad_input() {
    let fixture = fixture();
    let cases = [
        ("invalid JSON", "{", "invalid_input"),
        ("top-level object", "{}", "invalid_input"),
        ("top-level string", "\"claims\"", "invalid_input"),
        ("top-level null", "null", "invalid_input"),
        ("empty array", "[]", "invalid_input"),
        ("empty file", "", "invalid_input"),
    ];
    for (name, raw, expected_code) in cases {
        let path = write_raw_claims(fixture._dir.path(), raw);
        let output = run_claims(
            &fixture.repo,
            &path,
            Some("HEAD"),
            &["--per-claim-errors"],
            true,
        );
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty(), "{name}: stdout must stay empty");
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], expected_code,
            "{name}: unexpected error envelope {error}"
        );
    }

    let path = write_claims(
        fixture._dir.path(),
        &json!([claim("good", "src/users.rs", 2, 2, "    let id = 42;")]),
    );
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("no-such-ref"),
        &["--per-claim-errors"],
        true,
    );
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_git_ref", "{error}");

    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &[
            "--per-claim-errors",
            "--relocate-across-files",
            "--from",
            "no-such-ref",
        ],
        true,
    );
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_git_ref", "{error}");
}

#[test]
fn per_claim_errors_human_output_names_invalid_claims() {
    let fixture = fixture();
    let claims = json!([
        claim("good", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("dot", "./src/users.rs", 2, 2, "    let id = 42;"),
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some("HEAD"),
        &["--per-claim-errors"],
        false,
    );
    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("checked citations: 2"), "{text}");
    assert!(text.contains("valid: 1"), "{text}");
    assert!(text.contains("failed: 1"), "{text}");
    assert!(text.contains("invalidClaim"), "{text}");
    assert!(text.contains("[1] dot"), "{text}");
    assert!(text.contains("result: fail (exit 1)"), "{text}");
}

#[cfg(unix)]
#[test]
fn per_claim_errors_never_read_unsafe_paths() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    write_str(fixture._dir.path(), "outside.txt", "secret\n");
    let bin = fixture._dir.path().join("logged-bin");
    fs::create_dir_all(&bin).expect("wrapper bin");
    let wrapper = bin.join("git");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
{
    printf 'call'
    for arg in "$@"; do
        printf ' %s' "$arg"
    done
    printf '\n'
} >> "$NASCA_TEST_GIT_LOG"
exec "$NASCA_TEST_REAL_GIT" "$@"
"#,
    )
    .expect("write git wrapper");
    let mut permissions = fs::metadata(&wrapper)
        .expect("wrapper metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).expect("chmod git wrapper");
    let log = fixture._dir.path().join("git-invocations.log");
    fs::write(&log, "").expect("create git log");
    let real_git = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git"))
        .find(|path| {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .expect("real git on PATH");

    let claims = json!([
        claim("unsafe", "../outside.txt", 1, 1, "secret"),
        claim("absolute", "/etc/passwd", 1, 1, "root"),
        claim("good", "src/users.rs", 2, 2, "    let id = 42;"),
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, fixture._dir.path());
    let output = command
        .current_dir(&fixture.repo)
        .env("PATH", &bin)
        .env("NASCA_TEST_REAL_GIT", real_git)
        .env("NASCA_TEST_GIT_LOG", &log)
        .arg("verify-citations")
        .arg(&path)
        .args(["--rev", "HEAD", "--per-claim-errors", "--json"])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["reason"], "invalidClaim");
    assert_eq!(report["results"][1]["reason"], "invalidClaim");
    assert_eq!(report["results"][2]["valid"], true);
    let invocations = fs::read_to_string(&log).expect("read git log");
    assert!(
        !invocations.contains("outside.txt") && !invocations.contains("/etc/passwd"),
        "unsafe paths must never reach git: {invocations}"
    );
}
