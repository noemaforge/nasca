//! Regression tests for issue #174: opt-in cross-file relocation for
//! `nasca verify-citations`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use tempfile::tempdir;

pub(super) use crate::harness::{BIN, assert_exit, git_at as git, hermetic_git_at as hermetic_git};

pub(super) const OLD_SOURCE: &str = "package main\n\nfunc old() int {\n\treturn 50\n}\n";
pub(super) const EDITED_OLD_SOURCE: &str =
    "package main\n\nfunc editedOld() int {\n\treturn 88\n}\n";
pub(super) const EDITED_NEW_SOURCE: &str = "// header 1\n// header 2\n// header 3\npackage main\n\nfunc editedOld() int {\n\treturn 88\n}\n";
pub(super) const MOVED_FROM_SOURCE: &str =
    "package main\n\nfunc movedFrom() int {\n\treturn 77\n}\n";
pub(super) const MOVED_FROM_HEAD: &str = "package main\n\nfunc movedFrom() int {\n\treturn 2\n}\n";
pub(super) const MOVED_TO_BASE: &str = "package main\n\nfunc movedTo() int {\n\treturn 1\n}\n";
pub(super) const MOVED_TO_HEAD: &str = "package main\n\nfunc movedTo() int {\n\treturn 77\n}\n";
pub(super) const MULTI_SOURCE: &str = "package main\n\nfunc multi() int {\n\treturn 99\n}\n";
pub(super) const MULTI_HEAD: &str = "package main\n\nfunc multi() int {\n\treturn 3\n}\n";
pub(super) const DELETED_SOURCE: &str = "package main\n\nfunc deleted() int {\n\treturn 123\n}\n";
pub(super) const LONG_FROM_SOURCE: &str =
    "package main\n\nfunc longFrom() int {\n\tvalue := 1\n\tvalue += 2\n\treturn value\n}\n";
pub(super) const LONG_FROM_HEAD: &str =
    "package main\n\nfunc longFrom() int {\n\tvalue := 10\n\tvalue += 20\n\treturn value\n}\n";
pub(super) const LONG_TO_BASE: &str = "package main\n\nfunc longTo() int {\n\treturn 0\n}\n";
pub(super) const LONG_TO_HEAD: &str =
    "package main\n\nfunc longTo() int {\n\tvalue := 1\n\tvalue += 2\n\treturn value\n}\n";
pub(super) const SYMBOLS_SOURCE: &str = "fn symbols() {\n    let InSpan = 1;\n}\n";
pub(super) const ELSEWHERE_SOURCE: &str = "fn elsewhere() {\n    let RepoOnly = 1;\n}\n";

pub(super) struct Fixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) base: String,
    pub(super) mid: String,
    pub(super) head: String,
}

pub(super) fn write_str(repo: &Path, rel: &str, content: &str) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture file");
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
    write_str(&repo, "src/old.go", OLD_SOURCE);
    write_str(&repo, "src/edited_old.go", EDITED_OLD_SOURCE);
    write_str(&repo, "src/moved_from.go", MOVED_FROM_SOURCE);
    write_str(&repo, "src/moved_to.go", MOVED_TO_BASE);
    write_str(&repo, "src/multi_cited.go", MULTI_SOURCE);
    write_str(&repo, "src/multi_a.go", MULTI_SOURCE);
    write_str(&repo, "src/multi_b.go", MULTI_SOURCE);
    write_str(&repo, "src/multi_c.go", MULTI_SOURCE);
    write_str(&repo, "src/deleted.go", DELETED_SOURCE);
    write_str(&repo, "src/long_from.go", LONG_FROM_SOURCE);
    write_str(&repo, "src/long_to.go", LONG_TO_BASE);
    write_str(&repo, "src/symbols.rs", SYMBOLS_SOURCE);
    write_str(&repo, "src/elsewhere.rs", ELSEWHERE_SOURCE);
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");

    fs::rename(repo.join("src/old.go"), repo.join("src/mid.go")).expect("rename old to mid");
    let mid = commit_all(&repo, "rename old to mid");

    fs::rename(repo.join("src/mid.go"), repo.join("src/new.go")).expect("rename mid to new");
    fs::remove_file(repo.join("src/edited_old.go")).expect("remove edited old");
    write_str(&repo, "src/edited_new.go", EDITED_NEW_SOURCE);
    write_str(&repo, "src/moved_from.go", MOVED_FROM_HEAD);
    write_str(&repo, "src/moved_to.go", MOVED_TO_HEAD);
    write_str(&repo, "src/multi_cited.go", MULTI_HEAD);
    fs::remove_file(repo.join("src/deleted.go")).expect("remove deleted");
    write_str(&repo, "src/long_from.go", LONG_FROM_HEAD);
    write_str(&repo, "src/long_to.go", LONG_TO_HEAD);
    let head = commit_all(&repo, "head");

    Fixture {
        _dir: dir,
        repo,
        base,
        mid,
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

pub(super) fn claim(id: &str, file: &str, start: u32, end: u32, snippet: &str) -> Value {
    json!({
        "id": id,
        "file": file,
        "start_line": start,
        "end_line": end,
        "snippet": snippet,
    })
}

pub(super) fn run_claims(repo: &Path, claims: &Path, rev: Option<&str>, extra: &[&str]) -> Output {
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
    command.arg("--json");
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
