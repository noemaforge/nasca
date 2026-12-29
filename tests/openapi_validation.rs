//! Independent OpenAPI 3.1 validation of emitted documents.
//!
//! The emitter is the sole writer of `openapi.yaml`, but it is still Nasca's
//! own code; this test cross-checks its output against the official OpenAPI
//! 3.1 JSON Schema (vendored from `spec.openapis.org`, see
//! `tests/fixtures/openapi/README.md`) using the `jsonschema` crate.
//!
//! Covered documents:
//! - the axum quickstart fixture surface (`GET /api/runs` + `RunSummary`),
//! - an Express-style `GET /products/{id}` with a path parameter,
//! - a Home Assistant/aiohttp-style `GET /api/runs/{id}` with a path parameter,
//! - and the axum static fallback extension.
//!
//! `openapi_spec_validator` on PyPI is the maintained Python alternative, but
//! a Rust dev-dependency keeps validation inside `cargo test --locked` with no
//! extra toolchain. The uncommitted `.scratch` benchmark specs are validated by
//! the ignored test at the bottom (run with `cargo test -- --ignored`); their
//! results are recorded in `docs/benchmarks/*.mdx`.

use std::collections::BTreeMap;
use std::path::Path;

use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{
    Citation, ParameterDraft, ParameterLocation, PropertyDraft, ResponseDraft, RouteFragment,
    SchemaFragment, SchemaType,
};
use nasca::io::openapi_emit::{EmitInput, emit};
use serde_json::Value;

fn oas_schema() -> Value {
    serde_json::from_str(include_str!(
        "fixtures/openapi/oas-3.1-schema-2025-09-15.json"
    ))
    .expect("vendored OpenAPI 3.1 schema is valid JSON")
}

fn validate_spec(yaml: &str) -> Vec<String> {
    let schema = oas_schema();
    let validator = jsonschema::validator_for(&schema).expect("compile OpenAPI 3.1 schema");
    let instance: Value = serde_yaml_ng::from_str(yaml).expect("emitted YAML parses");
    validator
        .iter_errors(&instance)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect()
}

fn assert_valid(yaml: &str) {
    let errors = validate_spec(yaml);
    assert!(
        errors.is_empty(),
        "OpenAPI 3.1 validation failed:\n{yaml}\n{errors:#?}"
    );
}

fn citation(file: &str, line: u32, snippet: &str) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: snippet.to_owned(),
    }
}

fn path_parameter(name: &str, required: bool) -> ParameterDraft {
    ParameterDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        name: name.to_owned(),
        location: ParameterLocation::Path,
        required,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation("src/server.rs", 12, "Path(id): Path<String>"),
        description: None,
    }
}

fn response(schema_ref: Option<&str>) -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: Some("application/json".to_owned()),
        schema_ref: schema_ref.map(str::to_owned),
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation: citation("src/server.rs", 20, "Json(summary)"),
        description: None,
        sse: None,
    }
}

fn route(
    method: Method,
    path: &str,
    transport: Transport,
    parameters: Vec<ParameterDraft>,
    responses: BTreeMap<String, ResponseDraft>,
) -> RouteFragment {
    RouteFragment {
        task_id: format!("route:{} {path}", method.as_str()),
        method,
        operation_id: None,
        path: path.to_owned(),
        transport,
        operation_citation: citation("src/server.rs", 5, "route"),
        handler_citation: citation("src/server.rs", 10, "handler"),
        summary: Some(format!("{} {path}", method.as_str())),
        description: None,
        security: None,
        parameters,
        request_body: None,
        responses,
        security_alternatives: Vec::new(),
    }
}

fn run_summary_schema() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert(
        "id".to_owned(),
        PropertyDraft {
            constraints: nasca::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("src/domain.rs", 6, "pub id: String,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: nasca::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("src/domain.rs", 7, "pub seed: u64,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: nasca::core::fragment::SourceKind::DeterministicStatic,
        citation: citation("src/domain.rs", 5, "pub struct RunSummary {"),
        description: None,
        properties,
    }
}

#[test]
fn axum_quickstart_fixture_spec_is_valid_openapi_31() {
    let schemas = [run_summary_schema()];
    let routes = [route(
        Method::Get,
        "/api/runs",
        Transport::Http,
        Vec::new(),
        BTreeMap::from([("200".to_owned(), response(Some("RunSummary")))]),
    )];
    let output = emit(&EmitInput::new(&schemas, &routes, &[])).expect("emit");
    assert_valid(&output.yaml);
}

#[test]
fn express_fixture_spec_is_valid_openapi_31() {
    let routes = [route(
        Method::Get,
        "/products/{id}",
        Transport::Http,
        vec![path_parameter("id", true)],
        BTreeMap::from([("200".to_owned(), response(None))]),
    )];
    let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit");
    assert!(
        output.yaml.contains("\"/products/{id}\":\n"),
        "{}",
        output.yaml
    );
    assert_valid(&output.yaml);
}

#[test]
fn home_assistant_aiohttp_fixture_spec_is_valid_openapi_31() {
    // aiohttp spells the same template `{id:\d+}` in source; the adapter
    // records the regex and assembly emits the normalized `{id}`.
    let routes = [route(
        Method::Get,
        "/api/runs/{id}",
        Transport::Http,
        vec![path_parameter("id", true)],
        BTreeMap::from([("200".to_owned(), response(None))]),
    )];
    let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit");
    assert_valid(&output.yaml);
}

#[test]
fn static_fallback_extension_is_valid_openapi_31() {
    let routes = [route(
        Method::Get,
        "/*",
        Transport::StaticFallback,
        Vec::new(),
        BTreeMap::from([("200".to_owned(), response(None))]),
    )];
    let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit");
    assert!(
        output.yaml.contains("x-static-fallback:\n"),
        "{}",
        output.yaml
    );
    assert_valid(&output.yaml);
}

/// Validate the uncommitted benchmark specs under `.scratch` when present.
/// Ignored by default because `.scratch` is a local benchmark checkout, not a
/// committed artifact; run with `cargo test -- --ignored --nocapture`.
#[test]
#[ignore = "validates uncommitted .scratch benchmark specs"]
fn scratch_benchmark_specs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for candidate in [
        ".scratch/express-bench/openapi.yaml",
        ".scratch/fastapi-bench/openapi.yaml",
        ".scratch/go-bench/openapi.yaml",
        ".scratch/kindread-plan-check/openapi.yaml",
        ".scratch/home-assistant/openapi.yaml",
    ] {
        let path = root.join(candidate);
        if !path.is_file() {
            eprintln!("skip {candidate}: not present");
            continue;
        }
        let yaml = std::fs::read_to_string(&path).expect("read benchmark spec");
        let errors = validate_spec(&yaml);
        if errors.is_empty() {
            eprintln!("{candidate}: valid OpenAPI 3.1");
        } else {
            eprintln!("{candidate}: {} validation error(s)", errors.len());
            for error in errors {
                eprintln!("  - {error}");
            }
        }
    }
}
