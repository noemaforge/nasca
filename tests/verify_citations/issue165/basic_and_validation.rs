//! Integration tests for issue #165: `nasca verify-citations` checks a JSON
//! list of citations against git commits without a spec, adapter, or
//! `.nasca/` workspace.

use std::fs;
use std::process::Command;

use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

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
