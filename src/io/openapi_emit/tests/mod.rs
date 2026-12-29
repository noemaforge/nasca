use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

mod formatting_and_fallback;
mod golden;
mod security_and_evidence;

fn citation(file: &str, start_line: u32, end_line: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line,
        end_line,
        snippet: snippet.to_owned(),
    }
}
fn schema_fragment() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert(
        "id".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/domain.rs", 121, 121, "    pub id: String,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/domain.rs", 122, 122, "    pub seed: u64,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    properties.insert(
        "tags".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Array,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("sim/src/domain.rs", 123, 123, "    pub tags: Vec<String>,"),
            description: None,
            properties: BTreeMap::new(),
            items: Some(Box::new(PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                nullable: false,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: false,
                citation: citation("sim/src/domain.rs", 123, 123, "    pub tags: Vec<String>,"),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            })),
        },
    );
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation(
            "sim/src/domain.rs",
            120,
            123,
            "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}",
        ),
        description: Some("Summary metadata for a simulation run.".to_owned()),
        properties,
    }
}
fn request_schema_fragment() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/protocol.rs", 12, 12, "    pub seed: u64,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:CreateRunRequest".to_owned(),
        name: "CreateRunRequest".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: citation("sim/src/protocol.rs", 10, 12, "struct CreateRunRequest"),
        description: None,
        properties,
    }
}
fn typed_route() -> RouteFragment {
    let mut responses = BTreeMap::new();
    responses.insert(
        "201".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation(
                "sim/src/server.rs",
                505,
                505,
                "Ok((StatusCode::CREATED, Json(summary)))",
            ),
            description: Some("Run created.".to_owned()),
            sse: None,
        },
    );
    responses.insert(
        "401".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 486, 486, "StatusCode::UNAUTHORIZED"),
            description: None,
            sse: None,
        },
    );
    RouteFragment {
        task_id: "route:POST /api/runs".to_owned(),
        method: Method::Post,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: citation(
            "sim/src/server.rs",
            334,
            334,
            ".route(\"/api/runs\", get(get_runs).post(post_run))",
        ),
        handler_citation: citation("sim/src/server.rs", 480, 484, "async fn post_run(...)"),
        summary: Some("Create a new simulation run.".to_owned()),
        description: Some("Starts a simulation run and returns its summary.".to_owned()),
        security: Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation(
                "sim/src/server.rs",
                485,
                487,
                "if let Err(resp) = require_write_gate(&state, &headers, addr) {",
            ),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: Some("CreateRunRequest".to_owned()),
            properties: BTreeMap::new(),
            citation: citation(
                "sim/src/server.rs",
                482,
                482,
                "    Json(req): Json<CreateRunRequest>,",
            ),
            description: None,
        }),
        responses,
    }
}
fn inline_route() -> RouteFragment {
    let mut properties = BTreeMap::new();
    properties.insert(
        "ok".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Boolean,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/server.rs", 482, 482, "json!({ \"ok\": true })"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Request-Id".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("sim/src/server.rs", 483, 483, "X-Request-Id"),
            description: Some("Correlation id.".to_owned()),
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties,
            headers,
            citation: citation("sim/src/server.rs", 482, 482, "json!({ \"ok\": true })"),
            description: None,
            sse: None,
        },
    );
    RouteFragment {
        task_id: "route:GET /api/runs/{id}".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs/{id}".to_owned(),
        transport: Transport::Http,
        operation_citation: citation(
            "sim/src/server.rs",
            335,
            335,
            ".route(\"/api/runs/{id}\", get(get_run))",
        ),
        handler_citation: citation("sim/src/server.rs", 520, 520, "async fn get_run(...)"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: false,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation("sim/src/server.rs", 521, 521, "Path(id): Path<String>"),
            description: Some("Run identifier.".to_owned()),
        }],
        request_body: None,
        responses,
    }
}
fn sse_route() -> RouteFragment {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("text/event-stream".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 560, 560, "Sse::new(stream)"),
            description: Some("Event stream.".to_owned()),
            sse: None,
        },
    );
    RouteFragment {
        task_id: "route:GET /api/runs/{id}/replay/stream".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/runs/{id}/replay/stream".to_owned(),
        transport: Transport::Sse,
        operation_citation: citation(
            "sim/src/server.rs",
            336,
            336,
            ".route(\"/api/runs/{id}/replay/stream\", get(replay_stream))",
        ),
        handler_citation: citation("sim/src/server.rs", 555, 560, "async fn replay_stream(...)"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: true,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation("sim/src/server.rs", 556, 556, "Path(id): Path<String>"),
            description: None,
        }],
        request_body: None,
        responses,
    }
}
fn fixture_input<'a>(
    schemas: &'a [SchemaFragment],
    routes: &'a [RouteFragment],
    evidence: &'a [PointerEvidence],
) -> EmitInput<'a> {
    EmitInput::new(schemas, routes, evidence)
        .with_title("Simulation API")
        .with_version("1.2.3")
}
fn evidence_map(json: &str) -> serde_json::Map<String, Value> {
    let value: Value = serde_json::from_str(json).expect("valid evidence JSON");
    assert_eq!(value["openapi"], "3.1.0");
    value["elements"]
        .as_object()
        .expect("elements object")
        .clone()
}
