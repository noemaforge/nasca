//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::fs;
use std::process::Command;

use nasca::app::{App, FragmentEvidence};
use nasca::core::fragment::SchemaType;
use nasca::io::probe_runner::{ProbeRunSummary, StepSummary};
use nasca::io::store::ProbeRun;
use nasca::mcp::tools::{
    CitationsArgs, FindSchemaArgs, UsagesArgs, run_citations, run_find_schema, run_usages,
};
use nasca::query::{
    CitationsQuery, EvidenceQuery, FindSchemaQuery, UsagesQuery, citations, evidence, find_schemas,
    usages,
};
use serde_json::Value;
use tempfile::tempdir;

use super::helpers::*;

#[test]
fn usages_prefers_exact_schema_spelling_over_case_insensitive_match() {
    const SOURCE: &str = "pub struct User {\n    pub id: String,\n}\n\n#[allow(non_camel_case_types)]\npub struct user {\n    pub name: String,\n}\n";
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    fs::create_dir_all(repo.join("src")).expect("src dir");
    fs::write(repo.join("src/case.rs"), SOURCE).expect("write source");
    let mut app = App::init(repo).expect("init workspace");
    for (name, decl, field_line, field) in [
        ("User", "pub struct User {", "pub id: String,", "id"),
        ("user", "pub struct user {", "pub name: String,", "name"),
    ] {
        let declaration = citation_for(SOURCE, "src/case.rs", decl);
        let field_citation = citation_for(SOURCE, "src/case.rs", field_line);
        submit_schema(
            &mut app,
            name,
            declaration,
            vec![(
                field,
                property(field_citation, SchemaType::String, None, None, true),
            )],
        );
    }

    for (query, expected) in [("user", "user"), ("User", "User"), ("USER", "User")] {
        let found = run_usages(
            repo,
            &UsagesArgs {
                schema: Some(query.to_owned()),
                ..UsagesArgs::default()
            },
        )
        .expect("usages");
        assert!(found.resolved, "{query}");
        assert_eq!(found.schema, expected, "{query}");
    }
}

#[test]
fn find_schema_filters_pages_and_orders_deterministically() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    seed_models_workspace(repo);

    let all = run_find_schema(repo, &FindSchemaArgs::default()).expect("find all");
    assert_eq!(all.total, 5);
    let names: Vec<&str> = all
        .matches
        .iter()
        .map(|schema| schema.schema.as_str())
        .collect();
    assert_eq!(names, ["Address", "Node", "Ping", "Pong", "User"]);
    let again = run_find_schema(repo, &FindSchemaArgs::default()).expect("find all again");
    assert_eq!(all, again, "ordering must be deterministic");

    let by_schema = run_find_schema(
        repo,
        &FindSchemaArgs {
            schema: Some("use".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("schema filter");
    assert_eq!(by_schema.total, 1);
    assert_eq!(by_schema.matches[0].schema, "User");
    assert_eq!(by_schema.matches[0].matched_properties.len(), 4);

    let by_property = run_find_schema(
        repo,
        &FindSchemaArgs {
            property: Some("mail".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("property filter");
    assert_eq!(by_property.total, 1);
    assert_eq!(by_property.matches[0].schema, "User");
    assert_eq!(by_property.matches[0].matched_properties.len(), 1);
    let email = &by_property.matches[0].matched_properties[0];
    assert_eq!(email.name, "email");
    assert_eq!(email.pointer, "/components/schemas/User/properties/email");
    assert_eq!(email.schema_type, "string");
    assert_eq!(email.format.as_deref(), Some("email"));
    assert_eq!(
        email.citation.as_ref().map(|c| c.start_line),
        Some(line_of(MODELS_SOURCE, "pub email: String,"))
    );
    assert_eq!(email.grade.as_deref(), Some("static"));

    let by_type = run_find_schema(
        repo,
        &FindSchemaArgs {
            schema_type: Some("integer".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("type filter");
    assert_eq!(by_type.total, 1);
    assert_eq!(by_type.matches[0].schema, "User");
    assert_eq!(by_type.matches[0].matched_properties[0].name, "age");

    let by_format = run_find_schema(
        repo,
        &FindSchemaArgs {
            format: Some("uuid".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("format filter");
    assert_eq!(by_format.total, 1);
    assert_eq!(by_format.matches[0].matched_properties[0].name, "id");

    let by_grade = run_find_schema(
        repo,
        &FindSchemaArgs {
            grade: Some("static".to_owned()),
            observed: Some(false),
            ..FindSchemaArgs::default()
        },
    )
    .expect("grade filter");
    assert_eq!(by_grade.total, 5);
    let observed = run_find_schema(
        repo,
        &FindSchemaArgs {
            grade: Some("observed".to_owned()),
            ..FindSchemaArgs::default()
        },
    )
    .expect("observed filter");
    assert_eq!(observed.total, 0);

    let page_one = run_find_schema(
        repo,
        &FindSchemaArgs {
            limit: 2,
            ..FindSchemaArgs::default()
        },
    )
    .expect("page one");
    assert_eq!(page_one.total, 5);
    assert_eq!(page_one.returned, 2);
    assert!(page_one.truncated);
    let page_two = run_find_schema(
        repo,
        &FindSchemaArgs {
            limit: 2,
            offset: 2,
            ..FindSchemaArgs::default()
        },
    )
    .expect("page two");
    assert_eq!(
        page_two
            .matches
            .iter()
            .map(|schema| schema.schema.as_str())
            .collect::<Vec<_>>(),
        ["Ping", "Pong"]
    );
    assert!(page_two.truncated);

    let zero = run_find_schema(
        repo,
        &FindSchemaArgs {
            limit: 0,
            ..FindSchemaArgs::default()
        },
    )
    .expect_err("zero limit");
    assert_eq!(zero.code, "invalid_arguments");

    // Pure query and MCP wrapper agree.
    let app = App::open(repo).expect("open");
    let pure = find_schemas(
        &app,
        &FindSchemaQuery {
            schema: Some("User".to_owned()),
            limit: 20,
            ..FindSchemaQuery::default()
        },
    )
    .expect("pure find schema");
    assert_eq!(pure.total, 1);
}

#[test]
fn usages_follows_transitive_refs_and_terminates_cycles() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    seed_models_workspace(repo);

    let address = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Address".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("address usages");
    assert!(address.resolved);
    assert_eq!(address.schema, "Address");
    assert_eq!(address.total, 2);
    assert_eq!(address.operations.len(), 2);
    assert_eq!(address.operations[0].operation, "GET /api/addresses");
    assert_eq!(address.operations[0].depth, 0);
    assert_eq!(address.operations[0].schema_chain, vec!["Address"]);
    assert_eq!(address.operations[0].reference_path.len(), 1);
    assert!(address.operations[0].reference_path[0].ends_with("/responses/200/$ref"));
    let transitive = &address.operations[1];
    assert_eq!(transitive.operation, "GET /api/users");
    assert_eq!(transitive.depth, 1);
    assert_eq!(transitive.schema_chain, vec!["User", "Address"]);
    assert_eq!(transitive.reference_path.len(), 2);
    assert!(
        transitive.reference_path[0].starts_with("/paths/GET ~1api~1users"),
        "{:?}",
        transitive.reference_path
    );
    assert_eq!(
        transitive.reference_path[1],
        "/components/schemas/User/properties/address/$ref"
    );

    let by_pointer = run_usages(
        repo,
        &UsagesArgs {
            pointer: Some("/components/schemas/Address".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("pointer usages");
    assert_eq!(address.schema, by_pointer.schema);
    assert_eq!(address.operations, by_pointer.operations);
    assert_eq!(address.total, by_pointer.total);

    let paged = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Address".to_owned()),
            limit: 1,
            offset: 1,
            ..UsagesArgs::default()
        },
    )
    .expect("paged usages");
    assert_eq!(paged.total, 2);
    assert_eq!(paged.returned, 1);
    assert_eq!(paged.operations[0].operation, "GET /api/users");
    assert!(!paged.truncated);

    // Self-cycle: Node -> Node terminates and still finds the operation.
    let node = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Node".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("node usages");
    assert_eq!(node.total, 1);
    assert_eq!(node.operations[0].operation, "GET /api/nodes");
    assert_eq!(node.operations[0].schema_chain, vec!["Node"]);

    // Two-schema cycle Ping <-> Pong terminates and reports the chain.
    let ping = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("Ping".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("ping usages");
    assert_eq!(ping.total, 1);
    assert_eq!(ping.operations[0].operation, "GET /api/ping");
    assert_eq!(ping.operations[0].schema_chain, vec!["Pong", "Ping"]);
    assert_eq!(ping.operations[0].depth, 1);

    let missing = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("NoSuchSchema".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("missing schema");
    assert!(!missing.resolved);
    assert_eq!(missing.schema, "NoSuchSchema");
    assert_eq!(missing.total, 0);
    assert!(
        missing
            .notes
            .iter()
            .any(|note| note.contains("no stored schema"))
    );
    let missing_prefixed = run_usages(
        repo,
        &UsagesArgs {
            schema: Some("schema:Missing".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("missing prefixed schema");
    assert!(!missing_prefixed.resolved);
    assert_eq!(missing_prefixed.schema, "schema:Missing");
    assert_eq!(missing_prefixed.target, "schema:Missing");
    let missing_pointer = run_usages(
        repo,
        &UsagesArgs {
            pointer: Some("/components/schemas/Missing".to_owned()),
            ..UsagesArgs::default()
        },
    )
    .expect("missing pointer schema");
    assert!(!missing_pointer.resolved);
    assert_eq!(missing_pointer.schema, "/components/schemas/Missing");

    let blank = run_usages(repo, &UsagesArgs::default()).expect_err("blank target");
    assert_eq!(blank.code, "invalid_arguments");

    let app = App::open(repo).expect("open");
    let pure = usages(
        &app,
        &UsagesQuery {
            target: "Address".to_owned(),
            limit: 20,
            offset: 0,
        },
    )
    .expect("pure usages");
    assert_eq!(pure.total, 2);
}

#[test]
fn citations_inverts_evidence_and_filters_lines() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    seed_models_workspace(repo);

    let email_line = line_of(MODELS_SOURCE, "pub email: String,");
    let email = run_citations(
        repo,
        &CitationsArgs {
            file: "src/models.rs".to_owned(),
            lines: Some(email_line.to_string()),
            line_start: None,
            line_end: None,
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect("email citations");
    assert_eq!(email.total, 1);
    assert_eq!(
        email.matches[0].pointer,
        "/components/schemas/User/properties/email"
    );
    assert_eq!(
        email.matches[0]
            .citation
            .as_ref()
            .map(|citation| citation.start_line),
        Some(email_line)
    );
    assert_eq!(email.matches[0].grade, "static");

    // Invert nasca_evidence for schema:User: the matching entries must be
    // exactly the same elements (same fields, pointers, grades, citations).
    let app = App::open(repo).expect("open");
    let evidence_result = evidence(
        &app,
        &EvidenceQuery {
            target: "schema:User".to_owned(),
            element_kind: None,
            limit: 200,
            offset: 0,
        },
    )
    .expect("evidence");
    let mut expected: Vec<_> = evidence_result
        .evidence
        .into_iter()
        .filter(|entry| {
            entry
                .citation
                .as_ref()
                .is_some_and(|citation| citation.file == "src/models.rs")
        })
        .collect();
    expected.sort_by(|left, right| {
        let lc = left.citation.as_ref().expect("citation");
        let rc = right.citation.as_ref().expect("citation");
        lc.start_line
            .cmp(&rc.start_line)
            .then_with(|| lc.end_line.cmp(&rc.end_line))
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    let all_file = citations(
        &app,
        &CitationsQuery {
            file: "src/models.rs".to_owned(),
            line_start: None,
            line_end: None,
            limit: 200,
            offset: 0,
        },
    )
    .expect("file citations");
    let from_file: Vec<_> = all_file
        .matches
        .iter()
        .filter(|entry| entry.task_id == "schema:User")
        .cloned()
        .collect();
    assert_eq!(from_file, expected);

    // Deterministic ordering and paging across the file.
    let page_one = run_citations(
        repo,
        &CitationsArgs {
            file: "src/models.rs".to_owned(),
            lines: None,
            line_start: None,
            line_end: None,
            line: None,
            limit: 2,
            offset: 0,
        },
    )
    .expect("page one");
    let page_one_again = run_citations(
        repo,
        &CitationsArgs {
            file: "src/models.rs".to_owned(),
            lines: None,
            line_start: None,
            line_end: None,
            line: None,
            limit: 2,
            offset: 0,
        },
    )
    .expect("page one again");
    assert_eq!(page_one, page_one_again);
    assert_eq_sorted(&page_one.matches);
    assert_eq!(page_one.returned, 2);
    assert!(page_one.truncated);
    let page_two = run_citations(
        repo,
        &CitationsArgs {
            file: "src/models.rs".to_owned(),
            lines: None,
            line_start: None,
            line_end: None,
            line: None,
            limit: 2,
            offset: 2,
        },
    )
    .expect("page two");
    assert_ne!(page_one.matches, page_two.matches);

    let invalid_lines = run_citations(
        repo,
        &CitationsArgs {
            file: "src/models.rs".to_owned(),
            lines: Some("20-10".to_owned()),
            line_start: None,
            line_end: None,
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("invalid lines");
    assert_eq!(invalid_lines.code, "invalid_arguments");
    let blank = run_citations(
        repo,
        &CitationsArgs {
            file: "  ".to_owned(),
            lines: None,
            line_start: None,
            line_end: None,
            line: None,
            limit: 20,
            offset: 0,
        },
    )
    .expect_err("blank file");
    assert_eq!(blank.code, "invalid_arguments");
}

#[test]
fn observed_evidence_inverts_exactly_with_route_identities() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path();
    seed_models_workspace(repo);
    let mut app = App::open(repo).expect("open");

    let probe_run = ProbeRun {
        id: None,
        base_url: "http://127.0.0.1:9090".to_owned(),
        started_at: "2026-01-01T00:00:00Z".to_owned(),
        finished_at: Some("2026-01-01T00:00:01Z".to_owned()),
        summary_json: Some(
            serde_json::to_string(&ProbeRunSummary {
                base_url: "http://127.0.0.1:9090".to_owned(),
                auth_configured: false,
                steps: vec![StepSummary {
                    name: "get-api-users".to_owned(),
                    method: "GET".to_owned(),
                    path_template: "/api/users".to_owned(),
                    status: Some(200),
                    status_matched: true,
                    expected_status: vec![200],
                    unauthenticated_status: None,
                    saved_variables: Vec::new(),
                    response_json_present: true,
                    response_content_type: Some("application/json".to_owned()),
                    error: None,
                    negative: None,
                }],
                all_statuses_matched: true,
                has_errors: false,
            })
            .expect("summary json"),
        ),
    };
    let probe_run_id = app
        .store_mut()
        .expect("store")
        .insert_probe_run(&probe_run)
        .expect("insert probe run");

    let route_pointer = "/paths/GET ~1api~1users/responses/200";
    let email_pointer = "/components/schemas/User/properties/email";
    for (task_id, pointer, grade) in [
        ("route:GET /api/users", route_pointer, "observed:2"),
        ("schema:User", email_pointer, "observed:1"),
    ] {
        let store = app.store_mut().expect("store");
        let mut row = store
            .get_verified_fragment(task_id)
            .expect("get fragment")
            .expect("fragment row");
        let mut evidence: FragmentEvidence =
            serde_json::from_str(&row.evidence_json).expect("evidence json");
        let record = evidence
            .kept
            .iter_mut()
            .find(|record| record.pointer == pointer)
            .unwrap_or_else(|| panic!("missing kept pointer {pointer}"));
        record.evidence = grade.to_owned();
        row.evidence_json = serde_json::to_string(&evidence).expect("serialize evidence");
        store
            .upsert_verified_fragment(&row)
            .expect("store observed evidence");
    }

    let route_evidence = evidence(
        &app,
        &EvidenceQuery {
            target: "route:GET /api/users".to_owned(),
            element_kind: None,
            limit: 200,
            offset: 0,
        },
    )
    .expect("route evidence");
    let route_entry = route_evidence
        .evidence
        .iter()
        .find(|entry| entry.pointer == route_pointer)
        .unwrap_or_else(|| panic!("missing route evidence: {route_evidence:?}"));
    assert_eq!(route_entry.grade, "observed:2");
    assert_eq!(route_entry.source_stage, "probe");
    assert_eq!(route_entry.observed_runs.len(), 1);
    assert_eq!(
        route_entry.observed_runs[0].probe_run_id,
        Some(probe_run_id)
    );
    assert_eq!(route_entry.observed_runs[0].steps, vec!["get-api-users"]);

    let schema_evidence = evidence(
        &app,
        &EvidenceQuery {
            target: "schema:User".to_owned(),
            element_kind: None,
            limit: 200,
            offset: 0,
        },
    )
    .expect("schema evidence");
    let email_entry = schema_evidence
        .evidence
        .iter()
        .find(|entry| entry.pointer == email_pointer)
        .unwrap_or_else(|| panic!("missing schema evidence: {schema_evidence:?}"));
    assert_eq!(email_entry.grade, "observed:1");
    assert_eq!(email_entry.source_stage, "probe");
    assert_eq!(email_entry.observed_runs.len(), 1);
    assert_eq!(
        email_entry.observed_runs[0].probe_run_id,
        Some(probe_run_id)
    );
    assert_eq!(email_entry.observed_runs[0].steps, vec!["get-api-users"]);

    let cited = citations(
        &app,
        &CitationsQuery {
            file: "src/models.rs".to_owned(),
            line_start: None,
            line_end: None,
            limit: 200,
            offset: 0,
        },
    )
    .expect("citations");
    let cited_route = cited
        .matches
        .iter()
        .find(|entry| entry.pointer == route_pointer)
        .unwrap_or_else(|| panic!("route not cited: {cited:?}"));
    let cited_email = cited
        .matches
        .iter()
        .find(|entry| entry.pointer == email_pointer)
        .unwrap_or_else(|| panic!("email not cited: {cited:?}"));
    assert_eq!(cited_route, route_entry);
    assert_eq!(cited_email, email_entry);
}

fn assert_eq_sorted(matches: &[nasca::explain::ElementExplanation]) {
    let mut sorted = matches.to_vec();
    sorted.sort_by(|left, right| {
        let lc = left.citation.as_ref().expect("citation");
        let rc = right.citation.as_ref().expect("citation");
        lc.file
            .cmp(&rc.file)
            .then_with(|| lc.start_line.cmp(&rc.start_line))
            .then_with(|| lc.end_line.cmp(&rc.end_line))
            .then_with(|| left.pointer.cmp(&right.pointer))
            .then_with(|| left.task_id.cmp(&right.task_id))
    });
    assert_eq!(matches, sorted.as_slice());
}

#[test]
fn cli_citations_contract_and_query_parity() {
    let dir = tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    seed_models_workspace(&repo);
    let email_line = line_of(MODELS_SOURCE, "pub email: String,");

    let citations_output = Command::new(BIN)
        .args([
            "citations",
            "--repo",
            repo.to_str().expect("utf8 repo"),
            "--file",
            "src/models.rs",
            "--lines",
            &email_line.to_string(),
            "--json",
        ])
        .output()
        .expect("run citations CLI");
    assert!(
        citations_output.status.success(),
        "citations failed: {}",
        String::from_utf8_lossy(&citations_output.stderr)
    );
    let citations_json: Value =
        serde_json::from_slice(&citations_output.stdout).expect("citations json");
    assert_eq!(citations_json["total"], 1);
    assert_eq!(
        citations_json["matches"][0]["pointer"],
        "/components/schemas/User/properties/email"
    );

    let schema_output = Command::new(BIN)
        .args([
            "find-schema",
            "--repo",
            repo.to_str().expect("utf8 repo"),
            "--schema",
            "User",
            "--type",
            "integer",
            "--json",
        ])
        .output()
        .expect("run find-schema CLI");
    assert!(
        schema_output.status.success(),
        "find-schema failed: {}",
        String::from_utf8_lossy(&schema_output.stderr)
    );
    let schema_json: Value = serde_json::from_slice(&schema_output.stdout).expect("schema json");
    assert_eq!(schema_json["total"], 1);
    assert_eq!(
        schema_json["matches"][0]["matched_properties"][0]["name"],
        "age"
    );

    let usages_output = Command::new(BIN)
        .args([
            "usages",
            "--repo",
            repo.to_str().expect("utf8 repo"),
            "--schema",
            "Address",
            "--json",
        ])
        .output()
        .expect("run usages CLI");
    assert!(
        usages_output.status.success(),
        "usages failed: {}",
        String::from_utf8_lossy(&usages_output.stderr)
    );
    let usages_json: Value = serde_json::from_slice(&usages_output.stdout).expect("usages json");
    assert_eq!(usages_json["total"], 2);
    assert_eq!(usages_json["schema"], "Address");
}
