//! End-to-end stdio protocol test for `nasca mcp --repo PATH`.
//!
//! Spawns the real binary with `CARGO_BIN_EXE_nasca` and speaks rmcp's stdio
//! framing: newline-delimited JSON-RPC 2.0, one JSON object per line, no
//! `Content-Length` headers. Every read is time-bounded and the child is
//! killed on failure so the test cannot hang.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::helpers::*;

// ---------------------------------------------------------------------------
// Query tools (issue #130)
// ---------------------------------------------------------------------------

/// Initialize a stdio server against `repo` and complete the MCP handshake.
fn start_query_server(repo: &Path) -> McpChild {
    let mut server = McpChild::spawn(repo);
    let init = server.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nasca-stdio-query-test", "version": "0.1.0" },
        }),
    );
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    server.notify("notifications/initialized", json!({}));
    server
}

/// 1-based line of the unique `needle` in `source`.
fn line_of(source: &str, needle: &str) -> u32 {
    let matches: Vec<u32> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, _)| index as u32 + 1)
        .collect();
    assert_eq!(matches.len(), 1, "expected one fixture line for {needle:?}");
    matches[0]
}

/// One-line citation for the unique `needle` in `AXUM_SOURCE`.
fn source_citation(source: &str, needle: &str) -> Value {
    let line = line_of(source, needle);
    let snippet = source
        .lines()
        .nth(line as usize - 1)
        .expect("fixture line")
        .to_owned();
    json!({
        "file": "src/server.rs",
        "start_line": line,
        "end_line": line,
        "snippet": snippet,
    })
}

/// Init + discover + submit the fixture schema and route, leaving stored
/// evidence the query tools can read.
fn seed_query_workspace(server: &mut McpChild) {
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));
    assert_success_tool_result(&server.call_tool(3, "nasca_discover", json!({})));

    let next = assert_success_tool_result(&server.call_tool(4, "nasca_next", json!({})));
    assert_eq!(next["tasks"][0]["task_id"], "schema:RunSummary");
    let claim = next["claim_id"].as_str().expect("schema claim").to_owned();
    let schema = json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": source_citation(AXUM_SOURCE, "pub struct RunSummary {"),
        "properties": {}
    });
    let submitted = assert_success_tool_result(&server.call_tool(
        5,
        "nasca_submit",
        json!({ "claim_id": claim, "fragment": schema }),
    ));
    assert_eq!(submitted["dropped"], 0, "{submitted}");

    let next = assert_success_tool_result(&server.call_tool(6, "nasca_next", json!({})));
    assert_eq!(next["tasks"][0]["task_id"], "route:GET /api/runs");
    let claim = next["claim_id"].as_str().expect("route claim").to_owned();
    let route = json!({
        "kind": "route",
        "task_id": "route:GET /api/runs",
        "method": "GET",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": source_citation(AXUM_SOURCE, ".route(\"/api/runs\""),
        "handler_citation": source_citation(AXUM_SOURCE, "async fn get_runs()"),
        "summary": "List simulation runs",
        "responses": {
            "200": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "citation": source_citation(AXUM_SOURCE, "Json(summary)")
            }
        }
    });
    let submitted = assert_success_tool_result(&server.call_tool(
        7,
        "nasca_submit",
        json!({ "claim_id": claim, "fragment": route }),
    ));
    assert_eq!(submitted["dropped"], 0, "{submitted}");
}

#[test]
fn stdio_server_find_operation_returns_matches_and_errors() {
    let (_dir, repo) = axum_repo();
    let mut server = start_query_server(&repo);
    seed_query_workspace(&mut server);

    let found = assert_success_tool_result(&server.call_tool(
        10,
        "nasca_find_operation",
        json!({ "method": "get", "path": "runs" }),
    ));
    assert_eq!(found["total"], 1);
    assert_eq!(found["matches"][0]["task_id"], "route:GET /api/runs");
    assert_eq!(found["matches"][0]["method"], "GET");
    assert_eq!(
        found["matches"][0]["spec_pointer"],
        "/paths/GET ~1api~1runs"
    );
    assert_eq!(found["matches"][0]["service"], "api");
    assert_eq!(found["matches"][0]["tag"], "runs");
    assert!(
        found["matches"][0]["evidence"]["kept"]
            .as_u64()
            .is_some_and(|kept| kept >= 2),
        "{found}"
    );

    let by_handler = assert_success_tool_result(&server.call_tool(
        11,
        "nasca_find_operation",
        json!({ "handler": "get_runs" }),
    ));
    assert_eq!(by_handler["total"], 1);
    let pattern = assert_success_tool_result(&server.call_tool(
        12,
        "nasca_find_operation",
        json!({ "pattern": "/api/*" }),
    ));
    assert_eq!(pattern["total"], 1);
    let miss = assert_success_tool_result(&server.call_tool(
        13,
        "nasca_find_operation",
        json!({ "query": "no-such-operation" }),
    ));
    assert_eq!(miss["total"], 0);
    let limited = assert_success_tool_result(&server.call_tool(
        14,
        "nasca_find_operation",
        json!({ "limit": 1, "offset": 1 }),
    ));
    assert_eq!(limited["total"], 1);
    assert_eq!(limited["returned"], 0);

    let invalid = server.call_tool(15, "nasca_find_operation", json!({ "limit": 0 }));
    assert_error_tool_result(&invalid, "invalid_arguments");
    let bad_type = server.call_tool(16, "nasca_find_operation", json!({ "offset": "first" }));
    assert_error_tool_result(&bad_type, "invalid_arguments");

    server.finish();
}

#[test]
fn stdio_server_impact_resolves_schema_file_and_missing_targets() {
    let (_dir, repo) = axum_repo();
    let mut server = start_query_server(&repo);
    seed_query_workspace(&mut server);

    let schema = assert_success_tool_result(&server.call_tool(
        10,
        "nasca_impact",
        json!({ "target": "RunSummary" }),
    ));
    assert_eq!(schema["resolved"], true);
    assert!(
        schema["dependent_routes"]
            .as_array()
            .expect("routes")
            .iter()
            .any(|route| route["task_id"] == "route:GET /api/runs"),
        "{schema}"
    );

    let file = assert_success_tool_result(&server.call_tool(
        11,
        "nasca_impact",
        json!({
            "target": "src/server.rs",
            "line": line_of(AXUM_SOURCE, "pub struct RunSummary {"),
        }),
    ));
    assert_eq!(file["resolved"], true);
    assert!(
        file["citing_fragments"]
            .as_array()
            .expect("citations")
            .iter()
            .any(|citation| citation["citation"]["file"] == "src/server.rs"),
        "{file}"
    );

    let missing = assert_success_tool_result(&server.call_tool(
        12,
        "nasca_impact",
        json!({ "target": "no-such-target" }),
    ));
    assert_eq!(missing["resolved"], false);
    assert_eq!(missing["counts"]["matched_tasks"], 0);

    let blank = server.call_tool(13, "nasca_impact", json!({ "target": "   " }));
    assert_error_tool_result(&blank, "invalid_arguments");
    let zero_line = server.call_tool(
        14,
        "nasca_impact",
        json!({ "target": "src/server.rs", "line": 0 }),
    );
    assert_error_tool_result(&zero_line, "invalid_arguments");

    server.finish();
}

#[test]
fn stdio_server_unknowns_lists_unknown_rows_and_bounds_output() {
    let (_dir, repo) = axum_repo();
    let mut server = start_query_server(&repo);
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));
    assert_success_tool_result(&server.call_tool(3, "nasca_discover", json!({})));

    let all = assert_success_tool_result(&server.call_tool(4, "nasca_unknowns", json!({})));
    assert!(
        all["rows"].as_array().is_some_and(|rows| !rows.is_empty()),
        "{all}"
    );
    assert!(
        all["groups"]
            .as_array()
            .is_some_and(|groups| !groups.is_empty()),
        "{all}"
    );
    assert!(all["totals"]["unknown"].as_u64().is_some_and(|n| n > 0));

    let operation = assert_success_tool_result(&server.call_tool(
        5,
        "nasca_unknowns",
        json!({ "capability": "operation" }),
    ));
    assert!(
        operation["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|row| row["capability"] == "operation"),
        "{operation}"
    );

    let one =
        assert_success_tool_result(&server.call_tool(6, "nasca_unknowns", json!({ "limit": 1 })));
    assert_eq!(one["rows"].as_array().expect("rows").len(), 1);
    assert_eq!(one["returned_rows"], 1);
    assert_eq!(one["truncated"], true);

    let invalid = server.call_tool(7, "nasca_unknowns", json!({ "limit": 0 }));
    assert_error_tool_result(&invalid, "invalid_arguments");

    server.finish();
}

#[test]
fn stdio_server_evidence_returns_grades_and_errors() {
    let (_dir, repo) = axum_repo();
    let mut server = start_query_server(&repo);
    seed_query_workspace(&mut server);

    let route = assert_success_tool_result(&server.call_tool(
        10,
        "nasca_evidence",
        json!({ "target": "route:GET /api/runs" }),
    ));
    assert_eq!(route["resolved"], true);
    assert_eq!(route["task"]["task_id"], "route:GET /api/runs");
    let evidence = route["evidence"].as_array().expect("evidence");
    assert!(!evidence.is_empty(), "{route}");
    for entry in evidence {
        assert!(
            entry["grade"]
                .as_str()
                .is_some_and(|grade| !grade.is_empty())
        );
        assert!(
            entry["source_stage"]
                .as_str()
                .is_some_and(|stage| !stage.is_empty())
        );
        assert!(
            entry["pointer"]
                .as_str()
                .is_some_and(|pointer| pointer.starts_with("/paths/GET ~1api~1runs"))
        );
    }

    let bounded = assert_success_tool_result(&server.call_tool(
        11,
        "nasca_evidence",
        json!({ "target": "route:GET /api/runs", "limit": 1 }),
    ));
    assert_eq!(bounded["evidence"].as_array().expect("evidence").len(), 1);
    assert_eq!(bounded["truncated"], true);

    let missing = assert_success_tool_result(&server.call_tool(
        12,
        "nasca_evidence",
        json!({ "target": "no-such-target" }),
    ));
    assert_eq!(missing["resolved"], false);
    assert!(
        missing["evidence"]
            .as_array()
            .is_some_and(|rows| rows.is_empty())
    );

    let bad_kind = server.call_tool(
        13,
        "nasca_evidence",
        json!({ "target": "route:GET /api/runs", "kind": "not-a-kind" }),
    );
    assert_error_tool_result(&bad_kind, "invalid_arguments");
    let blank = server.call_tool(14, "nasca_evidence", json!({ "target": "  " }));
    assert_error_tool_result(&blank, "invalid_arguments");

    server.finish();
}

#[test]
fn stdio_server_changes_reports_bounded_contract_diff() {
    if !git_available() {
        eprintln!("skipping MCP stdio changes test: git is not available");
        return;
    }
    let spec_v1 = r#"openapi: "3.1.0"
info:
  title: Fixture
  version: "1.0.0"
paths:
  /api/runs:
    get:
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                type: object
                properties:
                  id:
                    type: string
"#;
    let spec_v2 = spec_v1.replace(
        "                  id:\n                    type: string\n",
        "                  id:\n                    type: integer\n",
    ) + r#"  /api/runs/{id}:
    get:
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: ok
"#;
    let (_dir, repo) = write_repo(&[
        ("Cargo.toml", AXUM_CARGO),
        ("src/server.rs", AXUM_SOURCE),
        ("openapi.yaml", spec_v1),
        ("evidence.json", "{\"elements\": {}}\n"),
    ]);
    git(&repo, &["init", "-q"]);
    let first = git_commit(&repo, "contract v1");

    let mut server = start_query_server(&repo);
    assert_success_tool_result(&server.call_tool(2, "nasca_init", json!({})));

    fs::write(repo.join("openapi.yaml"), &spec_v2).expect("write v2");
    let second = git_commit(&repo, "contract v2");

    // `from` defaults to the workspace pin recorded by nasca_init.
    let report = assert_success_tool_result(&server.call_tool(
        3,
        "nasca_changes",
        json!({ "to": second, "spec": "openapi.yaml", "limit": 1 }),
    ));
    assert_eq!(report["report"]["from"]["commit"], first);
    assert_eq!(report["report"]["to"]["commit"], second);
    assert_eq!(report["report"]["spec_path"], "openapi.yaml");
    assert!(
        report["total_changes"]
            .as_u64()
            .is_some_and(|total| total >= 1),
        "{report}"
    );
    assert_eq!(report["returned_changes"], 1);
    assert_eq!(
        report["report"]["changes"]
            .as_array()
            .expect("changes")
            .len(),
        1
    );
    assert_eq!(
        report["truncated"],
        report["total_changes"].as_u64().unwrap() > 1
    );

    let bad_ref = server.call_tool(
        4,
        "nasca_changes",
        json!({ "from": "no-such-ref", "spec": "openapi.yaml" }),
    );
    assert_error_tool_result(&bad_ref, "invalid_git_ref");
    let escaping = server.call_tool(
        5,
        "nasca_changes",
        json!({ "from": first, "to": second, "spec": "../outside.yaml" }),
    );
    assert_error_tool_result(&escaping, "invalid_arguments");
    let invalid = server.call_tool(6, "nasca_changes", json!({ "limit": 0 }));
    assert_error_tool_result(&invalid, "invalid_arguments");

    server.finish();
}

#[test]
fn stdio_server_query_extensions_return_bounded_results_and_errors() {
    let (_dir, repo) = axum_repo();
    let mut server = start_query_server(&repo);
    seed_query_workspace(&mut server);

    let schemas = assert_success_tool_result(&server.call_tool(
        10,
        "nasca_find_schema",
        json!({ "schema": "Run" }),
    ));
    assert_eq!(schemas["total"], 1);
    assert_eq!(schemas["matches"][0]["schema"], "RunSummary");
    assert_eq!(
        schemas["matches"][0]["pointer"],
        "/components/schemas/RunSummary"
    );
    assert!(schemas["matches"][0]["matched_properties"].is_array());
    let paged_schema = assert_success_tool_result(&server.call_tool(
        11,
        "nasca_find_schema",
        json!({ "schema": "Run", "limit": 1, "offset": 1 }),
    ));
    assert_eq!(paged_schema["total"], 1);
    assert_eq!(paged_schema["returned"], 0);

    let usages = assert_success_tool_result(&server.call_tool(
        12,
        "nasca_usages",
        json!({ "schema": "RunSummary" }),
    ));
    assert_eq!(usages["resolved"], true);
    assert_eq!(usages["total"], 1);
    assert_eq!(usages["operations"][0]["operation"], "GET /api/runs");
    assert_eq!(
        usages["operations"][0]["schema_chain"],
        json!(["RunSummary"])
    );
    assert!(
        usages["operations"][0]["reference_path"]
            .as_array()
            .is_some_and(|path| path.len() == 1),
        "{usages}"
    );
    let usages_pointer = assert_success_tool_result(&server.call_tool(
        13,
        "nasca_usages",
        json!({ "pointer": "/components/schemas/RunSummary" }),
    ));
    assert_eq!(usages_pointer["total"], 1);

    let struct_line = line_of(AXUM_SOURCE, "pub struct RunSummary {");
    let citations = assert_success_tool_result(&server.call_tool(
        14,
        "nasca_citations",
        json!({ "file": "src/server.rs", "lines": format!("{struct_line}-{struct_line}") }),
    ));
    assert_eq!(citations["total"], 1);
    assert_eq!(
        citations["matches"][0]["pointer"],
        "/components/schemas/RunSummary"
    );
    assert_eq!(citations["matches"][0]["citation"]["file"], "src/server.rs");
    let citation_range = assert_success_tool_result(&server.call_tool(
        15,
        "nasca_citations",
        json!({ "file": "src/server.rs", "line_start": struct_line, "line_end": struct_line }),
    ));
    assert_eq!(citation_range["total"], 1);

    let bad_usages = server.call_tool(16, "nasca_usages", json!({}));
    assert_error_tool_result(&bad_usages, "invalid_arguments");
    let bad_citations = server.call_tool(
        17,
        "nasca_citations",
        json!({ "file": "src/server.rs", "lines": "9-2" }),
    );
    assert_error_tool_result(&bad_citations, "invalid_arguments");
    let bad_schema_limit = server.call_tool(18, "nasca_find_schema", json!({ "limit": 0 }));
    assert_error_tool_result(&bad_schema_limit, "invalid_arguments");
    let unpaired_start = server.call_tool(
        19,
        "nasca_citations",
        json!({ "file": "src/server.rs", "line_start": struct_line }),
    );
    assert_error_tool_result(&unpaired_start, "invalid_arguments");
    let unpaired_end = server.call_tool(
        20,
        "nasca_citations",
        json!({ "file": "src/server.rs", "line_end": struct_line }),
    );
    assert_error_tool_result(&unpaired_end, "invalid_arguments");
    let zero_line = server.call_tool(
        21,
        "nasca_citations",
        json!({ "file": "src/server.rs", "line": 0 }),
    );
    assert_error_tool_result(&zero_line, "invalid_arguments");

    server.finish();
}
