//! Integration tests for issue #165: `nasca verify-citations` checks a JSON
//! list of citations against git commits without a spec, adapter, or
//! `.nasca/` workspace.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{BIN, assert_exit, hermetic_git};

pub(super) const USERS_SOURCE: &str = "fn users() {\n    let id = 42;\n    Ok(id)\n}\n";
pub(super) const OLD_SOURCE: &str = "fn old() -> u32 {\n    7\n}\n";
pub(super) const MOVED_BASE: &str = "fn alpha() {\n    let marker = 1;\n}\n\nfn beta() {\n}\n";
pub(super) const MOVED_HEAD: &str = "// header 1\n// header 2\n// header 3\nfn alpha() {\n    let marker = 1;\n}\n\nfn beta() {\n}\n";
pub(super) const DUPLICATE_SOURCE: &str =
    "fn one() {\n    let dup = 1;\n}\n\nfn two() {\n    let dup = 1;\n}\n";
pub(super) const LONG_SOURCE: &str = "line 01\nline 02\nline 03\nline 04\nline 05\nline 06\nline 07\nline 08\nline 09\nline 10\nline 11\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\n";
pub(super) const DIRTY_SOURCE: &str = "fn dirty() {\n    let value = 1;\n}\n";
pub(super) const CRLF_SOURCE: &[u8] = b"fn crlf() {\r\n    let value = 1;   \r\n}\r\n";
pub(super) const SYMBOLS_SOURCE: &str = "fn symbols() {\n    let InSpan = 1;\n    // CommentOnly\n    let text = \"StringOnly\";\n}\nfn elsewhere() {\n    let Elsewhere = 2;\n}\nfn farther() {\n    let Elsewhere = 3;\n}\n";
pub(super) const OTHER_SYMBOL_SOURCE: &str = "fn other() {\n    let RepoOnly = 4;\n}\n";
pub(super) const INDENT_SOURCE: &str = "fn indent() {\n\tlet first = 1;\n    if first > 0 {\n\t\tlet second = 2;\n    }\n \tlet mixed = 3;\n}\n";
pub(super) const MULTILINE_JS_SOURCE: &str =
    "const t = `line1\nTemplateOnly\nline3`;\n/*\nBlockOnly\n*/\nlet InSpan = 1;\n";
pub(super) const MULTILINE_RUST_SOURCE: &str = "fn multiline() {\n    let text = r#\"\nRustStringOnly\n\"#;\n    /*\n    RustBlockOnly\n    */\n    let InSpan = 1;\n}\n";

pub(super) struct Fixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) base: String,
    pub(super) head: String,
}

pub(super) fn git(repo: &Path, args: &[&str]) -> String {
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

pub(super) fn write_bytes(repo: &Path, rel: &str, bytes: &[u8]) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write fixture file");
}

pub(super) fn write_str(repo: &Path, rel: &str, content: &str) {
    write_bytes(repo, rel, content.as_bytes());
}

pub(super) fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) fn fixture() -> Fixture {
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

pub(super) fn write_claims(dir: &Path, claims: &Value) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(
        &path,
        serde_json::to_vec_pretty(claims).expect("serialize claims"),
    )
    .expect("write claims");
    path
}

pub(super) fn write_raw_claims(dir: &Path, raw: &str) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(&path, raw).expect("write raw claims");
    path
}

pub(super) fn run_claims(repo: &Path, claims: &Path, rev: Option<&str>, json: bool) -> Output {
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

pub(super) fn run_claims_with(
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

pub(super) fn parse_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

pub(super) fn parse_stderr(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr is not JSON ({err}): stderr {}, stdout {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

pub(super) fn claim(id: &str, file: &str, start: u32, end: u32, snippet: &str) -> Value {
    json!({
        "id": id,
        "file": file,
        "start_line": start,
        "end_line": end,
        "snippet": snippet,
    })
}

pub(super) fn symbol_claim(id: &str, file: &str, start: u32, end: u32, symbols: &[&str]) -> Value {
    json!({
        "id": id,
        "file": file,
        "start_line": start,
        "end_line": end,
        "symbols": symbols,
    })
}

pub(super) fn run_claims_flags(repo: &Path, claims: &Path, rev: &str, flags: &[&str]) -> Output {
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
