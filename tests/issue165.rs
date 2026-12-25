//! Integration tests for issue #165: `nasca verify-citations` checks a JSON
//! list of citations against git commits without a spec, adapter, or
//! `.nasca/` workspace.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, SchemaTaskInput, build_schema_task};
use nasca::core::citation::SourceKind;
use nasca::core::fragment::{Citation, DraftFragment, SchemaFragment};
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const USERS_SOURCE: &str = "fn users() {\n    let id = 42;\n    Ok(id)\n}\n";
const OLD_SOURCE: &str = "fn old() -> u32 {\n    7\n}\n";
const MOVED_BASE: &str = "fn alpha() {\n    let marker = 1;\n}\n\nfn beta() {\n}\n";
const MOVED_HEAD: &str = "// header 1\n// header 2\n// header 3\nfn alpha() {\n    let marker = 1;\n}\n\nfn beta() {\n}\n";
const DUPLICATE_SOURCE: &str =
    "fn one() {\n    let dup = 1;\n}\n\nfn two() {\n    let dup = 1;\n}\n";
const LONG_SOURCE: &str = "line 01\nline 02\nline 03\nline 04\nline 05\nline 06\nline 07\nline 08\nline 09\nline 10\nline 11\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\n";
const DIRTY_SOURCE: &str = "fn dirty() {\n    let value = 1;\n}\n";
const CRLF_SOURCE: &[u8] = b"fn crlf() {\r\n    let value = 1;   \r\n}\r\n";
const SYMBOLS_SOURCE: &str = "fn symbols() {\n    let InSpan = 1;\n    // CommentOnly\n    let text = \"StringOnly\";\n}\nfn elsewhere() {\n    let Elsewhere = 2;\n}\nfn farther() {\n    let Elsewhere = 3;\n}\n";
const OTHER_SYMBOL_SOURCE: &str = "fn other() {\n    let RepoOnly = 4;\n}\n";
const INDENT_SOURCE: &str = "fn indent() {\n\tlet first = 1;\n    if first > 0 {\n\t\tlet second = 2;\n    }\n \tlet mixed = 3;\n}\n";
const MULTILINE_JS_SOURCE: &str =
    "const t = `line1\nTemplateOnly\nline3`;\n/*\nBlockOnly\n*/\nlet InSpan = 1;\n";
const MULTILINE_RUST_SOURCE: &str = "fn multiline() {\n    let text = r#\"\nRustStringOnly\n\"#;\n    /*\n    RustBlockOnly\n    */\n    let InSpan = 1;\n}\n";

struct Fixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    base: String,
    head: String,
}

fn git_ceiling() -> PathBuf {
    let temp = std::env::temp_dir();
    fs::canonicalize(&temp).unwrap_or(temp)
}

fn hermetic_git(command: &mut Command) {
    let home = std::env::temp_dir().join(format!(
        "nasca-issue165-git-home-{}-does-not-exist",
        std::process::id()
    ));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", git_ceiling())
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
    hermetic_git(&mut command);
    let output = command.output().expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write_bytes(repo: &Path, rel: &str, bytes: &[u8]) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write fixture file");
}

fn write_str(repo: &Path, rel: &str, content: &str) {
    write_bytes(repo, rel, content.as_bytes());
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
    write_str(&repo, "src/old.rs", OLD_SOURCE);
    write_str(&repo, "src/moved.rs", MOVED_BASE);
    write_str(&repo, "src/duplicate.rs", DUPLICATE_SOURCE);
    write_str(&repo, "src/long.rs", LONG_SOURCE);
    write_str(&repo, "src/dirty.rs", DIRTY_SOURCE);
    write_bytes(&repo, "src/crlf.rs", CRLF_SOURCE);
    write_str(&repo, "src/symbols.rs", SYMBOLS_SOURCE);
    write_str(&repo, "src/other.rs", OTHER_SYMBOL_SOURCE);
    write_str(&repo, "src/indent.rs", INDENT_SOURCE);
    write_str(&repo, "src/multiline.js", MULTILINE_JS_SOURCE);
    write_str(&repo, "src/multiline.rs", MULTILINE_RUST_SOURCE);
    write_bytes(&repo, "src/empty.rs", b"");
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");

    fs::remove_file(repo.join("src/old.rs")).expect("remove old file");
    write_str(&repo, "src/moved.rs", MOVED_HEAD);
    let head = commit_all(&repo, "head");

    // Dirty the working tree after committing: verify-citations must ignore it.
    write_str(
        &repo,
        "src/dirty.rs",
        "fn dirty() {\n    let value = 2;\n}\n",
    );

    Fixture {
        _dir: dir,
        repo,
        base,
        head,
    }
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

fn run_claims(repo: &Path, claims: &Path, rev: Option<&str>, json: bool) -> Output {
    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    command
        .current_dir(repo)
        .arg("verify-citations")
        .arg(claims);
    if let Some(rev) = rev {
        command.args(["--rev", rev]);
    }
    if json {
        command.arg("--json");
    }
    command.output().expect("spawn nasca")
}

fn run_claims_with(
    current_dir: &Path,
    claims: &Path,
    repo: Option<&Path>,
    rev: Option<&str>,
    json: bool,
) -> Output {
    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    command
        .current_dir(current_dir)
        .arg("verify-citations")
        .arg(claims);
    if let Some(repo) = repo {
        command.arg("--repo").arg(repo);
    }
    if let Some(rev) = rev {
        command.arg(format!("--rev={rev}"));
    }
    if json {
        command.arg("--json");
    }
    command.output().expect("spawn nasca")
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

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(
        output.status.code(),
        Some(expected),
        "unexpected exit code; stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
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

fn symbol_claim(id: &str, file: &str, start: u32, end: u32, symbols: &[&str]) -> Value {
    json!({
        "id": id,
        "file": file,
        "start_line": start,
        "end_line": end,
        "symbols": symbols,
    })
}

fn run_claims_flags(repo: &Path, claims: &Path, rev: &str, flags: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    command
        .current_dir(repo)
        .arg("verify-citations")
        .arg(claims)
        .args(["--rev", rev, "--json"])
        .args(flags);
    command.output().expect("spawn nasca")
}

#[test]
fn all_valid_without_workspace_and_opaque_ids() {
    let fixture = fixture();
    let opaque_id = "claim/1: ä ✓";
    let claims = json!([
        claim(
            opaque_id,
            "src/users.rs",
            2,
            3,
            "    let id = 42;\n    Ok(id)"
        ),
        claim(
            "crlf",
            "src/crlf.rs",
            1,
            3,
            "fn crlf() {\n    let value = 1;\n}"
        ),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    assert!(!fixture.repo.join(".nasca").exists());

    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 0);
    assert!(output.stderr.is_empty());
    let report = parse_stdout(&output);
    assert_eq!(report["mode"], "verify_citations");
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["summary"]["checked"], 2);
    assert_eq!(report["summary"]["valid"], 2);
    assert_eq!(report["summary"]["failed"], 0);
    assert_eq!(report["results"][0]["id"], opaque_id);
    assert_eq!(report["results"][0]["rev"], "HEAD");
    assert_eq!(report["results"][0]["commit"], fixture.head);
    assert_eq!(report["results"][0]["file"], "src/users.rs");
    assert_eq!(report["results"][0]["start_line"], 2);
    assert_eq!(report["results"][0]["end_line"], 3);
    assert_eq!(report["results"][0]["valid"], true);
    assert!(report["results"][0].get("reason").is_none());
    assert_eq!(report["results"][1]["id"], "crlf");
    assert_eq!(report["results"][1]["valid"], true);
    assert!(
        !fixture.repo.join(".nasca").exists(),
        "verify-citations must not create a workspace"
    );
}

#[test]
fn failure_reasons_and_exit_code_one() {
    let fixture = fixture();
    let claims = json!([
        claim("missing", "src/missing.rs", 1, 1, "anything"),
        claim("out-of-range", "src/users.rs", 99, 99, "anything"),
        claim("zero-start", "src/users.rs", 0, 0, "anything"),
        claim("too-wide", "src/long.rs", 1, 17, "line 01"),
        claim("mismatch", "src/users.rs", 2, 2, "let id = 99;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims(&fixture.repo, &claims_path, Some(&fixture.head), true);
    assert_exit(&output, 1);
    assert!(output.stderr.is_empty());
    let report = parse_stdout(&output);
    assert_eq!(report["exit_code"], 1);
    assert_eq!(report["summary"]["checked"], 5);
    assert_eq!(report["summary"]["valid"], 0);
    assert_eq!(report["summary"]["failed"], 5);
    assert_eq!(report["summary"]["by_reason"]["fileMissing"], 1);
    assert_eq!(report["summary"]["by_reason"]["rangeInvalid"], 2);
    assert_eq!(report["summary"]["by_reason"]["spanTooWide"], 1);
    assert_eq!(report["summary"]["by_reason"]["snippetMismatch"], 1);

    let results = report["results"].as_array().expect("results array");
    let reasons: Vec<&str> = results
        .iter()
        .map(|result| result["reason"].as_str().expect("reason"))
        .collect();
    assert_eq!(
        reasons,
        [
            "fileMissing",
            "rangeInvalid",
            "rangeInvalid",
            "spanTooWide",
            "snippetMismatch"
        ]
    );
    let ids: Vec<&str> = results
        .iter()
        .map(|result| result["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        ids,
        [
            "missing",
            "out-of-range",
            "zero-start",
            "too-wide",
            "mismatch"
        ]
    );
    for result in results {
        assert_eq!(result["valid"], false);
        assert!(
            result["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty()),
            "failure must carry detail: {result}"
        );
    }
    assert!(results[4].get("relocation").is_none());
}

#[test]
fn per_entry_rev_overrides_default_and_reads_removed_old_file() {
    let fixture = fixture();
    let mut old_claim = claim("old-at-base", "src/old.rs", 1, 1, "fn old() -> u32 {");
    old_claim["rev"] = json!(fixture.base);
    let claims = json!([
        old_claim,
        claim("old-at-head", "src/old.rs", 1, 1, "fn old() -> u32 {"),
        claim("users-at-head", "src/users.rs", 2, 2, "    let id = 42;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");

    assert_eq!(results[0]["id"], "old-at-base");
    assert_eq!(results[0]["rev"], fixture.base);
    assert_eq!(results[0]["commit"], fixture.base);
    assert_eq!(results[0]["valid"], true);

    assert_eq!(results[1]["id"], "old-at-head");
    assert_eq!(results[1]["rev"], "HEAD");
    assert_eq!(results[1]["commit"], fixture.head);
    assert_eq!(results[1]["valid"], false);
    assert_eq!(results[1]["reason"], "fileMissing");

    assert_eq!(results[2]["id"], "users-at-head");
    assert_eq!(results[2]["valid"], true);
    assert_eq!(report["summary"]["valid"], 2);
    assert_eq!(report["summary"]["failed"], 1);
}

#[test]
fn per_entry_revs_work_without_rev_flag_and_with_explicit_repo() {
    let fixture = fixture();
    let mut base_claim = claim("at-base", "src/old.rs", 1, 1, "fn old() -> u32 {");
    base_claim["rev"] = json!(fixture.base);
    let mut head_claim = claim("at-head", "src/users.rs", 2, 2, "    let id = 42;");
    head_claim["rev"] = json!("HEAD");
    let claims = json!([base_claim, head_claim]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    let output = command
        .current_dir(fixture._dir.path())
        .args([
            "verify-citations",
            claims_path.to_str().expect("utf8 claims path"),
            "--repo",
            fixture.repo.to_str().expect("utf8 repo path"),
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["rev"], fixture.base);
    assert_eq!(report["results"][0]["commit"], fixture.base);
    assert_eq!(report["results"][1]["rev"], "HEAD");
    assert_eq!(report["results"][1]["commit"], fixture.head);
    assert_eq!(report["summary"]["valid"], 2);
}

#[test]
fn moved_code_reports_new_lines_and_explicit_ambiguity() {
    let fixture = fixture();
    let claims = json!([
        claim("moved", "src/moved.rs", 2, 2, "    let marker = 1;"),
        claim("ambiguous", "src/duplicate.rs", 1, 1, "    let dup = 1;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");

    assert_eq!(results[0]["reason"], "snippetMismatch");
    assert_eq!(results[0]["relocation"]["ambiguous"], false);
    assert_eq!(
        results[0]["relocation"]["candidates"],
        json!([{"start_line": 5, "end_line": 5}])
    );
    assert_eq!(
        results[0]["relocation"]["suggested"],
        json!({"start_line": 5, "end_line": 5})
    );

    assert_eq!(results[1]["reason"], "snippetMismatch");
    assert_eq!(results[1]["relocation"]["ambiguous"], true);
    assert_eq!(
        results[1]["relocation"]["candidates"],
        json!([
            {"start_line": 2, "end_line": 2},
            {"start_line": 6, "end_line": 6}
        ])
    );
    assert!(results[1]["relocation"].get("suggested").is_none());

    assert_eq!(report["summary"]["relocated"], 2);
    assert_eq!(report["summary"]["ambiguous_relocations"], 1);
}

#[test]
fn snippet_normalization_accepts_crlf_and_trailing_whitespace() {
    let fixture = fixture();
    let claims = json!([
        claim(
            "lf-no-trailing",
            "src/crlf.rs",
            1,
            3,
            "fn crlf() {\n    let value = 1;\n}"
        ),
        claim(
            "crlf-trailing",
            "src/crlf.rs",
            1,
            3,
            "fn crlf() {  \r\n    let value = 1;\t\r\n}   \r\n"
        ),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["summary"]["valid"], 2);
}

#[test]
fn bad_input_exits_two_with_structured_error() {
    let fixture = fixture();
    let dir = fixture._dir.path();

    let cases: Vec<(&str, String, Option<String>, &str)> = vec![
        (
            "malformed JSON",
            "{".to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "not an array",
            r#"{"id":"x"}"#.to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "missing snippet",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2}]"#.to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "unknown field",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x","extra":1}]"#
                .to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "empty id",
            r#"[{"id":"","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "empty snippet",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2,"snippet":""}]"#
                .to_owned(),
            Some("HEAD".to_owned()),
            "invalid_input",
        ),
        (
            "missing effective rev",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            None,
            "invalid_input",
        ),
        (
            "unresolvable rev",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            Some("no-such-ref".to_owned()),
            "invalid_git_ref",
        ),
    ];

    for (name, raw, rev, expected_code) in cases {
        let path = write_raw_claims(dir, &raw);
        let output = run_claims(&fixture.repo, &path, rev.as_deref(), true);
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty(), "{name}: stdout must stay empty");
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], expected_code,
            "{name}: unexpected error envelope {error}"
        );
        assert!(
            error["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{name}: missing error message"
        );
    }

    // Missing input file is bad input too.
    let missing = dir.join("does-not-exist.json");
    let output = run_claims(&fixture.repo, &missing, Some("HEAD"), true);
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    assert_eq!(parse_stderr(&output)["error"]["code"], "invalid_input");

    // Clap usage errors keep the existing usage_error code and exit 2.
    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    let output = command
        .current_dir(&fixture.repo)
        .args(["verify-citations", "--json"])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 2);
    assert_eq!(parse_stderr(&output)["error"]["code"], "usage_error");
}

#[test]
fn unsafe_paths_are_rejected_as_bad_input() {
    let fixture = fixture();
    write_str(fixture._dir.path(), "outside.txt", "secret\n");
    let unsafe_paths = [
        "../outside.txt",
        "/etc/passwd",
        "src/../../outside.txt",
        "src\\..\\outside.txt",
        "src//users.rs",
        "./src/users.rs",
        "C:\\secret.txt",
        "src/\u{0001}users.rs",
        "src/users.rs\n",
    ];
    for (index, path) in unsafe_paths.iter().enumerate() {
        let claims = json!([claim("unsafe", path, 1, 1, "secret")]);
        let claims_path = write_raw_claims(
            fixture._dir.path(),
            &serde_json::to_string(&claims).expect("serialize"),
        );
        let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
        assert_exit(&output, 2);
        assert!(
            output.stdout.is_empty(),
            "{path} (#{index}) must not produce results"
        );
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], "invalid_input",
            "{path}: unexpected error {error}"
        );
    }
}

#[test]
fn reads_commit_content_not_dirty_working_tree() {
    let fixture = fixture();
    // Remove a file from the working tree entirely; it still exists at HEAD.
    fs::remove_file(fixture.repo.join("src/users.rs")).expect("remove users from worktree");
    let claims = json!([
        claim(
            "committed-dirty",
            "src/dirty.rs",
            2,
            2,
            "    let value = 1;"
        ),
        claim("worktree-dirty", "src/dirty.rs", 2, 2, "    let value = 2;"),
        claim(
            "removed-from-worktree",
            "src/users.rs",
            2,
            2,
            "    let id = 42;"
        ),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results[0]["valid"], true);
    assert_eq!(results[1]["valid"], false);
    assert_eq!(results[1]["reason"], "snippetMismatch");
    assert_eq!(results[2]["valid"], true);
}

#[test]
fn human_and_json_output_shapes() {
    let fixture = fixture();
    let claims = json!([
        claim("ok-claim", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("bad-claim", "src/old.rs", 1, 1, "fn old() -> u32 {"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let json_output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&json_output, 1);
    let report = parse_stdout(&json_output);
    assert_eq!(report["results"][0]["id"], "ok-claim");
    assert_eq!(report["results"][1]["id"], "bad-claim");
    assert_eq!(report["results"][1]["reason"], "fileMissing");
    assert_eq!(report["exit_code"], 1);

    let human = run_claims(&fixture.repo, &claims_path, Some("HEAD"), false);
    assert_exit(&human, 1);
    assert!(human.stderr.is_empty());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("verify-citations (no workspace)"), "{text}");
    assert!(text.contains("checked citations: 2"), "{text}");
    assert!(text.contains("valid: 1"), "{text}");
    assert!(text.contains("failed: 1"), "{text}");
    assert!(text.contains("ok-claim src/users.rs:2 @ HEAD"), "{text}");
    assert!(text.contains("bad-claim src/old.rs:1 @ HEAD"), "{text}");
    assert!(text.contains("fileMissing"), "{text}");
    assert!(text.contains("result: fail (exit 1)"), "{text}");

    let all_valid_claims = json!([claim("ok-claim", "src/users.rs", 2, 2, "    let id = 42;"),]);
    let all_valid_path = write_raw_claims(
        fixture._dir.path(),
        &serde_json::to_string(&all_valid_claims).expect("serialize"),
    );
    let human_ok = run_claims(&fixture.repo, &all_valid_path, Some("HEAD"), false);
    assert_exit(&human_ok, 0);
    let text = String::from_utf8_lossy(&human_ok.stdout);
    assert!(text.contains("result: pass (exit 0)"), "{text}");
}

#[test]
fn moved_code_human_output_lists_relocation() {
    let fixture = fixture();
    let claims = json!([claim("moved", "src/moved.rs", 2, 2, "    let marker = 1;"),]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), false);
    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("snippetMismatch"), "{text}");
    assert!(
        text.contains("relocation candidates (unique, nearest first): 5"),
        "{text}"
    );
    assert!(text.contains("suggested: 5"), "{text}");
}

#[test]
fn directory_symlink_and_submodule_entries_are_file_missing() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("src dir");
    write_str(&repo, "src/main.rs", "fn main() {}\n");
    git(&repo, &["init", "-q"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("main.rs", repo.join("src/link.rs")).expect("symlink");
    let commit = commit_all(&repo, "initial");

    // Add a gitlink (submodule) entry without needing a real submodule clone.
    git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},sub"),
        ],
    );
    git(&repo, &["commit", "-q", "-m", "add gitlink"]);
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let claims = json!([
        claim("directory", "src", 1, 1, "fn main() {}"),
        claim("submodule", "sub", 1, 1, "anything"),
    ]);
    let claims_path = write_claims(dir.path(), &claims);
    let output = run_claims(&repo, &claims_path, Some(&head), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["reason"], "fileMissing");
    assert!(
        report["results"][0]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("directory")),
        "{report}"
    );
    assert_eq!(report["results"][1]["reason"], "fileMissing");
    assert!(
        report["results"][1]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("submodule")),
        "{report}"
    );

    #[cfg(unix)]
    {
        let symlink_claims = json!([claim("symlink", "src/link.rs", 1, 1, "fn main() {}")]);
        let path = write_claims(dir.path(), &symlink_claims);
        let output = run_claims(&repo, &path, Some(&head), true);
        assert_exit(&output, 1);
        let report = parse_stdout(&output);
        assert_eq!(report["results"][0]["reason"], "fileMissing");
        assert!(
            report["results"][0]["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("symbolic link")),
            "{report}"
        );
    }
}

#[test]
fn existing_state_db_sentinel_is_not_opened_or_modified() {
    let fixture = fixture();
    let nasca_dir = fixture.repo.join(".nasca");
    fs::create_dir_all(&nasca_dir).expect("create .nasca");
    let sentinel_path = nasca_dir.join("state.db");
    let sentinel = b"sentinel-state-db-do-not-touch";
    fs::write(&sentinel_path, sentinel).expect("write sentinel");
    let before = fs::metadata(&sentinel_path).expect("sentinel metadata");
    let before_modified = before.modified().expect("sentinel mtime");

    let claims = json!([claim("ok", "src/users.rs", 2, 2, "    let id = 42;")]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["summary"]["valid"], 1);

    assert_eq!(
        fs::read(&sentinel_path).expect("read sentinel"),
        sentinel,
        "verify-citations must not modify an existing state.db"
    );
    let after = fs::metadata(&sentinel_path).expect("sentinel metadata after");
    assert_eq!(after.len(), before.len());
    assert_eq!(
        after.modified().expect("sentinel mtime after"),
        before_modified,
        "verify-citations must not touch an existing state.db"
    );
    assert!(!nasca_dir.join("state.db-wal").exists());
    assert!(!nasca_dir.join("state.db-shm").exists());
}

#[test]
fn subdirectory_repo_uses_root_relative_paths() {
    // Issue #153: when `--repo` names a tracked subdirectory of the work
    // tree, claim paths are relative to that root (the workspace), and are
    // read under its prefix in the enclosing repository's commits.
    let fixture = fixture();
    let subdir = fixture.repo.join("src");
    let claims = json!([
        claim("repo-relative", "src/users.rs", 2, 2, "    let id = 42;"),
        claim("root-relative", "users.rs", 2, 2, "    let id = 42;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let output = run_claims_with(&subdir, &claims_path, Some(&subdir), Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["id"], "repo-relative");
    assert_eq!(report["results"][0]["valid"], false, "{report}");
    assert_eq!(report["results"][0]["reason"], "fileMissing", "{report}");
    assert_eq!(report["results"][1]["id"], "root-relative");
    assert_eq!(report["results"][1]["valid"], true, "{report}");

    // Running from a subdirectory with `--repo` pointing at the top level
    // resolves paths from the top level: the cwd never matters.
    let root_output = run_claims_with(
        &subdir,
        &claims_path,
        Some(&fixture.repo),
        Some("HEAD"),
        true,
    );
    assert_exit(&root_output, 1);
    let root_report = parse_stdout(&root_output);
    assert_eq!(root_report["results"][0]["valid"], true, "{root_report}");
    assert_eq!(root_report["results"][1]["reason"], "fileMissing");
}

#[test]
fn input_validation_rejects_bad_types_duplicates_empty_and_negative_lines() {
    let fixture = fixture();
    let dir = fixture._dir.path();
    let cases: Vec<(&str, String, &str)> = vec![
        (
            "non-string id",
            r#"[{"id":1,"file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "non-string file",
            r#"[{"id":"x","file":2,"start_line":2,"end_line":2,"snippet":"x"}]"#.to_owned(),
            "invalid_input",
        ),
        (
            "non-string rev",
            r#"[{"id":"x","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"x","rev":123}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "negative start_line",
            r#"[{"id":"x","file":"src/users.rs","start_line":-1,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "negative end_line",
            r#"[{"id":"x","file":"src/users.rs","start_line":1,"end_line":-2,"snippet":"x"}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "non-integer start_line",
            r#"[{"id":"x","file":"src/users.rs","start_line":1.5,"end_line":2,"snippet":"x"}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "string end_line",
            r#"[{"id":"x","file":"src/users.rs","start_line":1,"end_line":"2","snippet":"x"}]"#
                .to_owned(),
            "invalid_input",
        ),
        (
            "empty file field",
            r#"[{"id":"x","file":"","start_line":1,"end_line":1,"snippet":"x"}]"#.to_owned(),
            "invalid_input",
        ),
        (
            "duplicate ids",
            r#"[{"id":"dup","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;"},{"id":"dup","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;"}]"#
                .to_owned(),
            "invalid_input",
        ),
        ("empty claims array", "[]".to_owned(), "invalid_input"),
        ("empty claims file", String::new(), "invalid_input"),
    ];

    for (name, raw, expected_code) in cases {
        let path = write_raw_claims(dir, &raw);
        let output = run_claims(&fixture.repo, &path, Some("HEAD"), true);
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty(), "{name}: stdout must stay empty");
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], expected_code,
            "{name}: unexpected error envelope {error}"
        );
        assert!(
            error["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{name}: missing error message"
        );
    }

    // An empty committed source file has zero lines, so a citation is a
    // rangeInvalid failure (not bad input).
    let claims = json!([claim("empty-source", "src/empty.rs", 1, 1, "x")]);
    let path = write_claims(dir, &claims);
    let output = run_claims(&fixture.repo, &path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["reason"], "rangeInvalid");
}

#[test]
fn explicit_null_rev_is_bad_input_but_absent_rev_inherits_default() {
    let fixture = fixture();
    let dir = fixture._dir.path();
    let null_claims = write_raw_claims(
        dir,
        r#"[{"id":"null-rev","file":"src/users.rs","start_line":2,"end_line":2,"snippet":"    let id = 42;","rev":null}]"#,
    );
    let output = run_claims(&fixture.repo, &null_claims, Some("HEAD"), true);
    assert_exit(&output, 2);
    assert!(
        output.stdout.is_empty(),
        "rev:null must not produce results"
    );
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_input", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "{error}"
    );

    // An absent rev still inherits --rev.
    let absent_claims = json!([claim(
        "absent-rev",
        "src/users.rs",
        2,
        2,
        "    let id = 42;"
    )]);
    let absent_path = write_claims(dir, &absent_claims);
    let output = run_claims(&fixture.repo, &absent_path, Some("HEAD"), true);
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["rev"], "HEAD");
    assert_eq!(report["results"][0]["valid"], true);
}

#[test]
fn control_character_paths_are_rejected() {
    let fixture = fixture();
    let claims = json!([claim("control", "src/users\u{0000}.rs", 1, 1, "anything")]);
    let claims_path = write_raw_claims(
        fixture._dir.path(),
        &serde_json::to_string(&claims).expect("serialize"),
    );
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_input");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("control")),
        "{error}"
    );
}

#[test]
fn relocation_handles_range_invalid_multiline_nearest_first_and_same_start() {
    let fixture = fixture();
    let claims = json!([
        claim(
            "range-invalid",
            "src/moved.rs",
            99,
            99,
            "    let marker = 1;"
        ),
        claim("multiline", "src/moved.rs", 2, 3, "    let marker = 1;\n}"),
        claim("nearest", "src/duplicate.rs", 7, 7, "    let dup = 1;"),
        claim("same-start", "src/duplicate.rs", 2, 5, "    let dup = 1;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");

    assert_eq!(results[0]["reason"], "rangeInvalid");
    assert_eq!(
        results[0]["relocation"]["candidates"],
        json!([{"start_line": 5, "end_line": 5}])
    );
    assert_eq!(
        results[0]["relocation"]["suggested"],
        json!({"start_line": 5, "end_line": 5})
    );
    assert_eq!(results[0]["relocation"]["ambiguous"], false);

    assert_eq!(results[1]["reason"], "snippetMismatch");
    assert_eq!(
        results[1]["relocation"]["candidates"],
        json!([{"start_line": 5, "end_line": 6}])
    );
    assert_eq!(
        results[1]["relocation"]["suggested"],
        json!({"start_line": 5, "end_line": 6})
    );

    assert_eq!(results[2]["reason"], "snippetMismatch");
    assert_eq!(
        results[2]["relocation"]["candidates"],
        json!([
            {"start_line": 6, "end_line": 6},
            {"start_line": 2, "end_line": 2}
        ])
    );
    assert_eq!(results[2]["relocation"]["ambiguous"], true);
    assert!(results[2]["relocation"].get("suggested").is_none());

    assert_eq!(results[3]["reason"], "snippetMismatch");
    assert_eq!(
        results[3]["relocation"]["candidates"],
        json!([
            {"start_line": 2, "end_line": 2},
            {"start_line": 6, "end_line": 6}
        ])
    );
    assert_eq!(results[3]["relocation"]["ambiguous"], true);

    assert_eq!(report["summary"]["by_reason"]["rangeInvalid"], 1);
    assert_eq!(report["summary"]["by_reason"]["snippetMismatch"], 3);
    assert_eq!(report["summary"]["relocated"], 4);
    assert_eq!(report["summary"]["ambiguous_relocations"], 2);
}

#[test]
fn missing_git_is_runtime_git_error_exit_one_with_empty_stdout() {
    let fixture = fixture();
    let empty_bin = fixture._dir.path().join("empty-bin");
    fs::create_dir_all(&empty_bin).expect("create empty bin dir");
    let claims = json!([claim("ok", "src/users.rs", 2, 2, "    let id = 42;")]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    let output = command
        .current_dir(&fixture.repo)
        .env("PATH", &empty_bin)
        .arg("verify-citations")
        .arg(&claims_path)
        .arg("--rev")
        .arg("HEAD")
        .arg("--json")
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    assert!(output.stdout.is_empty(), "stdout must stay empty");
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "git_error", "{error}");
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("rev-parse") && !message.is_empty()),
        "{error}"
    );

    let mut human_command = Command::new(BIN);
    hermetic_git(&mut human_command);
    let human = human_command
        .current_dir(&fixture.repo)
        .env("PATH", &empty_bin)
        .arg("verify-citations")
        .arg(&claims_path)
        .arg("--rev")
        .arg("HEAD")
        .output()
        .expect("spawn nasca");
    assert_exit(&human, 1);
    assert!(human.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");
    assert!(stderr.contains("rev-parse"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn nonzero_rev_parse_is_invalid_git_ref_exit_two() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = fixture();
    let fake_bin = fixture._dir.path().join("fake-bin");
    fs::create_dir_all(&fake_bin).expect("create fake bin dir");
    let fake_git = fake_bin.join("git");
    fs::write(&fake_git, "#!/bin/sh\nexit 1\n").expect("write fake git");
    let mut permissions = fs::metadata(&fake_git).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&fake_git, permissions).expect("chmod fake git");
    let claims = json!([claim("ok", "src/users.rs", 2, 2, "    let id = 42;")]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let mut command = Command::new(BIN);
    hermetic_git(&mut command);
    let output = command
        .current_dir(&fixture.repo)
        .env("PATH", &fake_bin)
        .arg("verify-citations")
        .arg(&claims_path)
        .arg("--rev")
        .arg("HEAD")
        .arg("--json")
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_git_ref", "{error}");
}

#[test]
fn human_bad_input_prints_nasca_prefix_exit_two() {
    let fixture = fixture();
    let claims_path = write_raw_claims(fixture._dir.path(), "{");
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), false);
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("nasca: "), "{stderr}");
    assert!(stderr.contains("invalid claims JSON"), "{stderr}");
    assert!(!stderr.trim_start().starts_with('{'), "{stderr}");
}

#[test]
fn rev_validation_rejects_option_like_whitespace_and_entry_overrides() {
    let fixture = fixture();
    let dir = fixture._dir.path();
    let mut override_claim = claim("override", "src/users.rs", 2, 2, "    let id = 42;");
    override_claim["rev"] = json!(fixture.head);
    let claims = json!([override_claim]);
    let claims_path = write_claims(dir, &claims);

    // An explicit --rev is validated up front even when every claim overrides it.
    for bad_rev in ["-HEAD", " HEAD", "HEAD\n", "", "no-such-ref"] {
        let output = run_claims_with(&fixture.repo, &claims_path, None, Some(bad_rev), true);
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty(), "rev {bad_rev:?}");
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], "invalid_git_ref",
            "rev {bad_rev:?}: {error}"
        );
    }

    // Per-entry rev overrides are validated too.
    for bad_rev in ["-HEAD", " HEAD", "HEAD\n", ""] {
        let mut bad_claim = claim("bad-entry", "src/users.rs", 2, 2, "    let id = 42;");
        bad_claim["rev"] = json!(bad_rev);
        let path = write_claims(dir, &json!([bad_claim]));
        let output = run_claims(&fixture.repo, &path, Some("HEAD"), true);
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty(), "entry rev {bad_rev:?}");
        let error = parse_stderr(&output);
        assert_eq!(
            error["error"]["code"], "invalid_git_ref",
            "entry rev {bad_rev:?}: {error}"
        );
    }

    // Valid per-entry override still wins over a valid default --rev.
    write_claims(dir, &claims);
    let output = run_claims_with(&fixture.repo, &claims_path, None, Some("HEAD"), true);
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["rev"], fixture.head);
    assert_eq!(report["results"][0]["commit"], fixture.head);
    assert_eq!(report["results"][0]["valid"], true);
}

#[test]
fn opaque_ids_are_escaped_in_human_output_but_exact_in_json() {
    let fixture = fixture();
    let opaque_id = "spoof\nresult: pass (exit 0)\r\u{1b}[31m\t\\";
    let claims = json!([claim(opaque_id, "src/old.rs", 1, 1, "fn old() -> u32 {")]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let json_output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&json_output, 1);
    let report = parse_stdout(&json_output);
    assert_eq!(report["results"][0]["id"], opaque_id);

    let human = run_claims(&fixture.repo, &claims_path, Some("HEAD"), false);
    assert_exit(&human, 1);
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(
        text.contains("spoof\\nresult: pass (exit 0)\\r\\u{1b}[31m\\t\\\\"),
        "{text}"
    );
    assert!(
        !text.lines().any(|line| line == "result: pass (exit 0)"),
        "opaque id must not spoof a result line: {text}"
    );
    assert!(text.contains("result: fail (exit 1)"), "{text}");
}

#[test]
fn symbol_claims_report_every_outcome_and_validate_both_shapes() {
    let fixture = fixture();
    let mut both = claim("both", "src/symbols.rs", 2, 2, "    let InSpan = 1;");
    both["symbols"] = json!(["InSpan"]);
    let mut both_bad_snippet = claim("both-bad", "src/symbols.rs", 2, 2, "let InSpan = 1;");
    both_bad_snippet["symbols"] = json!(["InSpan"]);
    let mut old = symbol_claim("old-symbols", "src/old.rs", 1, 1, &["old"]);
    old["rev"] = json!(fixture.base);
    let claims = json!([
        symbol_claim(
            "valid-symbols",
            "src/symbols.rs",
            1,
            5,
            &["symbols", "InSpan"]
        ),
        symbol_claim(
            "outcomes",
            "src/symbols.rs",
            1,
            5,
            &[
                "InSpan",
                "Elsewhere",
                "RepoOnly",
                "CommentOnly",
                "StringOnly",
                "Absent"
            ]
        ),
        both,
        both_bad_snippet,
        old,
        symbol_claim("old-at-head", "src/old.rs", 1, 1, &["old"]),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");

    assert_eq!(results[0]["valid"], true);
    assert_eq!(results[0]["span_lines"], 5);
    assert_eq!(results[0]["symbols"][0]["outcome"], "in_span");
    assert_eq!(results[1]["valid"], false);
    assert_eq!(results[1]["reason"], "symbolMismatch");
    let outcomes = results[1]["symbols"].as_array().expect("symbol outcomes");
    assert_eq!(outcomes[0]["outcome"], "in_span");
    assert_eq!(outcomes[1]["outcome"], "elsewhere_in_file");
    assert_eq!(outcomes[1]["line"], 7, "nearest line must be reported");
    assert_eq!(outcomes[2]["outcome"], "elsewhere_in_repo");
    assert_eq!(outcomes[2]["file"], "src/other.rs");
    assert_eq!(outcomes[2]["line"], 2);
    assert_eq!(outcomes[3]["outcome"], "absent", "comments are not code");
    assert_eq!(outcomes[4]["outcome"], "absent", "strings are not code");
    assert_eq!(outcomes[5]["outcome"], "absent");

    assert_eq!(results[2]["valid"], true, "both shapes are checked");
    assert_eq!(results[3]["valid"], false);
    assert_eq!(results[3]["reason"], "snippetMismatch");
    assert_eq!(results[3]["symbols"][0]["outcome"], "in_span");
    assert_eq!(results[4]["valid"], true, "older per-entry rev is honored");
    assert_eq!(results[4]["commit"], fixture.base);
    assert_eq!(results[5]["reason"], "fileMissing");
    assert_eq!(report["summary"]["by_reason"]["symbolMismatch"], 1);
}

#[test]
fn symbol_claim_shape_validation_rejects_missing_empty_and_non_identifiers() {
    let fixture = fixture();
    for raw in [
        r#"[{"id":"none","file":"src/users.rs","start_line":2,"end_line":2}]"#,
        r#"[{"id":"empty","file":"src/users.rs","start_line":2,"end_line":2,"symbols":[]}]"#,
        r#"[{"id":"empty-name","file":"src/users.rs","start_line":2,"end_line":2,"symbols":[""]}]"#,
        r#"[{"id":"not-ident","file":"src/users.rs","start_line":2,"end_line":2,"symbols":["two words"]}]"#,
        r#"[{"id":"digit-only","file":"src/users.rs","start_line":2,"end_line":2,"symbols":["123"]}]"#,
        r#"[{"id":"null","file":"src/users.rs","start_line":2,"end_line":2,"symbols":null}]"#,
    ] {
        let path = write_raw_claims(fixture._dir.path(), raw);
        let output = run_claims(&fixture.repo, &path, Some("HEAD"), true);
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty());
        assert_eq!(parse_stderr(&output)["error"]["code"], "invalid_input");
    }
}

#[test]
fn accepted_symbol_identifiers_are_not_rejected_as_bad_input() {
    let fixture = fixture();
    let claims = json!([symbol_claim(
        "accepted-identifiers",
        "src/users.rs",
        1,
        2,
        &["users", "id", "_"]
    )]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["reason"], "symbolMismatch");
    let outcomes = report["results"][0]["symbols"]
        .as_array()
        .expect("symbol outcomes");
    assert_eq!(outcomes[0]["outcome"], "in_span");
    assert_eq!(outcomes[1]["outcome"], "in_span");
    assert_eq!(outcomes[2]["outcome"], "absent");
}

#[test]
fn valid_snippet_with_out_of_span_symbols_reports_symbol_mismatch() {
    let fixture = fixture();
    let mut claim = claim(
        "snippet-passes-symbol-fails",
        "src/symbols.rs",
        2,
        2,
        "    let InSpan = 1;",
    );
    claim["symbols"] = json!(["InSpan", "Elsewhere"]);
    let claims_path = write_claims(fixture._dir.path(), &json!([claim]));
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["valid"], false);
    assert_eq!(result["reason"], "symbolMismatch");
    assert_eq!(result["symbols"][0]["outcome"], "in_span");
    assert_eq!(result["symbols"][1]["outcome"], "elsewhere_in_file");
    assert_eq!(result["symbols"][1]["line"], 7);
    assert!(
        result["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("Elsewhere")),
        "{report}"
    );
    assert_eq!(report["summary"]["by_reason"]["snippetMismatch"], 0);
    assert_eq!(report["summary"]["by_reason"]["symbolMismatch"], 1);
}

#[test]
fn symbols_inside_multiline_strings_and_block_comments_do_not_count() {
    let fixture = fixture();
    let claims = json!([
        symbol_claim(
            "js-multiline",
            "src/multiline.js",
            7,
            7,
            &["InSpan", "TemplateOnly", "BlockOnly"]
        ),
        symbol_claim(
            "rust-multiline",
            "src/multiline.rs",
            8,
            8,
            &["InSpan", "RustStringOnly", "RustBlockOnly"]
        ),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    for result in report["results"].as_array().expect("results") {
        assert_eq!(result["valid"], false);
        assert_eq!(result["reason"], "symbolMismatch");
        let outcomes = result["symbols"].as_array().expect("symbol outcomes");
        assert_eq!(outcomes[0]["outcome"], "in_span");
        assert_eq!(outcomes[1]["outcome"], "absent");
        assert_eq!(outcomes[2]["outcome"], "absent");
    }
    assert_eq!(report["summary"]["by_reason"]["symbolMismatch"], 2);
}

#[test]
fn elsewhere_in_repo_scan_skips_symlinks_and_gitlinks() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("src dir");
    write_str(
        &repo,
        "src/main.rs",
        "fn main() {\n    let InSpan = 1;\n}\n",
    );
    git(&repo, &["init", "-q"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("SymlinkOnly", repo.join("src/link.rs")).expect("symlink");
    let commit = commit_all(&repo, "initial");
    git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},sub"),
        ],
    );
    git(&repo, &["commit", "-q", "-m", "add gitlink"]);
    let head = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();

    let claims = json!([symbol_claim(
        "skip-special",
        "src/main.rs",
        1,
        2,
        &["InSpan", "SymlinkOnly"]
    )]);
    let claims_path = write_claims(dir.path(), &claims);
    let output = run_claims(&repo, &claims_path, Some(&head), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let outcomes = report["results"][0]["symbols"]
        .as_array()
        .expect("symbol outcomes");
    assert_eq!(outcomes[0]["outcome"], "in_span");
    assert_eq!(
        outcomes[1]["outcome"], "absent",
        "symlink target text must not be searched as source"
    );
}

#[test]
fn max_span_limits_relocation_candidates() {
    let fixture = fixture();
    let claims = json!([claim(
        "wide-relocation",
        "src/moved.rs",
        2,
        2,
        "fn alpha() {\n    let marker = 1;\n}"
    )]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let capped = run_claims_flags(&fixture.repo, &claims_path, "HEAD", &["--max-span", "1"]);
    assert_exit(&capped, 1);
    let capped_report = parse_stdout(&capped);
    assert_eq!(capped_report["results"][0]["reason"], "snippetMismatch");
    assert!(
        capped_report["results"][0].get("relocation").is_none(),
        "a 3-line snippet exceeds --max-span 1 and must not relocate"
    );

    for max_span in ["2", "0"] {
        let output = run_claims_flags(
            &fixture.repo,
            &claims_path,
            "HEAD",
            &["--max-span", max_span],
        );
        assert_exit(&output, 1);
        let report = parse_stdout(&output);
        assert_eq!(
            report["results"][0]["relocation"]["suggested"],
            json!({"start_line": 4, "end_line": 6}),
            "--max-span {max_span}"
        );
    }
}

#[test]
fn ignore_indent_combines_with_max_span_for_relocation() {
    let fixture = fixture();
    let claims = json!([claim(
        "dedented-wide",
        "src/moved.rs",
        2,
        2,
        "fn alpha() {\nlet marker = 1;\n}"
    )]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let too_wide = run_claims_flags(
        &fixture.repo,
        &claims_path,
        "HEAD",
        &["--ignore-indent", "--max-span", "1"],
    );
    assert_exit(&too_wide, 1);
    let too_wide_report = parse_stdout(&too_wide);
    assert_eq!(too_wide_report["results"][0]["reason"], "snippetMismatch");
    assert!(too_wide_report["results"][0].get("relocation").is_none());

    let loose = run_claims_flags(
        &fixture.repo,
        &claims_path,
        "HEAD",
        &["--ignore-indent", "--max-span", "2"],
    );
    assert_exit(&loose, 1);
    let loose_report = parse_stdout(&loose);
    assert_eq!(
        loose_report["results"][0]["relocation"]["suggested"],
        json!({"start_line": 4, "end_line": 6})
    );
}

#[test]
fn elsewhere_in_repo_skips_binary_and_oversized_blobs() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("src dir");
    write_str(
        &repo,
        "src/main.rs",
        "fn main() {\n    let InSpan = 1;\n}\n",
    );
    write_str(
        &repo,
        "src/other.rs",
        "fn other() {\n    let NormalOnly = 1;\n}\n",
    );
    write_bytes(&repo, "src/binary.bin", b"\x00BinaryOnly\x00");
    let mut large = b"fn large() {\n    let LargeOnly = 1;\n}\n".to_vec();
    large.resize(1024 * 1024 + 1, b' ');
    write_bytes(&repo, "src/large.rs", &large);
    git(&repo, &["init", "-q"]);
    let head = commit_all(&repo, "initial");

    let claims = json!([symbol_claim(
        "scan-limits",
        "src/main.rs",
        1,
        2,
        &["InSpan", "NormalOnly", "BinaryOnly", "LargeOnly"]
    )]);
    let claims_path = write_claims(dir.path(), &claims);
    let output = run_claims(&repo, &claims_path, Some(&head), true);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let outcomes = report["results"][0]["symbols"]
        .as_array()
        .expect("symbol outcomes");
    assert_eq!(outcomes[0]["outcome"], "in_span");
    assert_eq!(outcomes[1]["outcome"], "elsewhere_in_repo");
    assert_eq!(outcomes[1]["file"], "src/other.rs");
    assert_eq!(outcomes[2]["outcome"], "absent");
    assert_eq!(outcomes[3]["outcome"], "absent");
}

#[test]
fn max_span_is_configurable_only_for_verify_citations() {
    let fixture = fixture();
    let long_snippet = LONG_SOURCE.lines().take(17).collect::<Vec<_>>().join("\n");
    let claims = json!([
        claim("wide-snippet", "src/long.rs", 1, 17, &long_snippet),
        symbol_claim("wide-symbols", "src/long.rs", 1, 17, &["line"]),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let default_output = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&default_output, 1);
    let default_report = parse_stdout(&default_output);
    for result in default_report["results"].as_array().expect("results") {
        assert_eq!(result["reason"], "spanTooWide");
        assert_eq!(result["span_lines"], 17);
    }

    for flags in [&["--max-span", "16"][..], &["--max-span", "0"][..]] {
        let output = run_claims_flags(&fixture.repo, &claims_path, "HEAD", flags);
        assert_exit(&output, 0);
        let report = parse_stdout(&output);
        assert_eq!(report["summary"]["valid"], 2);
        assert_eq!(report["results"][0]["span_lines"], 17);
    }

    for invalid in ["nope", "-1", "4294967296"] {
        let output = run_claims_flags(
            &fixture.repo,
            &claims_path,
            "HEAD",
            &["--max-span", invalid],
        );
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty());
        assert_eq!(parse_stderr(&output)["error"]["code"], "usage_error");
    }
}

#[test]
fn submit_still_enforces_the_fixed_span_cap() {
    let fixture = fixture();
    let snippet = LONG_SOURCE.lines().take(17).collect::<Vec<_>>().join("\n");
    let citation = Citation {
        file: "src/long.rs".to_owned(),
        start_line: 1,
        end_line: 17,
        snippet,
    };
    let mut app = App::init(&fixture.repo).expect("init workspace");
    let input = SchemaTaskInput::new("Wide", SourceKind::LlmDraft, citation.clone());
    let task = build_schema_task(&input, &[]).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue task");
    let batch = app.next(Some(TaskKind::Schema), 1).expect("claim task");
    let fragment = SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:Wide".to_owned(),
        name: "Wide".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation,
        description: None,
        properties: BTreeMap::new(),
    };
    let fragment = DraftFragment::Schema(fragment);
    let submitted = app
        .submit(
            &batch.claim_id,
            &serde_json::to_string(&fragment).expect("serialize"),
        )
        .expect("submit");
    assert_eq!(submitted.dropped, 1);
    assert_eq!(submitted.drops[0].drop_reason.as_str(), "spanTooWide");
}

#[test]
fn ignore_indent_is_opt_in_and_marks_only_loosened_matches() {
    let fixture = fixture();
    let claims = json!([
        claim("single", "src/indent.rs", 2, 2, "let first = 1;"),
        claim(
            "multi",
            "src/indent.rs",
            3,
            4,
            "if first > 0 {\nlet second = 2;"
        ),
        claim("mixed", "src/indent.rs", 6, 6, "let mixed = 3;"),
        claim("exact", "src/indent.rs", 2, 2, "\tlet first = 1;"),
    ]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let strict = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&strict, 1);
    let strict_report = parse_stdout(&strict);
    for result in &strict_report["results"].as_array().expect("results")[..3] {
        assert_eq!(result["reason"], "snippetMismatch");
        assert!(result.get("matched_with").is_none());
    }
    assert_eq!(strict_report["results"][3]["valid"], true);

    let loose = run_claims_flags(&fixture.repo, &claims_path, "HEAD", &["--ignore-indent"]);
    assert_exit(&loose, 0);
    let loose_report = parse_stdout(&loose);
    for result in &loose_report["results"].as_array().expect("results")[..3] {
        assert_eq!(result["valid"], true);
        assert_eq!(result["matched_with"], "ignore_indent");
    }
    assert_eq!(loose_report["results"][3]["valid"], true);
    assert!(loose_report["results"][3].get("matched_with").is_none());

    let reordered = json!([claim(
        "reordered",
        "src/indent.rs",
        3,
        4,
        "let second = 2;\nif first > 0 {"
    )]);
    let reordered_path = write_claims(fixture._dir.path(), &reordered);
    let output = run_claims_flags(&fixture.repo, &reordered_path, "HEAD", &["--ignore-indent"]);
    assert_exit(&output, 1);
    assert_eq!(
        parse_stdout(&output)["results"][0]["reason"],
        "snippetMismatch"
    );
}

#[test]
fn ignore_indent_applies_to_relocation() {
    let fixture = fixture();
    let claims = json!([claim(
        "dedented-moved",
        "src/moved.rs",
        2,
        2,
        "let marker = 1;"
    )]);
    let claims_path = write_claims(fixture._dir.path(), &claims);

    let strict = run_claims(&fixture.repo, &claims_path, Some("HEAD"), true);
    assert_exit(&strict, 1);
    assert!(
        parse_stdout(&strict)["results"][0]
            .get("relocation")
            .is_none()
    );

    let loose = run_claims_flags(&fixture.repo, &claims_path, "HEAD", &["--ignore-indent"]);
    assert_exit(&loose, 1);
    let report = parse_stdout(&loose);
    assert_eq!(report["results"][0]["reason"], "snippetMismatch");
    assert_eq!(
        report["results"][0]["relocation"]["suggested"],
        json!({"start_line": 5, "end_line": 5})
    );
}
