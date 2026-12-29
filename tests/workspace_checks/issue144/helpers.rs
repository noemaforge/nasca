//! Integration tests for issue #144: schema-centric find, transitive usage
//! graph, inverse citations (workspace contract and claims-file modes).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use nasca::app::{App, RouteTaskInput, SchemaTaskInput, build_route_task, build_schema_task};
use nasca::core::discovery::{DiscoverySource, Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, PropertyDraft, RequestBodyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType, SourceKind,
};
use nasca::io::store::TaskKind;

pub(super) use crate::harness::BIN;

pub(super) const MODELS_SOURCE: &str = r#"use axum::{Router, routing::get, Json};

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

pub(super) async fn get_addresses() -> Json<Address> {
    let status: u16 = 200;
    Json(todo!())
}

pub(super) async fn get_users() -> Json<User> {
    let status: u16 = 200;
    Json(todo!())
}

pub(super) async fn get_nodes() -> Json<Node> {
    let status: u16 = 200;
    Json(todo!())
}

pub(super) async fn get_ping() -> Json<Pong> {
    let status: u16 = 200;
    Json(todo!())
}
"#;

pub(super) fn line_of(source: &str, needle: &str) -> u32 {
    let matches: Vec<u32> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .map(|(index, _)| index as u32 + 1)
        .collect();
    assert_eq!(matches.len(), 1, "expected unique line for {needle:?}");
    matches[0]
}

pub(super) fn citation_at(source: &str, file: &str, line: u32) -> Citation {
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

pub(super) fn citation_for(source: &str, file: &str, needle: &str) -> Citation {
    citation_at(source, file, line_of(source, needle))
}

pub(super) fn property(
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

pub(super) fn submit_schema_fragment(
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

pub(super) fn submit_schema(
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
pub(super) fn submit_route_fragment(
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
        security_alternatives: Vec::new(),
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
                sse: None,
            },
        )]),
    };
    app.submit_fragment(&batch.claim_id, &DraftFragment::Route(Box::new(route)))
        .expect("submit route")
}

pub(super) fn submit_route(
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

pub(super) fn seed_models_workspace(repo: &Path) {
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
