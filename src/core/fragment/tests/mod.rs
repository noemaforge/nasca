use serde_json::{Value, json};

mod roundtrip;
mod validation;

fn blueprint_schema() -> Value {
    json!({
        "kind": "schema",
        "task_id": "schema:RunSummary",
        "name": "RunSummary",
        "source_kind": "deterministic_static",
        "citation": {
            "file": "sim/src/domain.rs",
            "start_line": 120,
            "end_line": 132,
            "snippet": "pub struct RunSummary {\n    pub id: String,\n    pub seed: u64,\n}"
        },
        "description": "Summary metadata for a simulation run.",
        "properties": {
            "id": {
                "schema_type": "string",
                "required": true,
                "citation": {
                    "file": "sim/src/domain.rs",
                    "start_line": 121,
                    "end_line": 121,
                    "snippet": "    pub id: String,"
                }
            },
            "seed": {
                "schema_type": "integer",
                "required": true,
                "citation": {
                    "file": "sim/src/domain.rs",
                    "start_line": 122,
                    "end_line": 122,
                    "snippet": "    pub seed: u64,"
                }
            }
        }
    })
}
fn blueprint_route() -> Value {
    json!({
        "kind": "route",
        "task_id": "route:POST /api/runs",
        "method": "POST",
        "path": "/api/runs",
        "transport": "http",
        "operation_citation": {
            "file": "sim/src/server.rs",
            "start_line": 334,
            "end_line": 334,
            "snippet": ".route(\"/api/runs\", get(get_runs).post(post_run))"
        },
        "handler_citation": {
            "file": "sim/src/server.rs",
            "start_line": 480,
            "end_line": 484,
            "snippet": "async fn post_run(\n    State(state): State<AppState>,\n    Json(req): Json<CreateRunRequest>,\n) -> Result<(StatusCode, Json<RunSummary>), Response>"
        },
        "summary": "Create a new simulation run.",
        "security": {
            "scheme": "bearer",
            "name": "operatorPasscode",
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 485,
                "end_line": 487,
                "snippet": "if let Err(resp) = require_write_gate(&state, &headers, addr) {"
            }
        },
        "parameters": [],
        "request_body": {
            "content_type": "application/json",
            "schema_ref": "CreateRunRequest",
            "citation": {
                "file": "sim/src/server.rs",
                "start_line": 482,
                "end_line": 482,
                "snippet": "    Json(req): Json<CreateRunRequest>,"
            }
        },
        "responses": {
            "201": {
                "content_type": "application/json",
                "schema_ref": "RunSummary",
                "headers": {},
                "citation": {
                    "file": "sim/src/server.rs",
                    "start_line": 505,
                    "end_line": 505,
                    "snippet": "Ok((StatusCode::CREATED, Json(summary)))"
                }
            }
        }
    })
}
