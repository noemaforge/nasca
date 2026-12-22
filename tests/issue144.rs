//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, RouteTaskInput, SchemaTaskInput, build_route_task, build_schema_task};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, PropertyDraft, ResponseDraft, RouteFragment, SchemaFragment,
    SchemaType, SourceKind,
};
use nasca::io::store::TaskKind;
use nasca::mcp::tools::{
    CitationsArgs, FindSchemaArgs, UsagesArgs, run_citations, run_find_schema, run_usages,
};
use nasca::query::{
    CitationsQuery, EvidenceQuery, FindSchemaQuery, UsagesQuery, citations, evidence, find_schemas,
    usages,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");

const MODELS_SOURCE: &str = r#"use axum::{Router, routing::get, Json};

pub struct Address {
    pub city: String,
}

pub struct User {
    pub id: String,
    pub email: String,
    pub age: i64,
    pub address: Address,
}

pub struct Node {
    pub next: Node,
}

pub struct Ping {
    pub pong: Pong,
}

pub struct Pong {
    pub ping: Ping,
}

pub fn build() -> Router {
    Router::new()
        .route("/api/addresses", get(get_addresses))
        .route("/api/users", get(get_users))
        .route("/api/nodes", get(get_nodes))
        .route("/api/ping", get(get_ping))
}

async fn get_addresses() -> Json<Address> {
    let status: u16 = 200;
    Json(todo!())
}

async fn get_users() -> Json<User> {
    let status: u16 = 200;
    Json(todo!())
}

async fn get_nodes() -> Json<Node> {
    let status: u16 = 200;
    Json(todo!())
}

async fn get_ping() -> Json<Pong> {
    let status: u16 = 200;
    Json(todo!())
}
"#;

fn line_of(source: &str, needle: &str) -> u32 {
    let matches: Vec<u32> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, _)| index as u32 + 1)
        .collect();
    assert_eq!(matches.len(), 1, "expected unique line for {needle:?}");
    matches[0]
}

fn citation_at(source: &str, file: &str, line: u32) -> Citation {
    let snippet = source
        .lines()
        .nth(line as usize - 1)
        .unwrap_or_else(|| panic!("line {line} missing"))
        .to_owned();
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet,
    }
}

fn citation_for(source: &str, file: &str, needle: &str) -> Citation {
    citation_at(source, file, line_of(source, needle))
}

fn property(
    citation: Citation,
    schema_type: SchemaType,
    format: Option<&str>,
    schema_ref: Option<&str>,
    required: bool,
) -> PropertyDraft {
    PropertyDraft {
        schema_type,
        format: format.map(str::to_owned),
        schema_ref: schema_ref.map(str::to_owned),
        nullable: false,
        required,
        citation,
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}

fn submit_schema(
    app: &mut App,
    name: &str,
    declaration: Citation,
    properties: Vec<(&str, PropertyDraft)>,
) {
    let mut input =
        SchemaTaskInput::new(name, SourceKind::DeterministicStatic, declaration.clone());
    for (property_name, property) in &properties {
        input = input.with_property_span(*property_name, property.citation.clone());
    }
    let task = build_schema_task(&input, &[]).expect("build schema task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue schema task");
    let batch = app.next(Some(TaskKind::Schema), 1).expect("claim schema");
    assert_eq!(batch.tasks[0].task_id, format!("schema:{name}"));
    let fragment = SchemaFragment {
        task_id: format!("schema:{name}"),
        name: name.to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: declaration,
        description: None,
        properties: properties
            .into_iter()
            .map(|(property_name, property)| (property_name.to_owned(), property))
            .collect(),
    };
    let submitted = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment))
        .expect("submit schema");
    assert_eq!(
        submitted.dropped, 0,
        "schema {name} had drops: {submitted:?}"
    );
}

fn submit_route(
    app: &mut App,
    path: &str,
    operation: Citation,
    handler: Citation,
    status: Citation,
    schema_ref: &str,
) {
    let mut input = RouteTaskInput::new(
        Method::Get,
        path,
        Transport::Http,
        DiscoverySource::AdapterStatic,
        operation.clone(),
        Some(handler.clone()),
    );
    input.schema_seed_unknown = Some(false);
    let task = build_route_task(&input, &[]).expect("build route task");
    app.store_mut()
        .expect("store")
        .enqueue_task(&task)
        .expect("enqueue route task");
    let batch = app.next(Some(TaskKind::Route), 1).expect("claim route");
    let route = RouteFragment {
        task_id: format!("route:GET {path}"),
        method: Method::Get,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: operation,
        handler_citation: handler,
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                content_type: Some("application/json".to_owned()),
                schema_ref: Some(schema_ref.to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: status,
                description: None,
            },
        )]),
    };
    let submitted = app
        .submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect("submit route");
    assert_eq!(
        submitted.dropped, 0,
        "route GET {path} had drops: {submitted:?}"
    );
}

fn seed_models_workspace(repo: &Path) {
    fs::create_dir_all(repo.join("src")).expect("src dir");
    fs::write(repo.join("src/models.rs"), MODELS_SOURCE).expect("write source");
    let mut app = App::init(repo).expect("init workspace");

    let address_decl = citation_for(MODELS_SOURCE, "src/models.rs", "pub struct Address {");
    let city = citation_for(MODELS_SOURCE, "src/models.rs", "pub city: String,");
    submit_schema(
        &mut app,
        "Address",
        address_decl,
        vec![("city", property(city, SchemaType::String, None, None, true))],
    );

    let user_decl = citation_for(MODELS_SOURCE, "src/models.rs", "pub struct User {");
    let id = citation_for(MODELS_SOURCE, "src/models.rs", "pub id: String,");
    let email = citation_for(MODELS_SOURCE, "src/models.rs", "pub email: String,");
    let age = citation_for(MODELS_SOURCE, "src/models.rs", "pub age: i64,");
    let address = citation_for(MODELS_SOURCE, "src/models.rs", "pub address: Address,");
    submit_schema(
        &mut app,
        "User",
        user_decl,
        vec![
            (
                "id",
                property(id, SchemaType::String, Some("uuid"), None, true),
            ),
            (
                "email",
                property(email, SchemaType::String, Some("email"), None, true),
            ),
            ("age", property(age, SchemaType::Integer, None, None, false)),
            (
                "address",
                property(address, SchemaType::Object, None, Some("Address"), true),
            ),
        ],
    );

    let node_decl = citation_for(MODELS_SOURCE, "src/models.rs", "pub struct Node {");
    let next = citation_for(MODELS_SOURCE, "src/models.rs", "pub next: Node,");
    submit_schema(
        &mut app,
        "Node",
        node_decl,
        vec![(
            "next",
            property(next, SchemaType::Object, None, Some("Node"), true),
        )],
    );

    let ping_decl = citation_for(MODELS_SOURCE, "src/models.rs", "pub struct Ping {");
    let pong = citation_for(MODELS_SOURCE, "src/models.rs", "pub pong: Pong,");
    submit_schema(
        &mut app,
        "Ping",
        ping_decl,
        vec![(
            "pong",
            property(pong, SchemaType::Object, None, Some("Pong"), true),
        )],
    );

    let pong_decl = citation_for(MODELS_SOURCE, "src/models.rs", "pub struct Pong {");
    let ping = citation_for(MODELS_SOURCE, "src/models.rs", "pub ping: Ping,");
    submit_schema(
        &mut app,
        "Pong",
        pong_decl,
        vec![(
            "ping",
            property(ping, SchemaType::Object, None, Some("Ping"), true),
        )],
    );

    let handler_line = |needle: &str| line_of(MODELS_SOURCE, needle);
    for (path, handler_name, schema_ref) in [
        ("/api/addresses", "get_addresses", "Address"),
        ("/api/users", "get_users", "User"),
        ("/api/nodes", "get_nodes", "Node"),
        ("/api/ping", "get_ping", "Pong"),
    ] {
        let operation_line = line_of(
            MODELS_SOURCE,
            &format!(".route(\"{path}\", get({handler_name}))"),
        );
        let handler_line = handler_line(&format!("async fn {handler_name}"));
        submit_route(
            &mut app,
            path,
            citation_at(MODELS_SOURCE, "src/models.rs", operation_line),
            citation_at(MODELS_SOURCE, "src/models.rs", handler_line),
            citation_at(MODELS_SOURCE, "src/models.rs", handler_line + 1),
            schema_ref,
        );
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
    assert_eq!(missing.total, 0);
    assert!(
        missing
            .notes
            .iter()
            .any(|note| note.contains("no stored schema"))
    );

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

const LIMITS_BASE: &str = "line 01\nline 02\nline 03\nline 04 old\nline 05\nline 06\nline 07\nline 08 near\nline 09\nline 10\nline 11 old\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\nline 21\nline 22\nline 23\nline 24\nline 25 far\nline 26\n";
const LIMITS_HEAD: &str = "line 01\nline 02\nline 03\nline 04 new\nline 05\nline 06\nline 07\nline 08 near\nline 09\nline 10\nline 11 new\nline 12\nline 13\nline 14\nline 15\nline 16\nline 17\nline 18\nline 19\nline 20\nline 21\nline 22\nline 23\nline 24\nline 25 far\nline 26\n";
const REMOVED_SOURCE: &str = "removed 1\nremoved 2\nremoved 3\nremoved 4\n";
const RENAME_SOURCE: &str = "rename 1\nrename 2\nrename 3\nrename 4\n";
const RENAME_MOD_BASE: &str = "rename mod 1\nrename mod 2\nrename mod 3\nrename mod 4 old\n";
const RENAME_MOD_HEAD: &str = "rename mod 1\nrename mod 2\nrename mod 3\nrename mod 4 new\n";
const UNCHANGED_SOURCE: &str = "same 1\nsame 2\nsame 3\nsame 4\n";

struct GitFixture {
    _dir: tempfile::TempDir,
    repo: PathBuf,
    base: String,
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

fn write_file(repo: &Path, rel: &str, content: &str) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
}

fn commit_all(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn git_fixture() -> GitFixture {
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

fn run_cli(cwd: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.current_dir(cwd).args(args);
    hermetic_git(&mut command, cwd);
    command.output().expect("spawn nasca")
}

fn parse_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout not JSON ({err}): stdout {}, stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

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
        },
        {
            "id": "bad-rev",
            "file": "src/limits.go",
            "start_line": 4,
            "end_line": 4,
            "snippet": "line 04 old",
            "rev": "no-such-rev"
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
    assert_eq!(report["summary"]["not_comparable"], 2);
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
    let bad_rev = by_id("bad-rev");
    assert_eq!(bad_rev["status"], "not_comparable");
    assert_eq!(bad_rev["comparable"], false);
    assert_eq!(bad_rev["reason"], "revUnresolved");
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
