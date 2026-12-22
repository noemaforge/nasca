//! Regression tests for issue #172: batch repository-wide symbol scans.
//!
//! The git-wrapper process-count tests are `#[cfg(unix)]` because they rely on
//! an executable shell wrapper, so they run on Unix (Linux/macOS CI) and have
//! no Windows wrapper equivalent. Batch protocol unit tests in
//! `src/verify_citations.rs` and the result/nearest-line test here remain
//! platform-independent.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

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
    write_str(
        &repo,
        "src/main.rs",
        "fn main() {\n    let InSpan = 1;\n}\n",
    );
    git(&repo, &["init", "-q"]);
    Fixture { _dir: dir, repo }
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

fn write_claims(dir: &Path, claims: &Value) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(
        &path,
        serde_json::to_vec_pretty(claims).expect("serialize claims"),
    )
    .expect("write claims");
    path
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

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[cfg(unix)]
fn real_git() -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git"))
        .find(|path| {
            fs::metadata(path).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .expect("real git on PATH")
}

#[cfg(unix)]
fn logged_git(fixture: &Fixture) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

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
    (bin, log)
}

#[cfg(unix)]
fn run_logged(
    fixture: &Fixture,
    claims: &Path,
    rev: Option<&str>,
    bin: &Path,
    log: &Path,
) -> Output {
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, fixture._dir.path());
    command
        .current_dir(&fixture.repo)
        .env("PATH", bin)
        .env("NASCA_TEST_REAL_GIT", real_git())
        .env("NASCA_TEST_GIT_LOG", log)
        .arg("verify-citations")
        .arg(claims)
        .arg("--json");
    if let Some(rev) = rev {
        command.args(["--rev", rev]);
    }
    command.output().expect("spawn nasca")
}

#[cfg(unix)]
fn invocation_count(log: &Path, needle: &str) -> usize {
    fs::read_to_string(log)
        .expect("read git log")
        .lines()
        .filter(|line| line.contains(needle))
        .count()
}

#[cfg(unix)]
#[test]
fn repo_scan_process_count_is_independent_of_file_count() {
    let mut counts = Vec::new();
    for file_count in [2, 24] {
        let fixture = fixture();
        for index in 0..file_count {
            write_str(
                &fixture.repo,
                &format!("src/file-{index:02}.rs"),
                &format!("fn file_{index}() {{}}\n"),
            );
        }
        commit_all(&fixture.repo, "many files");
        let claims = write_claims(
            fixture._dir.path(),
            &json!([symbol_claim(
                "absent",
                "src/main.rs",
                1,
                2,
                &["DefinitelyAbsent"]
            )]),
        );
        let (bin, log) = logged_git(&fixture);
        let output = run_logged(&fixture, &claims, Some("HEAD"), &bin, &log);
        assert_exit(&output, 1);
        assert_eq!(
            report(&output)["results"][0]["symbols"][0]["outcome"],
            "absent"
        );
        counts.push((
            invocation_count(&log, "cat-file --batch"),
            invocation_count(&log, "cat-file blob"),
            invocation_count(&log, "ls-tree -r -l"),
        ));
    }
    assert_eq!(counts[0], counts[1]);
    assert_eq!(
        counts[0],
        (1, 1, 1),
        "one batch scan and one cited-file read, never one process per tree file"
    );
}

#[cfg(unix)]
#[test]
fn all_unresolved_symbols_at_one_commit_share_one_scan() {
    let fixture = fixture();
    write_str(
        &fixture.repo,
        "src/a.rs",
        "// SharedRepo in a comment\nfn a() {\n    let text = \"SharedRepo\";\n    let SharedRepo = 1;\n}\n",
    );
    write_str(
        &fixture.repo,
        "src/z.rs",
        "fn z() {\n    let SharedRepo = 2;\n}\n",
    );
    write_str(&fixture.repo, "src/second.rs", "fn second() {}\n");
    commit_all(&fixture.repo, "symbols");
    let claims = write_claims(
        fixture._dir.path(),
        &json!([
            symbol_claim(
                "first",
                "src/main.rs",
                1,
                2,
                &["InSpan", "AbsentOne", "SharedRepo", "AbsentOne"]
            ),
            symbol_claim("second", "src/main.rs", 1, 2, &["AbsentTwo", "SharedRepo"]),
            symbol_claim("third", "src/second.rs", 1, 1, &["AbsentOne"]),
        ]),
    );
    let (bin, log) = logged_git(&fixture);
    let output = run_logged(&fixture, &claims, Some("HEAD"), &bin, &log);
    assert_exit(&output, 1);
    let report = report(&output);
    let first = report["results"][0]["symbols"].as_array().expect("symbols");
    assert_eq!(first[0]["outcome"], "in_span");
    assert_eq!(first[1]["outcome"], "absent");
    assert_eq!(first[2]["outcome"], "elsewhere_in_repo");
    assert_eq!(first[2]["file"], "src/a.rs");
    assert_eq!(first[2]["line"], 4, "comments and strings do not match");
    assert_eq!(first[3]["outcome"], "absent", "duplicate positions resolve");
    assert_eq!(report["results"][1]["symbols"][0]["outcome"], "absent");
    assert_eq!(report["results"][1]["symbols"][1]["file"], "src/a.rs");
    assert_eq!(report["results"][2]["symbols"][0]["outcome"], "absent");
    assert_eq!(invocation_count(&log, "cat-file --batch"), 1);
    assert_eq!(invocation_count(&log, "ls-tree -r -l"), 1);
    assert_eq!(
        invocation_count(&log, "cat-file blob"),
        2,
        "only the two distinct cited files use one-shot reads"
    );
}

#[cfg(unix)]
#[test]
fn per_entry_revisions_scan_each_commit_once_with_one_batch_child() {
    let fixture = fixture();
    write_str(
        &fixture.repo,
        "src/base.rs",
        "fn base() {\n    let BaseOnly = 1;\n}\n",
    );
    let base = commit_all(&fixture.repo, "base");
    write_str(
        &fixture.repo,
        "src/head.rs",
        "fn head() {\n    let HeadOnly = 1;\n}\n",
    );
    let head = commit_all(&fixture.repo, "head");
    let base_short = &base[..7];
    let mut base_claim = symbol_claim(
        "at-base",
        "src/main.rs",
        1,
        2,
        &["BaseOnly", "AbsentEverywhere"],
    );
    base_claim["rev"] = json!(base_short);
    let mut base_full_claim = symbol_claim(
        "at-base-full-sha",
        "src/main.rs",
        1,
        2,
        &["BaseOnly", "AbsentEverywhere"],
    );
    base_full_claim["rev"] = json!(base.as_str());
    let mut head_claim = symbol_claim(
        "at-head",
        "src/main.rs",
        1,
        2,
        &["HeadOnly", "AbsentEverywhere"],
    );
    head_claim["rev"] = json!(head);
    let claims = write_claims(
        fixture._dir.path(),
        &json!([base_claim, head_claim, base_full_claim]),
    );
    let (bin, log) = logged_git(&fixture);
    let output = run_logged(&fixture, &claims, None, &bin, &log);
    assert_exit(&output, 1);
    let report = report(&output);
    assert_eq!(report["results"][0]["rev"], base_short);
    assert_eq!(report["results"][0]["commit"], base);
    assert_eq!(report["results"][0]["symbols"][0]["file"], "src/base.rs");
    assert_eq!(report["results"][0]["symbols"][1]["outcome"], "absent");
    assert_eq!(report["results"][1]["symbols"][0]["file"], "src/head.rs");
    assert_eq!(report["results"][1]["symbols"][1]["outcome"], "absent");
    assert_eq!(report["results"][2]["rev"], base);
    assert_eq!(report["results"][2]["commit"], base);
    assert_eq!(report["results"][2]["symbols"][0]["file"], "src/base.rs");
    assert_eq!(report["results"][2]["symbols"][1]["outcome"], "absent");
    assert_eq!(invocation_count(&log, "cat-file --batch"), 1);
    assert_eq!(invocation_count(&log, "ls-tree -r -l"), 2);
}

#[test]
fn same_file_nearest_line_tie_still_chooses_the_lower_line() {
    let fixture = fixture();
    write_str(
        &fixture.repo,
        "src/main.rs",
        "fn main() {\n    let InSpan = 1;\n}\n\nlet Near = 1;\n\n\n\n\nlet cited = 1;\n\n\n\n\nlet Near = 2;\n",
    );
    commit_all(&fixture.repo, "nearest");
    let claims = write_claims(
        fixture._dir.path(),
        &json!([symbol_claim(
            "nearest",
            "src/main.rs",
            10,
            10,
            &["InSpan", "Near"]
        )]),
    );
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, fixture._dir.path());
    let output = command
        .current_dir(&fixture.repo)
        .arg("verify-citations")
        .arg(claims)
        .args(["--rev", "HEAD", "--json"])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    let report = report(&output);
    let symbols = report["results"][0]["symbols"].as_array().expect("symbols");
    assert_eq!(symbols[0]["outcome"], "elsewhere_in_file");
    assert_eq!(symbols[0]["line"], 2);
    assert_eq!(symbols[1]["outcome"], "elsewhere_in_file");
    assert_eq!(symbols[1]["line"], 5, "equal-distance tie chooses line 5");
}
