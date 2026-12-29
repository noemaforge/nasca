//! Independent JSON Schema validation of the `evidence.json` sidecar.
//!
//! `schemas/evidence-v1.schema.json` is the published contract for the
//! sidecar (Draft 2020-12, `$id` at vimanam.dev). The typed emitter is the
//! source of truth and the crate carries only cheap structural sanity checks
//! at runtime; this test suite is where the full schema is enforced, using
//! the `jsonschema` dev-dependency so `cargo test --locked` covers it without
//! a runtime dependency.
//!
//! Covered documents:
//! - a fixture emission exercising every grade (`inferred`, `cited`,
//!   `static`, `observed:N`) with and without provenance,
//! - the inline `x-evidence` extensions written by `--inline-evidence`
//!   (validated against `$defs.inlineEvidence`, not the sidecar root),
//! - the sidecar written by `nasca demo --keep`,
//! - and, when run with `--ignored`, the uncommitted benchmark sidecars
//!   under `.scratch/`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::discovery::{Method, Transport};
use nasca::core::fragment::{
    Citation, ParameterDraft, ParameterLocation, PropertyDraft, RequestBodyDraft, ResponseDraft,
    RouteFragment, SchemaFragment, SchemaType, SecurityDraft, SourceKind,
};
use nasca::io::openapi_emit::{
    EVIDENCE_FORMAT_VERSION, EVIDENCE_SCHEMA_URL, EmitInput, EvidenceProvenance, PointerEvidence,
    emit,
};
use serde_json::{Value, json};

const SCHEMA_JSON: &str = include_str!("../../schemas/evidence-v1.schema.json");

fn schema() -> Value {
    serde_json::from_str(SCHEMA_JSON).expect("evidence-v1 schema is valid JSON")
}

fn validator() -> jsonschema::Validator {
    jsonschema::validator_for(&schema()).expect("compile evidence-v1 schema")
}

#[test]
fn schema_meta_validates_as_draft_2020_12() {
    jsonschema::meta::validate(&schema()).expect("evidence-v1 is a valid Draft 2020-12 schema");
}

fn errors(instance: &Value) -> Vec<String> {
    validator()
        .iter_errors(instance)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect()
}

fn assert_valid(instance: &Value) {
    let errors = errors(instance);
    assert!(
        errors.is_empty(),
        "evidence.json validation failed:\n{}\n{errors:#?}",
        serde_json::to_string_pretty(instance).expect("instance serializes")
    );
}

fn assert_invalid(instance: &Value, needle: &str) {
    let errors = errors(instance);
    assert!(
        !errors.is_empty(),
        "expected validation to fail with {needle:?}:\n{}",
        serde_json::to_string_pretty(instance).expect("instance serializes")
    );
    assert!(
        errors.iter().any(|error| error.contains(needle)),
        "no validation error mentions {needle:?}: {errors:#?}"
    );
}

fn citation(file: &str, start: u32, end: u32) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: start,
        end_line: end,
        snippet: "cited source".to_owned(),
    }
}

fn property(schema_type: SchemaType, required: bool, line: u32) -> PropertyDraft {
    PropertyDraft {
        constraints: nasca::core::fragment::Constraints::default(),
        pattern: None,
        nullable: false,
        schema_type,
        format: None,
        schema_ref: None,
        required,
        citation: citation("sim/src/domain.rs", line, line),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}

fn run_summary_schema() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert("id".to_owned(), property(SchemaType::String, true, 6));
    properties.insert("seed".to_owned(), property(SchemaType::Integer, true, 7));
    properties.insert("tags".to_owned(), {
        let mut tags = property(SchemaType::Array, false, 8);
        tags.items = Some(Box::new(property(SchemaType::String, false, 8)));
        tags
    });
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("sim/src/domain.rs", 5, 8),
        description: Some("Summary metadata for a run.".to_owned()),
        properties,
    }
}

fn create_request_schema() -> SchemaFragment {
    let mut properties = BTreeMap::new();
    properties.insert("seed".to_owned(), property(SchemaType::Integer, true, 12));
    SchemaFragment {
        constraints: nasca::core::fragment::Constraints::default(),
        schema_type: nasca::core::fragment::SchemaType::Object,
        task_id: "schema:CreateRunRequest".to_owned(),
        name: "CreateRunRequest".to_owned(),
        source_kind: SourceKind::LlmDraft,
        citation: citation("sim/src/protocol.rs", 10, 12),
        description: None,
        properties,
    }
}

fn post_route() -> RouteFragment {
    let mut responses = BTreeMap::new();
    responses.insert(
        "201".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 505, 505),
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
            citation: citation("sim/src/server.rs", 486, 486),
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
        operation_citation: citation("sim/src/server.rs", 334, 334),
        handler_citation: citation("sim/src/server.rs", 480, 484),
        summary: Some("Create a run.".to_owned()),
        description: Some("Starts a run and returns its summary.".to_owned()),
        security: Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation("sim/src/server.rs", 485, 487),
            location: None,
            cookie_name: None,
        }),
        parameters: Vec::new(),
        request_body: Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: Some("CreateRunRequest".to_owned()),
            properties: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 482, 482),
            description: None,
        }),
        responses,
        security_alternatives: Vec::new(),
    }
}

fn get_route() -> RouteFragment {
    let mut properties = BTreeMap::new();
    properties.insert("ok".to_owned(), property(SchemaType::Boolean, true, 482));
    let mut headers = BTreeMap::new();
    headers.insert("X-Request-Id".to_owned(), {
        let mut header = property(SchemaType::String, false, 483);
        header.description = Some("Correlation id.".to_owned());
        header
    });
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties,
            headers,
            citation: citation("sim/src/server.rs", 482, 482),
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
        operation_citation: citation("sim/src/server.rs", 335, 335),
        handler_citation: citation("sim/src/server.rs", 520, 520),
        summary: None,
        description: None,
        security: None,
        parameters: vec![ParameterDraft {
            constraints: nasca::core::fragment::Constraints::default(),
            name: "id".to_owned(),
            location: ParameterLocation::Path,
            required: false,
            schema_type: SchemaType::String,
            format: None,
            pattern: None,
            citation: citation("sim/src/server.rs", 521, 521),
            description: Some("Run identifier.".to_owned()),
        }],
        request_body: None,
        responses,
        security_alternatives: Vec::new(),
    }
}

fn fixture_evidence() -> Vec<PointerEvidence> {
    vec![
        PointerEvidence::new(
            "/paths/POST ~1api~1runs",
            nasca::core::evidence::Evidence::Observed(3),
        )
        .with_dependencies([nasca::core::dependency::Dependency::from_citation(
            nasca::core::dependency::DependencyKind::Helper,
            Some("post_run".to_owned()),
            &citation("sim/src/server.rs", 480, 484),
        )]),
        PointerEvidence::new(
            "/components/schemas/RunSummary",
            nasca::core::evidence::Evidence::Static,
        )
        .with_dependencies([nasca::core::dependency::Dependency::from_citation(
            nasca::core::dependency::DependencyKind::TypeDefinition,
            Some("RunId".to_owned()),
            &citation("sim/src/domain.rs", 98, 101),
        )]),
        PointerEvidence::new(
            "/components/schemas/RunSummary/properties/tags/items",
            nasca::core::evidence::Evidence::Observed(2),
        ),
        PointerEvidence::new(
            "/paths/GET ~1api~1runs~1{id}",
            nasca::core::evidence::Evidence::Cited,
        ),
    ]
}

fn emitted_sidecar(with_provenance: bool, inline: bool) -> String {
    let schemas = vec![run_summary_schema(), create_request_schema()];
    let routes = vec![post_route(), get_route()];
    let evidence = fixture_evidence();
    let mut input = EmitInput::new(&schemas, &routes, &evidence)
        .with_title("Schema fixture API")
        .with_version("1.2.3")
        .with_inline_evidence(inline);
    if with_provenance {
        input = input.with_provenance(EvidenceProvenance {
            commit: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            nasca_version: "0.1.1".to_owned(),
            generated_at: "2026-12-19T04:00:21Z".to_owned(),
        });
    }
    emit(&input).expect("emit fixture").evidence_json
}

#[test]
fn emitted_sidecar_validates_against_the_schema() {
    let sidecar: Value =
        serde_json::from_str(&emitted_sidecar(true, false)).expect("parse sidecar");
    assert_eq!(sidecar["format_version"], EVIDENCE_FORMAT_VERSION);
    assert_eq!(sidecar["$schema"], EVIDENCE_SCHEMA_URL);
    let grades: Vec<&str> = sidecar["elements"]
        .as_object()
        .expect("elements")
        .values()
        .map(|element| element["evidence"].as_str().expect("grade"))
        .collect();
    for grade in ["inferred", "cited", "static", "observed:2", "observed:3"] {
        assert!(grades.contains(&grade), "fixture missing grade {grade:?}");
    }
    let post = &sidecar["elements"]["/paths/POST ~1api~1runs"];
    assert_eq!(post["depends_on"][0]["kind"], "helper");
    assert_eq!(post["depends_on"][0]["file"], "sim/src/server.rs");
    assert!(
        post["depends_on"][0].get("snippet").is_none(),
        "the sidecar omits dependency snippets like citation snippets"
    );
    assert_valid(&sidecar);
}

#[test]
fn sidecar_without_provenance_or_elements_validates() {
    assert_valid(&serde_json::from_str(&emitted_sidecar(false, false)).expect("parse sidecar"));

    // An empty workspace still emits a valid document.
    let output = emit(&EmitInput::new(&[], &[], &[])).expect("emit empty");
    let sidecar: Value = serde_json::from_str(&output.evidence_json).expect("parse sidecar");
    assert_eq!(sidecar["elements"], json!({}));
    assert_valid(&sidecar);
}

#[test]
fn sidecar_round_trips_through_json() {
    let sidecar: Value =
        serde_json::from_str(&emitted_sidecar(true, false)).expect("parse sidecar");
    let text = serde_json::to_string(&sidecar).expect("serialize sidecar");
    let back: Value = serde_json::from_str(&text).expect("re-parse sidecar");
    assert_eq!(back, sidecar);
    assert_valid(&back);
}

#[test]
fn invalid_sidecars_are_rejected() {
    let base: Value = serde_json::from_str(&emitted_sidecar(true, false)).expect("parse sidecar");
    let first_pointer = base["elements"]
        .as_object()
        .expect("elements")
        .keys()
        .next()
        .expect("one element")
        .clone();

    let mutated = |change: &dyn Fn(&mut Value)| {
        let mut value = base.clone();
        change(&mut value);
        value
    };

    // Wrong evidence grade spelling.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]["evidence"] = json!("verified");
        }),
        "verified",
    );
    // observed:0 is inadmissible.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]["evidence"] = json!("observed:0");
        }),
        "observed:0",
    );
    // Malformed RFC 6901 pointer key.
    assert_invalid(
        &mutated(&|value| {
            let element = value["elements"][&first_pointer].take();
            value["elements"]
                .as_object_mut()
                .expect("elements")
                .insert("not a pointer".to_owned(), element);
        }),
        "not a pointer",
    );
    // Unescaped `~` in a pointer token.
    assert_invalid(
        &mutated(&|value| {
            let element = value["elements"][&first_pointer].take();
            value["elements"]
                .as_object_mut()
                .expect("elements")
                .insert("/paths/GET ~2bad".to_owned(), element);
        }),
        "/paths/GET ~2bad",
    );
    // Missing required top-level field.
    assert_invalid(
        &mutated(&|value| {
            value.as_object_mut().expect("object").remove("openapi");
        }),
        "openapi",
    );
    // Missing required element field.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]
                .as_object_mut()
                .expect("element")
                .remove("evidence");
        }),
        "evidence",
    );
    // Bad citation: missing end_line.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]["citation"] =
                json!({"file": "src/a.rs", "start_line": 1});
        }),
        "end_line",
    );
    // Bad citation: start_line below 1.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]["citation"] =
                json!({"file": "src/a.rs", "start_line": 0, "end_line": 1});
        }),
        "start_line",
    );
    // Unknown field on an element entry.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][&first_pointer]["snippet"] = json!("not part of the contract");
        }),
        "snippet",
    );
    // Dependency entries follow the same strict contract.
    let dependent_pointer = "/paths/POST ~1api~1runs";
    assert_invalid(
        &mutated(&|value| {
            value["elements"][dependent_pointer]["depends_on"][0]["kind"] = json!("mystery");
        }),
        "mystery",
    );
    assert_invalid(
        &mutated(&|value| {
            value["elements"][dependent_pointer]["depends_on"][0]["start_line"] = json!(0);
        }),
        "start_line",
    );
    assert_invalid(
        &mutated(&|value| {
            value["elements"][dependent_pointer]["depends_on"][0]["snippet"] = json!("omitted");
        }),
        "snippet",
    );
    // A half-recorded range (start without end) violates dependentRequired.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][dependent_pointer]["depends_on"][0]
                .as_object_mut()
                .expect("dependency object")
                .remove("end_line");
        }),
        "end_line",
    );
    // A blank dependency name is not a name.
    assert_invalid(
        &mutated(&|value| {
            value["elements"][dependent_pointer]["depends_on"][0]["name"] = json!("");
        }),
        "name",
    );
    // Unknown top-level field.
    assert_invalid(
        &mutated(&|value| {
            value["future"] = json!(true);
        }),
        "future",
    );
    // Incompatible major format version.
    assert_invalid(
        &mutated(&|value| {
            value["format_version"] = json!("2.0");
        }),
        "format_version",
    );
    // Malformed format version.
    assert_invalid(
        &mutated(&|value| {
            value["format_version"] = json!("one");
        }),
        "format_version",
    );
    // Non-hex commit.
    assert_invalid(
        &mutated(&|value| {
            value["provenance"]["commit"] = json!("not-a-sha");
        }),
        "provenance",
    );
    // Malformed timestamp.
    assert_invalid(
        &mutated(&|value| {
            value["provenance"]["generated_at"] = json!("yesterday");
        }),
        "generated_at",
    );
    // The unmutated document is valid, so each failure above is the mutation.
    assert_valid(&base);
}

/// Walk a parsed inline-evidence YAML document and validate every
/// `x-evidence` object against `$defs.inlineEvidence` of the published schema.
#[test]
fn inline_x_evidence_extensions_validate() {
    let inline_yaml = {
        let schemas = vec![run_summary_schema(), create_request_schema()];
        let routes = vec![post_route(), get_route()];
        let evidence = fixture_evidence();
        emit(
            &EmitInput::new(&schemas, &routes, &evidence)
                .with_title("Schema fixture API")
                .with_version("1.2.3")
                .with_inline_evidence(true),
        )
        .expect("emit inline")
        .yaml
    };
    let yaml_value: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&inline_yaml).expect("inline YAML parses");
    let document: Value = serde_json::to_value(yaml_value).expect("YAML value to JSON");

    let schema = schema();
    let inline_validator = jsonschema::validator_for(&json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$defs": schema["$defs"].clone(),
        "$ref": "#/$defs/inlineEvidence"
    }))
    .expect("compile inlineEvidence definition");

    let mut checked = 0;
    let mut saw_dependency = false;
    let mut stack = vec![document];
    while let Some(value) = stack.pop() {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if key == "x-evidence" {
                        let errors: Vec<String> = inline_validator
                            .iter_errors(&child)
                            .map(|error| format!("{error} (at {})", error.instance_path()))
                            .collect();
                        assert!(
                            errors.is_empty(),
                            "invalid x-evidence:\n{}\n{errors:#?}",
                            serde_json::to_string_pretty(&child).expect("child serializes")
                        );
                        if child.get("depends_on").is_some() {
                            saw_dependency = true;
                        }
                        checked += 1;
                    } else {
                        stack.push(child);
                    }
                }
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    assert!(
        checked > 0,
        "no x-evidence extensions found:\n{inline_yaml}"
    );
    assert!(
        saw_dependency,
        "inline x-evidence must carry depends_on like the sidecar entry (review L9)"
    );
}

#[test]
fn demo_evidence_json_validates() {
    let output = Command::new(env!("CARGO_BIN_EXE_nasca"))
        .args(["demo", "--keep"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("spawn nasca demo --keep");
    assert!(
        output.status.success(),
        "nasca demo failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 demo output");
    let workspace = stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("workspace kept at: "))
        .unwrap_or_else(|| panic!("no kept workspace in demo output:\n{stdout}"))
        .to_owned();
    let evidence_path = Path::new(&workspace).join("repo/evidence.json");
    let sidecar: Value =
        serde_json::from_str(&fs::read_to_string(&evidence_path).expect("read demo evidence.json"))
            .expect("demo evidence.json parses");
    let result = std::panic::catch_unwind(|| assert_valid(&sidecar));
    fs::remove_dir_all(&workspace).expect("remove kept demo workspace");
    result.expect("demo evidence.json must validate");
    assert_eq!(sidecar["format_version"], EVIDENCE_FORMAT_VERSION);
}

/// Validate the uncommitted benchmark sidecars under `.scratch` when present.
/// Ignored by default because `.scratch` is a local benchmark checkout, not a
/// committed artifact; run with `cargo test -- --ignored --nocapture`.
///
/// Sidecars produced before format versioning lack `format_version` and
/// `$schema`; they are validated with both fields filled in so the rest of the
/// document (pointers, grades, citations, provenance) is still checked.
#[test]
#[ignore = "validates uncommitted .scratch benchmark evidence"]
fn scratch_benchmark_evidence_validates() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(".scratch");
    let mut checked = 0;
    let mut stack = vec![root];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // Skip dependency and build trees inside benchmark checkouts.
                if !matches!(
                    entry.file_name().to_str(),
                    Some("node_modules" | "target" | ".git" | ".nasca")
                ) {
                    stack.push(path);
                }
            } else if path.file_name().is_some_and(|name| name == "evidence.json") {
                let mut sidecar: Value = serde_json::from_str(
                    &fs::read_to_string(&path).expect("read benchmark evidence.json"),
                )
                .expect("benchmark evidence.json parses");
                let legacy = sidecar.get("format_version").is_none();
                if legacy {
                    sidecar["format_version"] = json!(EVIDENCE_FORMAT_VERSION);
                }
                if sidecar.get("$schema").is_none() {
                    sidecar["$schema"] = json!(EVIDENCE_SCHEMA_URL);
                }
                let errors = errors(&sidecar);
                assert!(
                    errors.is_empty(),
                    "{} failed validation:\n{errors:#?}",
                    path.display()
                );
                println!(
                    "{}: valid{}",
                    path.display(),
                    if legacy {
                        " (pre-versioning sidecar)"
                    } else {
                        ""
                    }
                );
                checked += 1;
            }
        }
    }
    if checked == 0 {
        eprintln!("no .scratch evidence.json files found; nothing to validate");
    }
}
