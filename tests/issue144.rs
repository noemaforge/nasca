//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{
    App, FragmentEvidence, RouteTaskInput, SchemaTaskInput, build_route_task, build_schema_task,
};
use nasca::citations::{MAX_CHANGED_LINES, MAX_CHANGED_RANGES};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType, SourceKind,
};
use nasca::io::probe_runner::{ProbeRunSummary, StepSummary};
use nasca::io::store::{ProbeRun, TaskKind};
use nasca::mcp::tools::{
    CitationsArgs, FindSchemaArgs, UsagesArgs, run_citations, run_find_schema, run_usages,
};
use nasca::query::{
    CitationsQuery, EvidenceQuery, FindSchemaQuery, MAX_NESTED_ITEMS, UsagesQuery, citations,
    evidence, find_schemas, usages,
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
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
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

fn submit_schema_fragment(
    app: &mut App,
    name: &str,
    declaration: Citation,
    properties: Vec<(&str, PropertyDraft)>,
) -> nasca::app::SubmitResult {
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
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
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
    app.submit_fragment(&batch.claim_id, &DraftFragment::Schema(fragment))
        .expect("submit schema")
}

fn submit_schema(
    app: &mut App,
    name: &str,
    declaration: Citation,
    properties: Vec<(&str, PropertyDraft)>,
) {
    let submitted = submit_schema_fragment(app, name, declaration, properties);
    assert_eq!(
        submitted.dropped, 0,
        "schema {name} had drops: {submitted:?}"
    );
}

#[allow(clippy::too_many_arguments)]
fn submit_route_fragment(
    app: &mut App,
    method: Method,
    path: &str,
    transport: Transport,
    operation: Citation,
    handler: Citation,
    request_body: Option<RequestBodyDraft>,
    status: Citation,
    schema_ref: &str,
) -> nasca::app::SubmitResult {
    let mut input = RouteTaskInput::new(
        method,
        path,
        transport,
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
        task_id: format!("route:{} {path}", method.as_str()),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport,
        operation_citation: operation,
        handler_citation: handler,
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: Some(schema_ref.to_owned()),
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: status,
                description: None,
            },
        )]),
    };
    app.submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect("submit route")
}

fn submit_route(
    app: &mut App,
    path: &str,
    operation: Citation,
    handler: Citation,
    status: Citation,
    schema_ref: &str,
) {
    let submitted = submit_route_fragment(
        app,
        Method::Get,
        path,
        Transport::Http,
        operation,
        handler,
        None,
        status,
        schema_ref,
    );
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
    write_bytes(repo, rel, content.as_bytes());
}

fn write_bytes(repo: &Path, rel: &str, bytes: &[u8]) {
    let path = repo.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, bytes).expect("write file");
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

fn parse_stderr(output: &Output) -> Value {
    serde_json::from_slice(&output.stderr).unwrap_or_else(|err| {
        panic!(
            "stderr not JSON ({err}): stderr {}, stdout {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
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
fn logged_git(fixture: &GitFixture) -> (PathBuf, PathBuf) {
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
fn run_cli_logged(fixture: &GitFixture, bin: &Path, log: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.current_dir(&fixture.repo).args(args);
    hermetic_git(&mut command, &fixture.repo);
    command
        .env("PATH", bin)
        .env("NASCA_TEST_REAL_GIT", real_git())
        .env("NASCA_TEST_GIT_LOG", log);
    command.output().expect("spawn nasca")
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
    let docs = include_str!("../docs/cli-and-mcp.mdx");
    assert!(docs.contains("`nasca citations --claims` also exits `2`"));
    assert!(docs.contains("invalid_input"));
    assert!(docs.contains("at least\none of `snippet` or `symbols`"));
    assert!(!docs.contains("optional `snippet`, `symbols`"));
    assert!(docs.contains("App::open"));
    assert!(docs.contains("matched_properties_total"));
    assert!(docs.contains("changed_lines_truncated"));
}
