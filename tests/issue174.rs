//! Regression tests for issue #174: opt-in cross-file relocation for
//! `nasca verify-citations`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::verify_citations::{VerifyCitationsOptions, run as run_verify_citations};
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const OLD_SOURCE: &str = "package main\n\nfunc old() int {\n\treturn 50\n}\n";
const EDITED_OLD_SOURCE: &str = "package main\n\nfunc editedOld() int {\n\treturn 88\n}\n";
const EDITED_NEW_SOURCE: &str = "// header 1\n// header 2\n// header 3\npackage main\n\nfunc editedOld() int {\n\treturn 88\n}\n";
const MOVED_FROM_SOURCE: &str = "package main\n\nfunc movedFrom() int {\n\treturn 77\n}\n";
const MOVED_FROM_HEAD: &str = "package main\n\nfunc movedFrom() int {\n\treturn 2\n}\n";
const MOVED_TO_BASE: &str = "package main\n\nfunc movedTo() int {\n\treturn 1\n}\n";
const MOVED_TO_HEAD: &str = "package main\n\nfunc movedTo() int {\n\treturn 77\n}\n";
const MULTI_SOURCE: &str = "package main\n\nfunc multi() int {\n\treturn 99\n}\n";
const MULTI_HEAD: &str = "package main\n\nfunc multi() int {\n\treturn 3\n}\n";
const DELETED_SOURCE: &str = "package main\n\nfunc deleted() int {\n\treturn 123\n}\n";
const LONG_FROM_SOURCE: &str =
    "package main\n\nfunc longFrom() int {\n\tvalue := 1\n\tvalue += 2\n\treturn value\n}\n";
const LONG_FROM_HEAD: &str =
    "package main\n\nfunc longFrom() int {\n\tvalue := 10\n\tvalue += 20\n\treturn value\n}\n";
const LONG_TO_BASE: &str = "package main\n\nfunc longTo() int {\n\treturn 0\n}\n";
const LONG_TO_HEAD: &str =
    "package main\n\nfunc longTo() int {\n\tvalue := 1\n\tvalue += 2\n\treturn value\n}\n";
const SYMBOLS_SOURCE: &str = "fn symbols() {\n    let InSpan = 1;\n}\n";
const ELSEWHERE_SOURCE: &str = "fn elsewhere() {\n    let RepoOnly = 1;\n}\n";

struct Fixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    base: String,
    mid: String,
    head: String,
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

fn write_claims(dir: &Path, claims: &Value) -> PathBuf {
    let path = dir.join("claims.json");
    fs::write(
        &path,
        serde_json::to_vec_pretty(claims).expect("serialize claims"),
    )
    .expect("write claims");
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

fn run_claims(repo: &Path, claims: &Path, rev: Option<&str>, extra: &[&str]) -> Output {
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
fn without_flag_output_does_not_change_for_moved_or_missing_files() {
    let fixture = fixture();
    let claims = json!([
        claim("missing", "src/old.go", 4, 4, "\treturn 50"),
        claim("moved", "src/moved_from.go", 4, 4, "\treturn 77"),
        claim("deleted", "src/deleted.go", 4, 4, "\treturn 123"),
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(&fixture.repo, &path, Some(&fixture.head), &[]);
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    for result in report["results"].as_array().expect("results") {
        assert!(result.get("relocation").is_none(), "{result}");
    }
    assert_eq!(report["summary"]["relocated"], 0);
}

#[test]
fn rename_hint_finds_renamed_file_and_suggests_unique_rename_candidate() {
    let fixture = fixture();
    let claims = json!([claim("renamed", "src/old.go", 4, 4, "\treturn 50")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--from", fixture.base.as_str()],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "fileMissing");
    assert_eq!(result["relocation"]["ambiguous"], false);
    assert_eq!(result["relocation"]["total"], 1);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{
            "file": "src/new.go",
            "start_line": 4,
            "end_line": 4,
            "found_by": "rename"
        }])
    );
    assert_eq!(
        result["relocation"]["suggested"],
        json!({
            "file": "src/new.go",
            "start_line": 4,
            "end_line": 4,
            "found_by": "rename"
        })
    );
    assert_eq!(report["summary"]["relocated"], 1);
    assert_eq!(report["summary"]["ambiguous_relocations"], 0);
}

#[test]
fn search_finds_unique_file_but_never_suggests_it() {
    let fixture = fixture();
    let claims = json!([claim("renamed", "src/old.go", 4, 4, "\treturn 50")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "fileMissing");
    assert_eq!(result["relocation"]["ambiguous"], false);
    assert_eq!(result["relocation"]["total"], 1);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{
            "file": "src/new.go",
            "start_line": 4,
            "end_line": 4,
            "found_by": "search"
        }])
    );
    assert!(
        result["relocation"].get("suggested").is_none(),
        "search matches are never suggested: {result}"
    );
}

#[test]
fn renamed_and_edited_file_returns_rename_candidate_at_new_lines() {
    let fixture = fixture();
    let claims = json!([claim("edited", "src/edited_old.go", 4, 4, "\treturn 88")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--from", fixture.base.as_str()],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "fileMissing");
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{
            "file": "src/edited_new.go",
            "start_line": 7,
            "end_line": 7,
            "found_by": "rename"
        }])
    );
    assert_eq!(
        result["relocation"]["suggested"],
        json!({
            "file": "src/edited_new.go",
            "start_line": 7,
            "end_line": 7,
            "found_by": "rename"
        })
    );
}

#[test]
fn moved_code_in_another_existing_file_is_found_by_search() {
    let fixture = fixture();
    let claims = json!([claim("moved", "src/moved_from.go", 4, 4, "\treturn 77")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "snippetMismatch");
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{
            "file": "src/moved_to.go",
            "start_line": 4,
            "end_line": 4,
            "found_by": "search"
        }])
    );
    assert!(result["relocation"].get("suggested").is_none());
    assert_eq!(result["relocation"]["total"], 1);
}

#[test]
fn multiple_file_matches_return_all_up_to_limit_with_total_and_no_suggestion() {
    let fixture = fixture();
    let claims = json!([claim("multi", "src/multi_cited.go", 4, 4, "\treturn 99")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "snippetMismatch");
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert_eq!(result["relocation"]["total"], 3);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([
            {"file": "src/multi_a.go", "start_line": 4, "end_line": 4, "found_by": "search"},
            {"file": "src/multi_b.go", "start_line": 4, "end_line": 4, "found_by": "search"},
            {"file": "src/multi_c.go", "start_line": 4, "end_line": 4, "found_by": "search"}
        ])
    );
    assert!(result["relocation"].get("suggested").is_none());

    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--relocation-limit", "2"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["relocation"]["total"], 3);
    assert_eq!(
        result["relocation"]["candidates"].as_array().unwrap().len(),
        2
    );
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert!(result["relocation"].get("suggested").is_none());
    assert_eq!(report["summary"]["ambiguous_relocations"], 1);
}

#[test]
fn default_candidate_limit_caps_common_snippet_and_reports_total() {
    let fixture = fixture();
    write_str(
        &fixture.repo,
        "src/many_cited.go",
        "package main\n\nfunc manyCited() int {\n\treturn 4\n}\n",
    );
    for index in 0..22 {
        write_str(
            &fixture.repo,
            &format!("src/many/m{index:02}.go"),
            &format!("package main\n\nfunc many{index}() int {{\n\treturn 555\n}}\n"),
        );
    }
    let target = commit_all(&fixture.repo, "many matches");
    let claims = json!([claim("many", "src/many_cited.go", 4, 4, "\treturn 555")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&target),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(
        result["relocation"]["candidates"].as_array().unwrap().len(),
        20
    );
    assert_eq!(result["relocation"]["total"], 22);
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert!(result["relocation"].get("suggested").is_none());

    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&target),
        &["--relocate-across-files", "--relocation-limit", "3"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(
        result["relocation"]["candidates"].as_array().unwrap().len(),
        3
    );
    assert_eq!(result["relocation"]["total"], 22);
}

#[test]
fn same_file_and_cross_file_candidates_merge_with_total_and_ambiguity() {
    let fixture = fixture();
    write_str(
        &fixture.repo,
        "src/both_cited.go",
        "package main\n// filler\n// filler\n// filler\n\treturn 42\n",
    );
    write_str(
        &fixture.repo,
        "src/both_other.go",
        "package main\n\nfunc other() int {\n\treturn 42\n}\n",
    );
    write_str(
        &fixture.repo,
        "src/only_same.go",
        "package main\n// filler\n// filler\n// filler\n\treturn 43\n",
    );
    let target = commit_all(&fixture.repo, "same and cross");
    let claims = json!([
        claim("both", "src/both_cited.go", 1, 1, "\treturn 42"),
        claim("same-only", "src/only_same.go", 1, 1, "\treturn 43")
    ]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&target),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let both = &report["results"][0];
    assert_eq!(both["reason"], "snippetMismatch");
    assert_eq!(both["relocation"]["total"], 2);
    assert_eq!(both["relocation"]["ambiguous"], true);
    assert_eq!(
        both["relocation"]["candidates"],
        json!([
            {"start_line": 5, "end_line": 5},
            {"file": "src/both_other.go", "start_line": 4, "end_line": 4, "found_by": "search"}
        ])
    );
    assert!(both["relocation"].get("suggested").is_none());

    let same_only = &report["results"][1];
    assert_eq!(same_only["reason"], "snippetMismatch");
    assert_eq!(same_only["relocation"]["total"], 1);
    assert_eq!(same_only["relocation"]["ambiguous"], false);
    assert_eq!(
        same_only["relocation"]["candidates"],
        json!([{"start_line": 5, "end_line": 5}])
    );
    assert_eq!(
        same_only["relocation"]["suggested"],
        json!({"start_line": 5, "end_line": 5})
    );
}

#[test]
fn range_invalid_claims_get_cross_file_relocation_candidates() {
    let fixture = fixture();
    let claims = json!([claim(
        "out-of-range",
        "src/multi_cited.go",
        99,
        99,
        "\treturn 99"
    )]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["reason"], "rangeInvalid");
    assert_eq!(result["relocation"]["total"], 3);
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([
            {"file": "src/multi_a.go", "start_line": 4, "end_line": 4, "found_by": "search"},
            {"file": "src/multi_b.go", "start_line": 4, "end_line": 4, "found_by": "search"},
            {"file": "src/multi_c.go", "start_line": 4, "end_line": 4, "found_by": "search"}
        ])
    );
    assert!(result["relocation"].get("suggested").is_none());
}

#[test]
fn multiple_spans_in_rename_target_respect_cap_total_and_suggestion() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    write_str(
        &repo,
        "src/old.go",
        "package main\n\nfunc one() int {\n\treturn 50\n}\n\nfunc two() int {\n\treturn 50\n}\n",
    );
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");
    fs::rename(repo.join("src/old.go"), repo.join("src/new.go")).expect("rename");
    let head = commit_all(&repo, "rename");

    let claims = json!([claim("renamed", "src/old.go", 4, 4, "\treturn 50")]);
    let path = write_claims(dir.path(), &claims);
    let output = run_claims(
        &repo,
        &path,
        Some(&head),
        &["--relocate-across-files", "--from", base.as_str()],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["relocation"]["total"], 2);
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([
            {"file": "src/new.go", "start_line": 4, "end_line": 4, "found_by": "rename"},
            {"file": "src/new.go", "start_line": 8, "end_line": 8, "found_by": "rename"}
        ])
    );
    assert!(result["relocation"].get("suggested").is_none());

    let output = run_claims(
        &repo,
        &path,
        Some(&head),
        &[
            "--relocate-across-files",
            "--from",
            base.as_str(),
            "--relocation-limit",
            "1",
        ],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let result = &report["results"][0];
    assert_eq!(result["relocation"]["total"], 2);
    assert_eq!(result["relocation"]["ambiguous"], true);
    assert_eq!(
        result["relocation"]["candidates"],
        json!([{"file": "src/new.go", "start_line": 4, "end_line": 4, "found_by": "rename"}])
    );
    assert!(result["relocation"].get("suggested").is_none());
}

#[test]
fn relocation_limit_zero_is_usage_error_and_library_clamps_it() {
    let fixture = fixture();
    let claims = json!([claim("multi", "src/multi_cited.go", 4, 4, "\treturn 99")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--relocation-limit", "0"],
    );
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "usage_error", "{error}");

    let options = VerifyCitationsOptions::new(&path, Some(fixture.head.clone()))
        .with_relocate_across_files(true)
        .with_relocation_limit(0);
    assert_eq!(options.relocation_limit, 1);
    let report = run_verify_citations(&fixture.repo, &options).expect("library run");
    assert_eq!(report.exit_code, 1);
    let relocation = report.results[0]
        .relocation
        .as_ref()
        .expect("cross-file relocation");
    assert_eq!(relocation.candidates.len(), 1);
    assert_eq!(relocation.total, Some(3));
    assert!(relocation.ambiguous);
    assert!(relocation.suggested.is_none());
}

#[test]
fn deleted_code_returns_no_candidate() {
    let fixture = fixture();
    let claims = json!([claim("deleted", "src/deleted.go", 4, 4, "\treturn 123")]);
    let path = write_claims(fixture._dir.path(), &claims);
    for extra in [
        vec!["--relocate-across-files"],
        vec!["--relocate-across-files", "--from", fixture.base.as_str()],
    ] {
        let output = run_claims(&fixture.repo, &path, Some(&fixture.head), &extra);
        assert_exit(&output, 1);
        let report = parse_stdout(&output);
        let result = &report["results"][0];
        assert_eq!(result["reason"], "fileMissing");
        assert!(result.get("relocation").is_none(), "{result}");
        assert_eq!(report["summary"]["relocated"], 0);
    }
}

#[test]
fn per_entry_revisions_use_each_target_commit_for_rename_hints() {
    let fixture = fixture();
    let mut at_mid = claim("at-mid", "src/old.go", 4, 4, "\treturn 50");
    at_mid["rev"] = json!(fixture.mid);
    let mut at_head = claim("at-head", "src/old.go", 4, 4, "\treturn 50");
    at_head["rev"] = json!(fixture.head);
    let mut at_base = claim("at-base", "src/old.go", 4, 4, "\treturn 50");
    at_base["rev"] = json!(fixture.base);
    let claims = json!([at_mid, at_head, at_base]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        None,
        &["--relocate-across-files", "--from", fixture.base.as_str()],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    assert_eq!(results[0]["reason"], "fileMissing");
    assert_eq!(
        results[0]["relocation"]["candidates"][0]["file"],
        "src/mid.go"
    );
    assert_eq!(
        results[0]["relocation"]["candidates"][0]["found_by"],
        "rename"
    );
    assert_eq!(results[1]["reason"], "fileMissing");
    assert_eq!(
        results[1]["relocation"]["candidates"][0]["file"],
        "src/new.go"
    );
    assert_eq!(
        results[1]["relocation"]["candidates"][0]["found_by"],
        "rename"
    );
    assert_eq!(results[2]["valid"], true);
    assert!(results[2].get("relocation").is_none());
}

#[test]
fn ignore_indent_and_max_span_apply_to_cross_file_search() {
    let fixture = fixture();
    let dedented = claim("dedented", "src/old.go", 4, 4, "return 50");
    let path = write_claims(fixture._dir.path(), &json!([dedented]));
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert!(report["results"][0].get("relocation").is_none(), "{report}");
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--ignore-indent"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(
        report["results"][0]["relocation"]["candidates"],
        json!([{
            "file": "src/new.go",
            "start_line": 4,
            "end_line": 4,
            "found_by": "search"
        }])
    );

    let long_snippet = "\tvalue := 1\n\tvalue += 2\n\treturn value";
    let long = claim("long", "src/long_from.go", 4, 6, long_snippet);
    let path = write_claims(fixture._dir.path(), &json!([long]));
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--max-span", "1"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert!(report["results"][0].get("relocation").is_none(), "{report}");
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--max-span", "2"],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(
        report["results"][0]["relocation"]["candidates"],
        json!([{
            "file": "src/long_to.go",
            "start_line": 4,
            "end_line": 6,
            "found_by": "search"
        }])
    );
}

#[test]
fn non_ancestor_from_falls_back_to_search_and_invalid_from_exits_two() {
    let fixture = fixture();
    let original_branch = git(&fixture.repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_owned();
    git(
        &fixture.repo,
        &["checkout", "-q", "-b", "divergent", fixture.base.as_str()],
    );
    write_str(
        &fixture.repo,
        "src/divergent.go",
        "package main\n\nfunc divergent() int {\n\treturn 1\n}\n",
    );
    let divergent = commit_all(&fixture.repo, "divergent");
    git(&fixture.repo, &["checkout", "-q", original_branch.as_str()]);

    let claims = json!([claim("renamed", "src/old.go", 4, 4, "\treturn 50")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--from", divergent.as_str()],
    );
    assert_exit(&output, 1);
    let report = parse_stdout(&output);
    assert_eq!(
        report["results"][0]["relocation"]["candidates"][0]["found_by"],
        "search"
    );
    assert!(
        report["results"][0]["relocation"]
            .get("suggested")
            .is_none()
    );

    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--relocate-across-files", "--from", "no-such-ref"],
    );
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "invalid_git_ref", "{error}");

    let output = run_claims(
        &fixture.repo,
        &path,
        Some(&fixture.head),
        &["--from", fixture.base.as_str()],
    );
    assert_exit(&output, 2);
    assert!(output.stdout.is_empty());
    let error = parse_stderr(&output);
    assert_eq!(error["error"]["code"], "usage_error", "{error}");
}

#[test]
fn cross_file_human_output_lists_file_and_found_by() {
    let fixture = fixture();
    let claims = json!([claim("renamed", "src/old.go", 4, 4, "\treturn 50")]);
    let path = write_claims(fixture._dir.path(), &claims);
    let mut command = Command::new(BIN);
    hermetic_git(&mut command, &fixture.repo);
    let output = command
        .current_dir(&fixture.repo)
        .arg("verify-citations")
        .arg(&path)
        .args([
            "--rev",
            fixture.head.as_str(),
            "--relocate-across-files",
            "--from",
            fixture.base.as_str(),
        ])
        .output()
        .expect("spawn nasca");
    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("src/new.go:4 (rename)"), "{text}");
    assert!(text.contains("suggested: src/new.go:4 (rename)"), "{text}");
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
