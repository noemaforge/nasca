//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::collections::BTreeMap;
use std::fs;

use nasca::app::{App, SchemaTaskInput, build_schema_task};
use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{RequestBodyDraft, SchemaType, SourceKind};
use nasca::mcp::tools::{FindSchemaArgs, UsagesArgs, run_find_schema, run_usages};
use serde_json::json;
use tempfile::tempdir;

use super::git_fixture::*;
use super::helpers::*;

#[test]
fn cli_citations_claims_file_and_lines_without_workspace() {
    let fixture = git_fixture();
    let claims = json!([
        {
            "id": "b",
            "file": "src/limits.go",
            "start_line": 8,
            "end_line": 8,
            "snippet": "line 08 near"
        },
        {
            "id": "a",
            "file": "src/limits.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "line 04 old",
            "symbols": ["line"]
        },
        {
            "id": "other",
            "file": "src/unchanged.go",
            "start_line": 2,
            "end_line": 2,
            "snippet": "same 2"
        }
    ]);
    let claims_path = fixture._dir.path().join("claims.json");
    fs::write(
        &claims_path,
        serde_json::to_vec_pretty(&claims).expect("serialize"),
    )
    .expect("write claims");

    let output = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--file",
            "src/limits.go",
            "--lines",
            "4-4",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["mode"], "citations");
    assert_eq!(report["query"]["kind"], "file");
    assert_eq!(report["query"]["file"], "src/limits.go");
    assert_eq!(report["query"]["line_start"], 4);
    assert_eq!(report["query"]["line_end"], 4);
    assert_eq!(report["total"], 1);
    assert_eq!(report["results"][0]["id"], "a");
    assert_eq!(report["results"][0]["claim"]["id"], "a");
    assert_eq!(report["results"][0]["status"], "matched");
    assert_eq!(report["results"][0]["comparable"], true);
    assert!(!fixture.repo.join(".nasca").exists());

    // No --lines: both claims in the file, sorted deterministically by line.
    let all = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--file",
            "src/limits.go",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--json",
        ],
    );
    assert_exit(&all, 0);
    let all_report = parse_stdout(&all);
    assert_eq!(all_report["total"], 2);
    assert_eq!(all_report["results"][0]["id"], "a");
    assert_eq!(all_report["results"][1]["id"], "b");

    // Paging is bounded and deterministic.
    let page = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--file",
            "src/limits.go",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--limit",
            "1",
            "--offset",
            "1",
            "--json",
        ],
    );
    assert_exit(&page, 0);
    let page_report = parse_stdout(&page);
    assert_eq!(page_report["total"], 2);
    assert_eq!(page_report["returned"], 1);
    assert_eq!(page_report["results"][0]["id"], "b");
    assert_eq!(page_report["truncated"], false);

    let bad_lines = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--file",
            "src/limits.go",
            "--lines",
            "0-2",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--json",
        ],
    );
    assert_exit(&bad_lines, 2);
    assert!(!fixture.repo.join(".nasca").exists());
}

#[test]
fn cli_citations_changed_context_renames_and_not_comparable() {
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
            "id": "direct-at-base-rev",
            "file": "src/limits.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "line 04 old",
            "rev": fixture.base
        },
        {
            "id": "nearby",
            "file": "src/limits.go",
            "start_line": 8,
            "end_line": 8,
            "snippet": "line 08 near"
        },
        {
            "id": "far",
            "file": "src/limits.go",
            "start_line": 25,
            "end_line": 25,
            "snippet": "line 25 far"
        },
        {
            "id": "removed",
            "file": "src/removed.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "removed 4"
        },
        {
            "id": "renamed",
            "file": "src/rename_old.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "rename 4"
        },
        {
            "id": "renamed-changed",
            "file": "src/rename_mod_old.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "rename mod 4 old"
        },
        {
            "id": "unchanged",
            "file": "src/unchanged.go",
            "start_line": 2,
            "end_line": 2,
            "snippet": "same 2"
        },
        {
            "id": "other-commit",
            "file": "src/unchanged.go",
            "start_line": 2,
            "end_line": 2,
            "snippet": "same 2",
            "rev": fixture.head
        }
    ]);
    let claims_path = fixture._dir.path().join("claims.json");
    fs::write(
        &claims_path,
        serde_json::to_vec_pretty(&claims).expect("serialize"),
    )
    .expect("write claims");
    let range = format!("{}..{}", fixture.base, fixture.head);

    let output = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--changed",
            &range,
            "--context",
            "3",
            "--json",
        ],
    );
    assert_exit(&output, 0);
    let report = parse_stdout(&output);
    assert_eq!(report["mode"], "citations");
    assert_eq!(report["query"]["kind"], "changed");
    assert_eq!(report["query"]["base_commit"], fixture.base);
    assert_eq!(report["query"]["head_commit"], fixture.head);
    assert_eq!(report["summary"]["not_comparable"], 1);
    assert!(report["summary"]["direct"].as_u64().is_some_and(|n| n >= 4));
    assert_eq!(report["summary"]["nearby"], 1);
    assert!(
        report["notes"]
            .as_array()
            .expect("notes")
            .iter()
            .any(|note| note
                .as_str()
                .is_some_and(|text| text.contains("do not assert"))),
        "{report}"
    );

    let results = report["results"].as_array().expect("results");
    let by_id = |id: &str| {
        results
            .iter()
            .find(|result| result["id"] == id)
            .unwrap_or_else(|| panic!("missing result {id}: {report}"))
    };
    let direct = by_id("direct");
    assert_eq!(direct["status"], "direct");
    assert_eq!(direct["direct"], true);
    assert_eq!(direct["nearby"], false);
    assert_eq!(direct["comparable"], true);
    assert_eq!(direct["changed_lines"], json!([4]));
    assert_eq!(direct["changed_ranges"][0]["kind"], "changed");
    assert_eq!(by_id("direct-at-base-rev")["direct"], true);

    let nearby = by_id("nearby");
    assert_eq!(nearby["status"], "nearby");
    assert_eq!(nearby["direct"], false);
    assert_eq!(nearby["nearby"], true);
    assert_eq!(nearby["changed_lines"], json!([11]));

    let removed = by_id("removed");
    assert_eq!(removed["status"], "direct");
    assert_eq!(removed["reason"], "removed");
    assert_eq!(removed["direct"], true);
    assert!(
        removed["changed_lines"]
            .as_array()
            .expect("changed lines")
            .contains(&json!(4)),
        "{removed}"
    );

    let renamed = by_id("renamed");
    assert_eq!(renamed["status"], "direct");
    assert_eq!(renamed["direct"], true);
    assert_eq!(renamed["reason"], "renamed");
    assert_eq!(renamed["renamed_to"], "src/rename_new.go");

    let renamed_changed = by_id("renamed-changed");
    assert_eq!(renamed_changed["direct"], true);
    assert_eq!(renamed_changed["renamed_to"], "src/rename_mod_new.go");
    assert_eq!(renamed_changed["changed_lines"], json!([4]));

    assert!(
        !results.iter().any(|result| result["id"] == "unchanged"),
        "unchanged claim must not be returned: {report}"
    );
    assert!(
        !results.iter().any(|result| result["id"] == "far"),
        "far claim outside context must not be returned: {report}"
    );
    let other_commit = by_id("other-commit");
    assert_eq!(other_commit["status"], "not_comparable");
    assert_eq!(other_commit["comparable"], false);
    assert_eq!(other_commit["reason"], "revMismatch");
    assert_eq!(other_commit["claim_commit"], fixture.head);
    assert!(
        other_commit["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("base A")),
        "{other_commit}"
    );
    assert!(!fixture.repo.join(".nasca").exists());

    // Results are in fixed deterministic order (file, line, id).
    let mut sorted = results.clone();
    sorted.sort_by(|left, right| {
        left["file"]
            .as_str()
            .cmp(&right["file"].as_str())
            .then_with(|| {
                left["start_line"]
                    .as_u64()
                    .cmp(&right["start_line"].as_u64())
            })
            .then_with(|| left["end_line"].as_u64().cmp(&right["end_line"].as_u64()))
            .then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
    });
    assert_eq!(results, sorted.as_slice());

    // Without --context, the nearby-only claim is not returned.
    let no_context = run_cli(
        &fixture.repo,
        &[
            "citations",
            "--claims",
            claims_path.to_str().expect("utf8 claims"),
            "--changed",
            &range,
            "--json",
        ],
    );
    assert_exit(&no_context, 0);
    let no_context_report = parse_stdout(&no_context);
    assert!(
        !no_context_report["results"]
            .as_array()
            .expect("results")
            .iter()
            .any(|result| result["id"] == "nearby"),
        "{no_context_report}"
    );
    assert!(!fixture.repo.join(".nasca").exists());
}

const PARTIAL_SOURCE: &str = r#"use axum::{Router, routing::get, Json};

pub struct Address {
    pub city: String,
}

pub struct User {
    pub id: String,
    pub dropped: String,
    pub address: Address,
}

pub struct Pending {
    pub value: String,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/users", get(get_users))
        .route("/api/partial", get(get_partial))
}

async fn get_users() -> Json<User> {
    let status: u16 = 200;
    Json(todo!())
}

async fn get_partial() -> Json<User> {
    let status: u16 = 200;
    Json(todo!())
}
"#;

#[test]
fn dropped_elements_are_excluded_and_unknown_grade_semantics_hold() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::create_dir_all(repo.join("src")).expect("src");
    fs::write(repo.join("src/models.rs"), PARTIAL_SOURCE).expect("source");
    let mut app = App::init(repo).expect("init");

    let address_decl = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub struct Address {");
    let city = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub city: String,");
    submit_schema(
        &mut app,
        "Address",
        address_decl,
        vec![("city", property(city, SchemaType::String, None, None, true))],
    );

    let user_decl = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub struct User {");
    let id = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub id: String,");
    let dropped = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub dropped: String,");
    let mut bad_dropped = dropped.clone();
    bad_dropped.snippet = "pub wrong: String,".to_owned();
    let address = citation_for(PARTIAL_SOURCE, "src/models.rs", "pub address: Address,");
    let mut bad_address = address.clone();
    bad_address.snippet = "pub wrong: Address,".to_owned();
    let submitted = submit_schema_fragment(
        &mut app,
        "User",
        user_decl,
        vec![
            ("id", property(id, SchemaType::String, None, None, true)),
            (
                "dropped",
                property(bad_dropped, SchemaType::String, Some("uuid"), None, true),
            ),
            (
                "address",
                property(bad_address, SchemaType::Object, None, Some("Address"), true),
            ),
        ],
    );
    assert!(submitted.dropped >= 2, "{submitted:?}");
    assert!(
        submitted
            .kept_elements
            .iter()
            .any(|element| element.pointer.ends_with("/properties/id"))
    );
    assert!(
        !submitted
            .kept_elements
            .iter()
            .any(|element| element.pointer.ends_with("/properties/dropped"))
    );

    let handler_line = line_of(PARTIAL_SOURCE, "async fn get_users");
    let users_submitted = submit_route_fragment(
        &mut app,
        Method::Get,
        "/api/users",
        Transport::Http,
        citation_for(
            PARTIAL_SOURCE,
            "src/models.rs",
            ".route(\"/api/users\", get(get_users))",
        ),
        citation_at(PARTIAL_SOURCE, "src/models.rs", handler_line),
        None,
        citation_at(PARTIAL_SOURCE, "src/models.rs", handler_line + 1),
        "User",
    );
    assert_eq!(users_submitted.dropped, 0, "{users_submitted:?}");

    let partial_handler_line = line_of(PARTIAL_SOURCE, "async fn get_partial");
    let bad_request_citation = citation_at(
        PARTIAL_SOURCE,
        "src/models.rs",
        line_of(PARTIAL_SOURCE, ".route(\"/api/partial\", get(get_partial))"),
    );
    let mut bad_request_citation = bad_request_citation;
    bad_request_citation.snippet = "not the cited route line".to_owned();
    let partial_submitted = submit_route_fragment(
        &mut app,
        Method::Get,
        "/api/partial",
        Transport::Http,
        citation_for(
            PARTIAL_SOURCE,
            "src/models.rs",
            ".route(\"/api/partial\", get(get_partial))",
        ),
        citation_at(PARTIAL_SOURCE, "src/models.rs", partial_handler_line),
        Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: true,
            schema_ref: Some("Address".to_owned()),
            properties: BTreeMap::new(),
            citation: bad_request_citation,
            description: None,
        }),
        citation_at(PARTIAL_SOURCE, "src/models.rs", partial_handler_line + 1),
        "User",
    );
    assert!(partial_submitted.dropped >= 1, "{partial_submitted:?}");
    assert!(
        !partial_submitted
            .kept_elements
            .iter()
            .any(|element| element.pointer.ends_with("/requestBody"))
    );

    // Enqueue a pending schema task with no verified fragment: its grade is
    // missing (unknown family), not observed.
    let pending_input = SchemaTaskInput::new(
        "Pending",
        SourceKind::DeterministicStatic,
        citation_for(PARTIAL_SOURCE, "src/models.rs", "pub struct Pending {"),
    );
    let pending_task = build_schema_task(&pending_input, &[]).expect("pending task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&pending_task)
        .expect("enqueue pending");

    let user = run_find_schema(
        repo,
        &FindSchemaArgs {
            schema: Some("User".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("find User");
    assert_eq!(user.total, 1);
    let user_match = &user.matches[0];
    assert_eq!(user_match.grade.as_deref(), Some("static"));
    assert!(user_match.citation.is_some());
    let property_names: Vec<&str> = user_match
        .matched_properties
        .iter()
        .map(|property| property.name.as_str())
        .collect();
    assert_eq!(property_names, ["id"], "{user_match:?}");
    assert_eq!(
        user_match.matched_properties[0].grade.as_deref(),
        Some("static")
    );
    assert!(user_match.matched_properties[0].citation.is_some());

    let dropped_property = run_find_schema(
        repo,
        &FindSchemaArgs {
            property: Some("dropped".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("dropped property filter");
    assert_eq!(dropped_property.total, 0);

    let dropped_format = run_find_schema(
        repo,
        &FindSchemaArgs {
            format: Some("uuid".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("dropped format filter");
    assert_eq!(dropped_format.total, 0);

    let unknown = run_find_schema(
        repo,
        &FindSchemaArgs {
            grade: Some("unknown".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("unknown grade");
    assert_eq!(unknown.total, 1, "{unknown:?}");
    assert_eq!(unknown.matches[0].schema, "Pending");
    assert!(unknown.matches[0].grade.is_none());

    let observed_false = run_find_schema(
        repo,
        &FindSchemaArgs {
            observed: Some(false),
            ..FindSchemaArgs::default()
        },
    )
    .expect("observed false");
    assert!(
        !observed_false
            .matches
            .iter()
            .any(|schema| schema.schema == "Pending"),
        "missing grade must not match observed:false: {observed_false:?}"
    );
    assert_eq!(observed_false.total, 2);

    let observed_true = run_find_schema(
        repo,
        &FindSchemaArgs {
            observed: Some(true),
            ..FindSchemaArgs::default()
        },
    )
    .expect("observed true");
    assert_eq!(observed_true.total, 0);

    // Dropped schema property refs and dropped route request refs are not
    // traversed by usages.
    let address_usages = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Address".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("address usages");
    assert_eq!(address_usages.total, 0, "{address_usages:?}");

    let user_usages = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("User".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("user usages");
    assert_eq!(user_usages.total, 2, "{user_usages:?}");
    assert_eq!(
        user_usages
            .operations
            .iter()
            .map(|usage| usage.operation.as_str())
            .collect::<Vec<_>>(),
        ["GET /api/partial", "GET /api/users"]
    );
}

#[test]
fn changed_diff_ignores_hunk_content_headers_and_handles_binary_and_quoted_paths() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo");
    write_file(&repo, "src/hunk.go", "header\n-- old\n++ old\ntail\n");
    write_file(&repo, "src/after.go", "a\nold\ntail\n");
    write_bytes(&repo, "bin.dat", b"\0\x01binary");
    write_bytes(&repo, "src/deleted \"space\" file.bin", b"\0old");
    write_file(&repo, "src/rename \"quoted\" old.txt", "q1\nq2\nq3\n");
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");

    write_file(&repo, "src/hunk.go", "header\n-- new\n++ new\ntail\n");
    write_file(&repo, "src/after.go", "a\nnew\ntail\n");
    write_bytes(&repo, "bin.dat", b"\0\x02binary");
    fs::remove_file(repo.join("src/deleted \"space\" file.bin")).expect("delete binary");
    fs::rename(
        repo.join("src/rename \"quoted\" old.txt"),
        repo.join("src/rename \"quoted\" new.txt"),
    )
    .expect("rename quoted");
    let head = commit_all(&repo, "head");

    let claims = json!([
        {
            "id": "hunk-removed",
            "file": "src/hunk.go",
            "start_line": 2,
            "end_line": 2,
            "snippet": "-- old"
        },
        {
            "id": "hunk-added",
            "file": "src/hunk.go",
            "start_line": 3,
            "end_line": 3,
            "snippet": "++ old"
        },
        {
            "id": "after",
            "file": "src/after.go",
            "start_line": 2,
            "end_line": 2,
            "snippet": "old"
        },
        {
            "id": "binary",
            "file": "bin.dat",
            "start_line": 1,
            "end_line": 1,
            "snippet": "binary"
        },
        {
            "id": "deleted-binary",
            "file": "src/deleted \"space\" file.bin",
            "start_line": 1,
            "end_line": 1,
            "snippet": "old"
        },
        {
            "id": "renamed-quoted",
            "file": "src/rename \"quoted\" old.txt",
            "start_line": 2,
            "end_line": 2,
            "snippet": "q2"
        }
    ]);
    let claims_path = dir.path().join("claims.json");
    fs::write(&claims_path, serde_json::to_vec(&claims).unwrap()).expect("claims");
    let range = format!("{base}..{head}");
    let output = run_cli(
        &repo,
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
    for id in ["hunk-removed", "hunk-added", "after"] {
        assert_eq!(by_id(id)["direct"], true, "{id}: {report}");
    }
    assert_eq!(by_id("hunk-removed")["changed_lines"], json!([2, 3]));
    assert_eq!(by_id("hunk-added")["changed_lines"], json!([2, 3]));
    assert_eq!(by_id("after")["changed_lines"], json!([2]));
    let binary = by_id("binary");
    assert_eq!(binary["direct"], true);
    assert_eq!(binary["reason"], "binary");
    assert_eq!(binary["changed_ranges"][0]["kind"], "binary");
    let deleted = by_id("deleted-binary");
    assert_eq!(deleted["direct"], true);
    assert_eq!(deleted["reason"], "removed");
    let renamed = by_id("renamed-quoted");
    assert_eq!(renamed["direct"], true);
    assert_eq!(renamed["reason"], "renamed");
    assert_eq!(renamed["renamed_to"], "src/rename \"quoted\" new.txt");
}

/// A file <-> symlink type change is one raw record but two patch sections.
/// It must not abort the whole range, and claims on it are reported removed.
#[cfg(unix)]
#[test]
fn changed_diff_handles_type_change_to_symlink() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir_all(repo.join("src")).expect("repo");
    write_file(&repo, "src/keep.go", "a\nb\nc\n");
    write_file(&repo, "src/link.go", "x\ny\n");
    git(&repo, &["init", "-q"]);
    let base = commit_all(&repo, "base");

    write_file(&repo, "src/keep.go", "a\nB\nc\n");
    fs::remove_file(repo.join("src/link.go")).expect("remove");
    std::os::unix::fs::symlink("keep.go", repo.join("src/link.go")).expect("symlink");
    let head = commit_all(&repo, "head");

    let claims = json!([
        {"id": "keep", "file": "src/keep.go", "start_line": 2, "end_line": 2, "snippet": "b"},
        {"id": "link", "file": "src/link.go", "start_line": 2, "end_line": 2, "snippet": "y"}
    ]);
    let claims_path = dir.path().join("claims.json");
    fs::write(&claims_path, serde_json::to_vec(&claims).unwrap()).expect("claims");
    let range = format!("{base}..{head}");
    let output = run_cli(
        &repo,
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
    assert_eq!(by_id("keep")["direct"], true, "{report}");
    assert_eq!(by_id("keep")["changed_lines"], json!([2]));
    let link = by_id("link");
    assert_eq!(link["direct"], true, "{report}");
    assert_eq!(link["reason"], "removed");
    assert_eq!(link["changed_lines"], json!([1, 2]));
}
