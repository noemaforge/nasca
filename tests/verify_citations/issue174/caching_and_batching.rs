//! Regression tests for issue #174: opt-in cross-file relocation for
//! `nasca verify-citations`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

use super::helpers::*;

#[cfg(unix)]
fn logged_git(fixture: &Fixture) -> (PathBuf, PathBuf) {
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
fn invocation_count(log: &Path, needle: &str) -> usize {
    fs::read_to_string(log)
        .expect("read git log")
        .lines()
        .filter(|line| line.contains(needle))
        .count()
}

#[cfg(unix)]
#[test]
fn rename_git_diff_is_cached_per_target_commit_for_multiple_claims() {
    let fixture = fixture();
    let claims = json!([
        claim("renamed", "src/old.go", 4, 4, "\treturn 50"),
        claim("edited", "src/edited_old.go", 4, 4, "\treturn 88")
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let (bin, log) = logged_git(&fixture);
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, fixture._dir.path());
    let output = command
        .current_dir(&fixture.repo)
        .env("PATH", bin)
        .env("NASCA_TEST_REAL_GIT", real_git())
        .env("NASCA_TEST_GIT_LOG", &log)
        .arg("verify-citations")
        .arg(&path)
        .args([
            "--rev",
            fixture.head.as_str(),
            "--relocate-across-files",
            "--from",
            fixture.base.as_str(),
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(
        report["results"][0]["relocation"]["candidates"][0]["file"],
        "src/new.go"
    );
    assert_eq!(
        report["results"][1]["relocation"]["candidates"][0]["file"],
        "src/edited_new.go"
    );
    let log_text = fs::read_to_string(&log).expect("read git log");
    assert_eq!(
        invocation_count(&log, "diff --find-renames"),
        1,
        "rename map must be computed once per target commit; log: {log_text}"
    );
    assert_eq!(
        invocation_count(&log, "merge-base --is-ancestor"),
        1,
        "ancestor check must be computed once per target commit; log: {log_text}"
    );
    assert_eq!(
        invocation_count(&log, "cat-file --batch"),
        1,
        "log: {log_text}"
    );
    assert_eq!(
        invocation_count(&log, "ls-tree -r -l"),
        1,
        "log: {log_text}"
    );
}

#[cfg(unix)]
#[test]
fn snippets_and_symbols_share_one_batch_process_and_one_tree_pass() {
    let fixture = fixture();
    let claims = json!([
        claim("moved", "src/moved_from.go", 4, 4, "\treturn 77"),
        {
            "id": "symbols",
            "file": "src/symbols.rs",
            "start_line": 1,
            "end_line": 2,
            "symbols": ["InSpan", "RepoOnly", "DefinitelyAbsent"]
        }
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let (bin, log) = logged_git(&fixture);
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, fixture._dir.path());
    let output = command
        .current_dir(&fixture.repo)
        .env("PATH", bin)
        .env("NASCA_TEST_REAL_GIT", real_git())
        .env("NASCA_TEST_GIT_LOG", &log)
        .arg("verify-citations")
        .arg(&path)
        .args([
            "--rev",
            fixture.head.as_str(),
            "--relocate-across-files",
            "--json",
        ])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(
        report["results"][0]["relocation"]["candidates"][0]["file"],
        "src/moved_to.go"
    );
    assert_eq!(report["results"][1]["symbols"][0]["outcome"], "in_span");
    assert_eq!(
        report["results"][1]["symbols"][1]["outcome"],
        "elsewhere_in_repo"
    );
    assert_eq!(
        report["results"][1]["symbols"][1]["file"],
        "src/elsewhere.rs"
    );
    assert_eq!(report["results"][1]["symbols"][2]["outcome"], "absent");
    let log_text = fs::read_to_string(&log).expect("read git log");
    assert_eq!(
        invocation_count(&log, "cat-file --batch"),
        1,
        "log: {log_text}"
    );
    assert_eq!(
        invocation_count(&log, "ls-tree -r -l"),
        1,
        "log: {log_text}"
    );
    assert_eq!(
        invocation_count(&log, "cat-file blob"),
        2,
        "only the two distinct cited files use one-shot reads; log: {log_text}"
    );
}
