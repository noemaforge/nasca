//! Integration tests for issue #165: `nasca verify-citations` checks a JSON
//! list of citations against git commits without a spec, adapter, or
//! `.nasca/` workspace.

use std::collections::BTreeMap;
use std::fs;

use nasca::app::{App, SchemaTaskInput, build_schema_task};
use nasca::core::citation::SourceKind;
use nasca::core::fragment::{Citation, DraftFragment, SchemaFragment};
use nasca::io::store::TaskKind;
use serde_json::json;
use tempfile::tempdir;

use super::helpers::*;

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
