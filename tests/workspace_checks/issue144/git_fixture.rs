//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::tempdir;

use super::helpers::*;
pub(super) use crate::harness::{assert_exit, git_at as git, hermetic_git_at as hermetic_git};

pub(super) const LIMITS_BASE: &str = "line 01\nline 02\nline 03\nline 04 old\nline 05\nline 06\nline 07\nline 08 near\nline 09\nline 10\nline 11 old\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\nline 21\nline 22\nline 23\nline 24\nline 25 far\nline 26\n";
pub(super) const LIMITS_HEAD: &str = "line 01\nline 02\nline 03\nline 04 new\nline 05\nline 06\nline 07\nline 08 near\nline 09\nline 10\nline 11 new\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\nline 21\nline 22\nline 23\nline 24\nline 25 far\nline 26\n";
pub(super) const REMOVED_SOURCE: &str = "removed 1\nremoved 2\nremoved 3\nremoved 4\n";
pub(super) const RENAME_SOURCE: &str = "rename 1\nrename 2\nrename 3\nrename 4\n";
pub(super) const RENAME_MOD_BASE: &str =
    "rename mod 1\nrename mod 2\nrename mod 3\nrename mod 4 old\n";
pub(super) const RENAME_MOD_HEAD: &str =
    "rename mod 1\nrename mod 2\nrename mod 3\nrename mod 4 new\n";
pub(super) const UNCHANGED_SOURCE: &str = "same 1\nsame 2\nsame 3\nsame 4\n";

pub(super) struct GitFixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) repo: PathBuf,
    pub(super) base: String,
    pub(super) head: String,
}

pub(super) fn write_file(repo: &Path, rel: &str, content: &str) {
    write_bytes(repo, rel, content.as_bytes());
}

pub(super) fn write_bytes(repo: &Path, rel: &str, bytes: &[u8]) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, bytes).expect("write file");
}

pub(super) fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) fn git_fixture() -> GitFixture {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    write_file(&repo, "src/limits.go", LIMITS_BASE);
    write_file(&repo, "src/removed.go", REMOVED_SOURCE);
    write_file(&repo, "src/rename_old.go", RENAME_SOURCE);
    write_file(&repo, "src/rename_mod_old.go", RENAME_MOD_BASE);
    write_file(&repo, "src/unchanged.go", UNCHANGED_SOURCE);
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");

    write_file(&repo, "src/limits.go", LIMITS_HEAD);
    fs::remove_file(repo.join("src/removed.go")).expect("remove file");
    fs::rename(
        repo.join("src/rename_old.go"),
        repo.join("src/rename_new.go"),
    )
    .expect("rename file");
    fs::rename(
        repo.join("src/rename_mod_old.go"),
        repo.join("src/rename_mod_new.go"),
    )
    .expect("rename modified file");
    write_file(&repo, "src/rename_mod_new.go", RENAME_MOD_HEAD);
    let head = commit_all(&repo, "head");

    GitFixture {
        _dir: dir,
        repo,
        base,
        head,
    }
}

pub(super) fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.current_dir(cwd).args(args);
    hermetic_git(&mut command, cwd);
    command.output().expect("spawn nasca")
}

pub(super) fn parse_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

pub(super) fn parse_stderr(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr not JSON ({err}): stderr {}, stdout {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

#[cfg(unix)]
pub(super) fn real_git() -> PathBuf {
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
pub(super) fn logged_git(fixture: &GitFixture) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let bin = fixture._dir.path().join("logged-bin");
    fs::create_dir_all(&bin).expect("wrapper bin");
    let wrapper = bin.join("git");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
line="call"
for arg in "$@"; do
    line="$line $arg"
done
printf '%s\n' "$line" >> "$NASCA_TEST_GIT_LOG"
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
pub(super) fn run_cli_logged(
    fixture: &GitFixture,
    bin: &Path,
    log: &Path,
    args: &[&str],
) -> Output {
    let mut command = Command::new(BIN);
    command.current_dir(&fixture.repo).args(args);
    hermetic_git(&mut command, &fixture.repo);
    command
        .env("PATH", bin)
        .env("NASCA_TEST_REAL_GIT", real_git())
        .env("NASCA_TEST_GIT_LOG", log);
    command.output().expect("spawn nasca")
}
