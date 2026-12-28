//! Integration tests for issue #165: `nasca verify-citations` checks a JSON
//! list of citations against git commits without a spec, adapter, or
//! `.nasca/` workspace.

use std::fs;
use std::process::Command;

use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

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
