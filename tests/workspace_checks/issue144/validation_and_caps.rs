//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::fs;

use nasca::app::App;
use nasca::citations::{MAX_CHANGED_LINES, MAX_CHANGED_RANGES};
use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{PropertyDraft, SchemaType};
use nasca::mcp::tools::{FindSchemaArgs, UsagesArgs, run_find_schema, run_usages};
use nasca::query::MAX_NESTED_ITEMS;
use serde_json::{Value, json};
use tempfile::tempdir;

use super::git_fixture::*;
use super::helpers::*;

#[test]
fn usages_real_star_path_is_not_static_fallback_pointer() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    let source = r#"use axum::{Router, routing::get, Json};

pub struct Thing {
    pub id: String,
}

pub fn build() -> Router {
    Router::new().route("/*", get(get_star))
}

async fn get_star() -> Json<Thing> {
    let status: u16 = 200;
    Json(todo!())
}
"#;
    fs::create_dir_all(repo.join("src")).expect("src");
    fs::write(repo.join("src/models.rs"), source).expect("source");
    let mut app = App::init(repo).expect("init");
    let thing_decl = citation_for(source, "src/models.rs", "pub struct Thing {");
    let id = citation_for(source, "src/models.rs", "pub id: String,");
    submit_schema(
        &mut app,
        "Thing",
        thing_decl,
        vec![("id", property(id, SchemaType::String, None, None, true))],
    );
    let handler_line = line_of(source, "async fn get_star");
    let submitted = submit_route_fragment(
        &mut app,
        Method::Get,
        "/*",
        Transport::Http,
        citation_for(source, "src/models.rs", ".route(\"/*\", get(get_star))"),
        citation_at(source, "src/models.rs", handler_line),
        None,
        citation_at(source, "src/models.rs", handler_line + 1),
        "Thing",
    );
    assert_eq!(submitted.dropped, 0, "{submitted:?}");

    let usages = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Thing".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("usages");
    assert_eq!(usages.total, 1, "{usages:?}");
    assert_eq!(usages.operations[0].operation_pointer, "/paths/GET ~1*");
    assert_ne!(usages.operations[0].operation_pointer, "/x-static-fallback");
}

fn assert_invalid_claims(
    fixture: &GitFixture,
    claims: &Value,
    extra_args: &[&str],
    expected_code: &str,
) {
    let path = fixture._dir.path().join("invalid-claims.json");
    fs::write(&path, serde_json::to_vec(claims).unwrap()).expect("write invalid claims");
    let mut args = vec!["citations", "--claims", path.to_str().expect("claims")];
    args.extend_from_slice(extra_args);
    args.push("--json");
    let output = run_cli(&fixture.repo, &args);
    assert_exit(&output, 2);
    assert_eq!(parse_stderr(&output)["error"]["code"], expected_code);
    assert!(!fixture.repo.join(".nasca").exists());
}

#[test]
fn claims_validation_rejects_invalid_shapes_ranges_paths_and_revs() {
    let fixture = git_fixture();
    let valid_base = |id: &str| {
        json!({
            "id": id,
            "file": "src/limits.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "line 04 old"
        })
    };
    let cases: Vec<(&str, Value)> = vec![
        (
            "missing snippet and symbols",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 4,
                "end_line": 4
            }]),
        ),
        (
            "empty snippet",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 4,
                "end_line": 4,
                "snippet": ""
            }]),
        ),
        (
            "empty symbols",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 4,
                "end_line": 4,
                "symbols": []
            }]),
        ),
        (
            "invalid symbol",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 4,
                "end_line": 4,
                "symbols": ["not-a-symbol"]
            }]),
        ),
        (
            "zero start line",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 0,
                "end_line": 0,
                "snippet": "x"
            }]),
        ),
        (
            "reversed range",
            json!([{
                "id": "x",
                "file": "src/limits.go",
                "start_line": 5,
                "end_line": 4,
                "snippet": "x"
            }]),
        ),
        (
            "unsafe path",
            json!([{
                "id": "x",
                "file": "../outside.rs",
                "start_line": 1,
                "end_line": 1,
                "snippet": "x"
            }]),
        ),
        (
            "duplicate id",
            json!([valid_base("dup"), valid_base("dup")]),
        ),
    ];
    for (label, claims) in cases {
        assert_invalid_claims(
            &fixture,
            &claims,
            &["--file", "src/limits.go"],
            "invalid_input",
        );
        let _ = label;
    }

    // Invalid rev syntax is rejected even in file mode.
    let mut bad_syntax = valid_base("bad-syntax");
    bad_syntax["rev"] = json!("-bad");
    assert_invalid_claims(
        &fixture,
        &json!([bad_syntax]),
        &["--file", "src/limits.go"],
        "invalid_git_ref",
    );
    // Unresolvable rev is rejected in both file and changed mode.
    let mut unresolved = valid_base("unresolved");
    unresolved["rev"] = json!("no-such-rev");
    assert_invalid_claims(
        &fixture,
        &json!([unresolved]),
        &["--file", "src/limits.go"],
        "invalid_git_ref",
    );
    let mut unresolved_changed = valid_base("unresolved-changed");
    unresolved_changed["rev"] = json!("no-such-rev");
    let range = format!("{}..{}", fixture.base, fixture.head);
    assert_invalid_claims(
        &fixture,
        &json!([unresolved_changed]),
        &["--changed", &range],
        "invalid_git_ref",
    );

    // A valid present rev is resolved and echoed in file mode.
    let mut at_base = valid_base("at-base");
    at_base["rev"] = json!(fixture.base);
    let path = fixture._dir.path().join("valid-rev.json");
    fs::write(&path, serde_json::to_vec(&json!([at_base])).unwrap()).expect("claims");
    let output = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--claims",
            path.to_str().expect("claims"),
            "--file",
            "src/limits.go",
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["results"][0]["id"], "at-base");
    assert_eq!(report["results"][0]["claim_commit"], fixture.base);
}

#[test]
fn explicit_context_zero_is_validated_and_still_disables_nearby() {
    let fixture = git_fixture();
    let claims = json!([
        {
            "id": "direct",
            "file": "src/limits.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "line 04 old"
        },
        {
            "id": "nearby",
            "file": "src/limits.go",
            "start_line": 8,
            "end_line": 8,
            "snippet": "line 08 near"
        }
    ]);
    let path = fixture._dir.path().join("claims.json");
    fs::write(&path, serde_json::to_vec(&claims).unwrap()).expect("claims");
    let range = format!("{}..{}", fixture.base, fixture.head);

    let without_changed = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--claims",
            path.to_str().expect("claims"),
            "--file",
            "src/limits.go",
            "--context",
            "0",
            "--json",
        ],
    );
    assert_exit(&without_changed, 2);
    assert_eq!(
        parse_stderr(&without_changed)["error"]["code"],
        "invalid_input"
    );

    let with_changed = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--claims",
            path.to_str().expect("claims"),
            "--changed",
            &range,
            "--context",
            "0",
            "--json",
        ],
    );
    assert_exit(&with_changed, 0);
    let report = parse_stdout(&with_changed);
    let results = report["results"].as_array().expect("results");
    assert!(results.iter().any(|result| result["id"] == "direct"));
    assert!(
        !results.iter().any(|result| result["id"] == "nearby"),
        "{report}"
    );
    assert_eq!(report["summary"]["nearby"], 0);
}

#[cfg(unix)]
#[test]
fn claims_rev_resolution_is_cached_across_claims() {
    let fixture = git_fixture();
    let claims: Vec<Value> = (0..25)
        .map(|index| {
            json!({
                "id": format!("claim-{index}"),
                "file": "src/limits.go",
                "start_line": 4,
                "end_line": 4,
                "snippet": "line 04 old",
                "rev": fixture.head
            })
        })
        .collect();
    let path = fixture._dir.path().join("many-claims.json");
    fs::write(&path, serde_json::to_vec(&json!(claims)).unwrap()).expect("claims");
    let (bin, log) = logged_git(&fixture);
    let output = run_cli_logged(
        &fixture,
        &bin,
        &log,
        &[
            "citations",
            "--claims",
            path.to_str().expect("claims"),
            "--file",
            "src/limits.go",
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["total"], 25);
    let invocations = fs::read_to_string(&log).expect("log");
    // Revision resolution only: the one-off repository-location probe
    // (`rev-parse --show-toplevel`, issue #153) is not a rev lookup.
    let rev_parses = invocations
        .lines()
        .filter(|line| line.contains("rev-parse --verify"))
        .count();
    assert_eq!(
        rev_parses, 1,
        "expected one rev-parse for shared rev, got {invocations}"
    );
}

#[test]
fn nested_result_lists_are_capped_with_truncation_metadata() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo");
    let property_count = MAX_NESTED_ITEMS + 5;
    let mut source = String::from("pub struct Wide {\n");
    for index in 0..property_count {
        source.push_str(&format!("    pub field_{index:03}: String,\n"));
    }
    source.push_str("}\n");
    write_file(&repo, "src/wide.rs", &source);
    let mut app = App::init(&repo).expect("init");
    let declaration = citation_at(&source, "src/wide.rs", 1);
    let properties: Vec<(String, PropertyDraft)> = (0..property_count)
        .map(|index| {
            let name = format!("field_{index:03}");
            let citation = citation_at(&source, "src/wide.rs", index as u32 + 2);
            (
                name,
                property(citation, SchemaType::String, None, None, true),
            )
        })
        .collect();
    let borrowed: Vec<(&str, PropertyDraft)> = properties
        .iter()
        .map(|(name, property)| (name.as_str(), property.clone()))
        .collect();
    submit_schema(&mut app, "Wide", declaration, borrowed);
    let found = run_find_schema(
        &repo,
        &FindSchemaArgs {
            schema: Some("Wide".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("wide schema");
    assert_eq!(found.total, 1);
    let wide = &found.matches[0];
    assert_eq!(wide.matched_properties.len(), MAX_NESTED_ITEMS);
    assert_eq!(wide.matched_properties_total, property_count);
    assert!(wide.matched_properties_truncated);

    // Changed-range cap and changed-lines expansion cap.
    let git_dir = tempdir().expect("git tempdir");
    let git_repo = git_dir.path().join("repo");
    fs::create_dir_all(&git_repo).expect("git repo");
    let mut base_many = String::new();
    let mut head_many = String::new();
    for index in 0..MAX_CHANGED_RANGES + 5 {
        base_many.push_str(&format!("old {index}\n"));
        base_many.push_str("separator\n");
        head_many.push_str(&format!("new {index}\n"));
        head_many.push_str("separator\n");
    }
    write_file(&git_repo, "many.txt", &base_many);
    let mut big_base = String::new();
    let mut big_head = String::new();
    for index in 0..MAX_CHANGED_LINES + 1 {
        big_base.push_str(&format!("old {index}\n"));
        big_head.push_str(&format!("new {index}\n"));
    }
    write_file(&git_repo, "big.txt", &big_base);
    git(&git_repo, &["init", "-q"]);
    let base = commit_all(&git_repo, "base");
    write_file(&git_repo, "many.txt", &head_many);
    write_file(&git_repo, "big.txt", &big_head);
    let head = commit_all(&git_repo, "head");
    let claims = json!([
        {
            "id": "many",
            "file": "many.txt",
            "start_line": 1,
            "end_line": (MAX_CHANGED_RANGES + 5) * 2,
            "snippet": "x"
        },
        {
            "id": "big",
            "file": "big.txt",
            "start_line": 1,
            "end_line": MAX_CHANGED_LINES + 1,
            "snippet": "x"
        }
    ]);
    let claims_path = git_dir.path().join("claims.json");
    fs::write(&claims_path, serde_json::to_vec(&claims).unwrap()).expect("claims");
    let range = format!("{base}..{head}");
    let output = run_cli(
        &git_repo,
        &[
            "citations",
            "--claims",
            claims_path.to_str().expect("claims"),
            "--changed",
            &range,
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    let results = report["results"].as_array().expect("results");
    let by_id = |id: &str| {
        results
            .iter()
            .find(|result| result["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}: {report}"))
    };
    let many = by_id("many");
    assert_eq!(
        many["changed_ranges"].as_array().expect("ranges").len(),
        MAX_CHANGED_RANGES
    );
    assert_eq!(many["changed_ranges_total"], MAX_CHANGED_RANGES + 5);
    assert_eq!(many["changed_ranges_truncated"], true);
    assert_eq!(
        many["changed_lines"].as_array().expect("lines").len(),
        MAX_CHANGED_RANGES
    );
    assert_eq!(many["changed_lines_total"], MAX_CHANGED_RANGES + 5);
    assert_eq!(many["changed_lines_truncated"], true);
    let big = by_id("big");
    assert_eq!(big["changed_ranges"].as_array().expect("ranges").len(), 1);
    assert_eq!(big["changed_ranges_total"], 1);
    assert_eq!(big["changed_ranges_truncated"], false);
    assert_eq!(
        big["changed_lines"].as_array().expect("lines").len(),
        MAX_CHANGED_LINES
    );
    assert_eq!(big["changed_lines_total"], MAX_CHANGED_LINES + 1);
    assert_eq!(big["changed_lines_truncated"], true);
}

#[test]
fn docs_exit_code_contract_covers_citations_claims_validation() {
    let docs = include_str!("../../../docs/cli-and-mcp.mdx");
    assert!(docs.contains("`nasca citations --claims` also exits `2`"));
    assert!(docs.contains("invalid_input"));
    assert!(docs.contains("at least\none of `snippet` or `symbols`"));
    assert!(!docs.contains("optional `snippet`, `symbols`"));
    assert!(docs.contains("App::open"));
    assert!(docs.contains("matched_properties_total"));
    assert!(docs.contains("changed_lines_truncated"));
}
