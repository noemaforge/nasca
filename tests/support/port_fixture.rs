//! The port-conformance example pair as workspaces: copy one side's source and
//! run it through the init -> discover -> next -> submit pipeline.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use nasca::app::{App, ClaimPayload, DiscoverOptions, SchemaSelection};
use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{
    Citation, DraftFragment, ParameterDraft, ParameterLocation, PropertyDraft, RequestBodyDraft,
    ResponseDraft, RouteFragment, SchemaFragment, SchemaType, SecurityDraft,
};
use nasca::io::store::TaskKind;

pub fn fixture(side: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
}

pub fn copy_source(side: &str, destination: &Path) {
    let source = fixture(side);
    fs::create_dir_all(destination).expect("destination");
    if side == "axum" {
        fs::create_dir_all(destination.join("src")).expect("src");
        fs::copy(
            source.join("Cargo.toml.fixture"),
            destination.join("Cargo.toml"),
        )
        .expect("cargo");
        fs::copy(source.join("src/main.rs"), destination.join("src/main.rs")).expect("source");
    } else {
        fs::copy(
            source.join("pyproject.toml"),
            destination.join("pyproject.toml"),
        )
        .expect("pyproject");
        fs::copy(source.join("main.py"), destination.join("main.py")).expect("source");
    }
}

pub fn fixture_source_file(side: &str) -> &'static str {
    if side == "axum" {
        "src/main.rs"
    } else {
        "main.py"
    }
}

pub fn source_citation(side: &str, needle: &str) -> Citation {
    let file = fixture_source_file(side);
    let source = fs::read_to_string(fixture(side).join(file)).expect("fixture source");
    let matches: Vec<(usize, &str)> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(needle))
        .collect();
    assert_eq_one(&matches, side, needle);
    let (index, line) = matches[0];
    Citation {
        file: file.to_owned(),
        start_line: (index + 1) as u32,
        end_line: (index + 1) as u32,
        snippet: line.to_owned(),
    }
}

pub fn assert_eq_one<T>(matches: &[(usize, T)], side: &str, needle: &str) {
    assert_eq!(
        matches.len(),
        1,
        "{side}: expected exactly one source line containing {needle:?}, got {}",
        matches.len()
    );
}

pub fn fixture_method(method: &str) -> Method {
    match method.to_ascii_uppercase().as_str() {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        other => panic!("unsupported fixture method {other}"),
    }
}

pub fn fixture_response(
    content_type: Option<&str>,
    schema_ref: Option<&str>,
    headers: BTreeMap<String, PropertyDraft>,
    citation: Citation,
) -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: content_type.map(str::to_owned),
        schema_ref: schema_ref.map(str::to_owned),
        properties: BTreeMap::new(),
        headers,
        citation,
        description: None,
        sse: None,
    }
}

pub fn fixture_schema_fragment(task: &ClaimPayload) -> DraftFragment {
    let spans = &task.source_spans;
    let declaration = spans
        .declaration_span
        .clone()
        .expect("schema declaration span");
    let source_kind = task.source_kind.expect("schema source kind");
    let mut properties = BTreeMap::new();
    for (wire, span) in &spans.property_spans {
        let metadata = spans.property_metadata.get(wire);
        let schema_type = metadata.map_or(SchemaType::String, |meta| meta.schema_type);
        let required = metadata.is_some_and(|meta| meta.required);
        let format = (span.snippet.contains("Uuid") || span.snippet.contains("UUID"))
            .then(|| "uuid".to_owned());
        let target = metadata
            .and_then(|meta| {
                meta.type_refs
                    .iter()
                    .find(|name| matches!(name.as_str(), "Node" | "NodeList" | "Error"))
                    .cloned()
                    .or_else(|| {
                        meta.type_name
                            .clone()
                            .filter(|name| matches!(name.as_str(), "Node" | "NodeList" | "Error"))
                    })
            })
            .or_else(|| {
                ["Node", "NodeList", "Error"]
                    .iter()
                    .find(|name| span.snippet.contains(**name))
                    .map(|name| (*name).to_owned())
            });
        let items = if schema_type == SchemaType::Array {
            target.map(|target| {
                Box::new(PropertyDraft {
                    constraints: nasca::core::fragment::Constraints::default(),
                    pattern: None,
                    schema_type: SchemaType::Object,
                    format: None,
                    schema_ref: Some(target),
                    required: true,
                    nullable: false,
                    citation: span.clone(),
                    description: None,
                    properties: BTreeMap::new(),
                    items: None,
                })
            })
        } else {
            None
        };
        properties.insert(
            wire.clone(),
            PropertyDraft {
                constraints: nasca::core::fragment::Constraints::default(),
                pattern: None,
                schema_type,
                format,
                schema_ref: None,
                required,
                nullable: metadata.and_then(|meta| meta.nullable).unwrap_or(false),
                citation: span.clone(),
                description: None,
                properties: BTreeMap::new(),
                items,
            },
        );
    }
    DraftFragment::Schema(SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: task.task_id.clone(),
        name: task.target_key.clone(),
        source_kind,
        citation: declaration,
        description: None,
        properties,
    })
}

pub fn handler_operation_id(snippet: &str) -> Option<String> {
    let after = snippet
        .split_once("fn ")
        .map(|(_, rest)| rest)
        .or_else(|| snippet.split_once("def ").map(|(_, rest)| rest))?;
    let name = after
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .next()?
        .trim();
    if name.is_empty() {
        return None;
    }
    let mut parts = name.split('_');
    let mut out = parts.next()?.to_ascii_lowercase();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    Some(out)
}

pub fn fixture_route_fragment(side: &str, task: &ClaimPayload) -> DraftFragment {
    let (method, path) = task.target_key.split_once(' ').expect("route target key");
    let method = fixture_method(method);
    let route_span = task.source_spans.route_span.clone().expect("route span");
    let handler_span = task
        .source_spans
        .handler_span
        .clone()
        .expect("handler span");
    let operation_id = handler_operation_id(&handler_span.snippet);
    let mut parameters = Vec::new();
    if path.contains("{id}") {
        parameters.push(ParameterDraft {
            constraints: nasca::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: Some("uuid".to_owned()),
            pattern: None,
            citation: handler_span.clone(),
            description: None,
        });
    }
    let request_body = (method == Method::Post).then(|| RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: true,
        schema_ref: Some("Node".to_owned()),
        properties: BTreeMap::new(),
        citation: handler_span.clone(),
        description: None,
    });
    let mut responses = BTreeMap::new();
    let header_needle = if side == "axum" {
        "\"X-Request-Id\""
    } else {
        "headers = {\"X-Request-Id\""
    };
    let header = PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        schema_type: SchemaType::String,
        format: Some("uuid".to_owned()),
        schema_ref: None,
        required: false,
        nullable: false,
        citation: source_citation(side, header_needle),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    };
    match (side, method, path) {
        ("axum", Method::Get, "/nodes") => {
            responses.insert(
                "200".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("NodeList"),
                    BTreeMap::new(),
                    source_citation(side, "Json(NodeList"),
                ),
            );
        }
        ("axum", Method::Post, "/nodes") => {
            let mut headers = BTreeMap::new();
            headers.insert("X-Request-Id".to_owned(), header);
            responses.insert(
                "201".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Node"),
                    headers,
                    source_citation(side, "StatusCode::CREATED"),
                ),
            );
        }
        ("axum", Method::Get, "/nodes/{id}") => {
            responses.insert(
                "200".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Node"),
                    BTreeMap::new(),
                    source_citation(side, "Ok(Json(Node"),
                ),
            );
            responses.insert(
                "401".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Error"),
                    BTreeMap::new(),
                    source_citation(side, "StatusCode::UNAUTHORIZED"),
                ),
            );
            responses.insert(
                "404".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Error"),
                    BTreeMap::new(),
                    source_citation(side, "StatusCode::NOT_FOUND"),
                ),
            );
        }
        ("fastapi", Method::Get, "/nodes") => {
            responses.insert(
                "200".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("NodeList"),
                    BTreeMap::new(),
                    source_citation(side, "return NodeList"),
                ),
            );
        }
        ("fastapi", Method::Post, "/nodes") => {
            let mut headers = BTreeMap::new();
            headers.insert("X-Request-Id".to_owned(), header);
            responses.insert(
                "201".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Node"),
                    headers,
                    source_citation(side, "status_code=status.HTTP_201_CREATED"),
                ),
            );
        }
        ("fastapi", Method::Get, "/nodes/{id}") => {
            responses.insert(
                "200".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Node"),
                    BTreeMap::new(),
                    source_citation(side, "return Node(id=id"),
                ),
            );
            let errors = source_citation(side, "responses={401");
            responses.insert(
                "401".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Error"),
                    BTreeMap::new(),
                    errors.clone(),
                ),
            );
            responses.insert(
                "404".to_owned(),
                fixture_response(
                    Some("application/json"),
                    Some("Error"),
                    BTreeMap::new(),
                    errors,
                ),
            );
        }
        other => panic!("unexpected fixture route {other:?}"),
    }
    let security = (path.contains("{id}")).then(|| SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "bearerAuth".to_owned(),
        header_name: None,
        citation: if side == "axum" {
            source_citation(side, "require_bearer(&headers)?")
        } else {
            source_citation(side, "bearer = HTTPBearer()")
        },
        location: None,
        cookie_name: None,
    });
    DraftFragment::Route(Box::new(RouteFragment {
        task_id: task.task_id.clone(),
        method,
        operation_id,
        path: path.to_owned(),
        transport: task.transport.unwrap_or(Transport::Http),
        operation_citation: route_span,
        handler_citation: handler_span,
        summary: None,
        description: None,
        security,
        security_alternatives: Vec::new(),
        parameters,
        request_body,
        responses,
    }))
}

/// Copy one side to `repo` and submit every fragment.
pub fn seed_workspace(side: &str, repo: &Path) -> App {
    copy_source(side, repo);
    let mut app = App::init(repo).expect("init");
    let discovery = app
        .discover_with_options(
            &[],
            DiscoverOptions {
                schemas: SchemaSelection::All,
                ..DiscoverOptions::default()
            },
        )
        .expect("discover");
    assert_eq!(discovery.schemas_parked, 0, "{side}: {discovery:?}");
    assert_eq!(discovery.schemas_enqueued, 3, "{side}: {discovery:?}");
    assert_eq!(discovery.routes_enqueued, 3, "{side}: {discovery:?}");

    let mut kept_total = 0usize;
    for kind in [TaskKind::Schema, TaskKind::Route] {
        loop {
            let batch = app.next(Some(kind), 10).expect("claim tasks");
            if batch.tasks.is_empty() {
                break;
            }
            for task in &batch.tasks {
                let fragment = match kind {
                    TaskKind::Schema => fixture_schema_fragment(task),
                    TaskKind::Route => fixture_route_fragment(side, task),
                    TaskKind::Requeue => panic!("unexpected requeue task"),
                };
                let payload = serde_json::to_string(&fragment).expect("serialize fragment");
                let result = app
                    .submit(&batch.claim_id, &payload)
                    .unwrap_or_else(|err| panic!("{side}: submit {}: {err}", task.task_id));
                assert_eq!(
                    result.dropped, 0,
                    "{side}: {} dropped: {:?}",
                    task.task_id, result.drops
                );
                kept_total += result.kept;
            }
        }
    }
    assert!(kept_total >= 21, "{side}: kept {kept_total}");
    app
}
