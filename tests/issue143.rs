//! Issue #143: reusable axum + FastAPI port conformance fixture pair.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nasca::app::{App, ClaimPayload, DiscoverOptions, SchemaSelection, VerifiedContract};
use nasca::brief::generate;
use nasca::changes::{PORT_EXIT_DRIFT, PORT_EXIT_EVIDENCE_MISSING};
use nasca::core::discovery::{Method, Transport};
use nasca::core::evidence::Evidence;
use nasca::core::fragment::{
    Citation, DraftFragment, ParameterDraft, ParameterLocation, PropertyDraft, RequestBodyDraft,
    ResponseDraft, RouteFragment, SchemaFragment, SchemaType, SecurityDraft,
};
use nasca::io::openapi_emit::PointerEvidence;
use nasca::io::store::TaskKind;
use serde_json::{Value, json};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_nasca");
const NO_VIMANAM: &str = "/nonexistent/nasca-test-vimanam";

fn fixture(side: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples/port-conformance")
        .join(side)
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|err| {
        panic!(
            "invalid report JSON ({err}): stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn gate(spec_b: &Path, evidence_b: Option<&Path>, flags: &[&str]) -> Output {
    let original = fixture("axum");
    let mut command = Command::new(BIN);
    command
        .args([
            "changes",
            "--profile",
            "port",
            "--spec-a",
            original.join("openapi.yaml").to_str().unwrap(),
            "--spec-b",
            spec_b.to_str().unwrap(),
            "--vimanam",
            NO_VIMANAM,
            "--json",
        ])
        .env("GIT_CEILING_DIRECTORIES", "/nonexistent");
    if let Some(evidence) = evidence_b {
        command.args(["--evidence-b", evidence.to_str().unwrap()]);
    } else {
        command.args([
            "--evidence-b",
            spec_b
                .with_file_name("missing-evidence.json")
                .to_str()
                .unwrap(),
        ]);
    }
    command.args(flags);
    command.output().expect("spawn gate")
}

/// Give every contract element an evidence entry, so that a scenario about
/// drift or skew is not also a missing-evidence failure (issue #186).
fn complete_evidence(spec: &Value, evidence: &Value) -> Value {
    let mut evidence = evidence.clone();
    let spec = serde_yaml_ng::to_value(spec).expect("spec value");
    let elements = evidence["elements"].as_object_mut().expect("elements");
    for pointer in nasca::standalone::contract_evidence(&spec, |_| None).required {
        elements.entry(pointer).or_insert_with(|| {
            json!({"evidence": "cited", "citation": {"file": "src/filled.rs", "start_line": 1, "end_line": 1}})
        });
    }
    evidence
}

fn write_mutation(
    name: &str,
    mutate: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempdir().expect("tempdir");
    let spec_path = dir.path().join("openapi.yaml");
    let evidence_path = dir.path().join("evidence.json");
    let mut spec: Value = serde_yaml_ng::from_str(
        &fs::read_to_string(fixture("fastapi").join("openapi.yaml")).expect("fixture spec"),
    )
    .expect("parse fixture");
    mutate(&mut spec);
    fs::write(&spec_path, serde_yaml_ng::to_string(&spec).expect("yaml")).expect("spec");
    let evidence: Value = serde_json::from_slice(
        &fs::read(fixture("fastapi").join("evidence.json")).expect("fixture evidence"),
    )
    .expect("parse evidence");
    fs::write(
        &evidence_path,
        complete_evidence(&spec, &evidence).to_string(),
    )
    .expect("evidence");
    assert!(!name.is_empty());
    (dir, spec_path, evidence_path)
}

fn assert_drift(output: &Output, kind: &str, grade: &str) {
    assert_eq!(
        output.status.code(),
        Some(PORT_EXIT_DRIFT),
        "stdout {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let report = report(output);
    assert_eq!(report["port_gate"]["failure_class"], "structural_drift");
    assert!(
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| { change["kind"] == kind && change["grade"] == grade }),
        "{report}"
    );
}

#[test]
fn faithful_pair_passes_and_planted_mutations_fail_with_expected_class() {
    let fastapi = fixture("fastapi");
    let clean = gate(
        &fastapi.join("openapi.yaml"),
        Some(&fastapi.join("evidence.json")),
        &[],
    );
    assert!(
        clean.status.success(),
        "stdout {} stderr {}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    let clean_report = report(&clean);
    assert_eq!(clean_report["changes"], json!([]));
    assert_eq!(clean_report["port_gate"]["passed"], true);

    let (_dir, spec, evidence) = write_mutation("removed field", |spec| {
        spec["components"]["schemas"]["Node"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("label");
        let required = spec["components"]["schemas"]["Node"]["required"]
            .as_array_mut()
            .unwrap();
        required.retain(|name| name != "label");
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "schema_property_removed",
        "PORT-MISSING",
    );

    let (_dir, spec, evidence) = write_mutation("added endpoint", |spec| {
        spec["paths"]["/health"] = json!({"get": {
            "operationId": "health",
            "responses": {"200": {"description": "ok"}}
        }});
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "operation_added",
        "PORT-ADDED",
    );

    let (_dir, spec, evidence) = write_mutation("format drift", |spec| {
        spec["components"]["schemas"]["Node"]["properties"]["id"]["format"] = json!("int64");
    });
    assert_drift(
        &gate(&spec, Some(&evidence), &[]),
        "schema_format_changed",
        "PORT-DRIFT",
    );
}

#[test]
fn missing_evidence_fails_and_skip_evidence_is_explicit() {
    let fastapi = fixture("fastapi");
    let spec = fastapi.join("openapi.yaml");
    let missing = gate(&spec, None, &[]);
    assert_eq!(missing.status.code(), Some(PORT_EXIT_EVIDENCE_MISSING));
    let missing_report = report(&missing);
    assert_eq!(
        missing_report["port_gate"]["failure_class"],
        "missing_evidence"
    );

    let skipped = gate(&spec, None, &["--skip-evidence"]);
    assert!(
        skipped.status.success(),
        "stdout {}",
        String::from_utf8_lossy(&skipped.stdout)
    );
    let skipped_report = report(&skipped);
    assert_eq!(skipped_report["port_gate"]["passed"], true);
    assert_eq!(skipped_report["port_gate"]["skip_evidence"], true);
}

fn pointer_evidence(side: &str) -> Vec<PointerEvidence> {
    let root = fixture(side);
    let source_name = if side == "axum" {
        "src/main.rs"
    } else {
        "main.py"
    };
    let source = fs::read_to_string(root.join(source_name)).expect("source");
    let lines: Vec<&str> = source.lines().collect();
    let sidecar: Value =
        serde_json::from_slice(&fs::read(root.join("evidence.json")).expect("evidence"))
            .expect("evidence json");
    sidecar["elements"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(pointer, element)| {
            let citation = &element["citation"];
            let start = citation["start_line"].as_u64().unwrap() as usize;
            let end = citation["end_line"].as_u64().unwrap() as usize;
            let snippet = lines[start - 1..end].join("\n");
            PointerEvidence::new(
                pointer,
                match element["evidence"].as_str().unwrap() {
                    "static" => Evidence::Static,
                    "cited" => Evidence::Cited,
                    other => panic!("unexpected fixture evidence grade {other}"),
                },
            )
            .with_citation(Citation {
                file: citation["file"].as_str().unwrap().to_owned(),
                start_line: start as u32,
                end_line: end as u32,
                snippet,
            })
        })
        .collect()
}

#[test]
fn axum_fixture_brief_retains_recursive_node_as_named_cycle() {
    let input = VerifiedContract {
        yaml: fs::read_to_string(fixture("axum").join("openapi.yaml")).expect("spec"),
        commit: "fixture".to_owned(),
        schemas: Vec::new(),
        routes: Vec::new(),
        evidence: pointer_evidence("axum"),
    };
    let bundle = generate(&input, &["getNode".to_owned()], false).expect("brief");
    assert_eq!(bundle.manifest.operations.len(), 1);
    assert_eq!(
        bundle.manifest.operations[0].operation_id.as_deref(),
        Some("getNode")
    );
    let node = &bundle.shared_schemas["Node"];
    assert_eq!(node.cycle_markers.len(), 1);
    assert_eq!(node.cycle_markers[0].target, "Node");
    assert_eq!(
        node.cycle_markers[0].pointer,
        "/components/schemas/Node/properties/children/items/$ref"
    );
    assert!(bundle.shared_schemas.contains_key("Error"));
    assert!(!bundle.shared_schemas.contains_key("NodeList"));
}

fn copy_source(side: &str, destination: &Path) {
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

#[test]
fn committed_evidence_reverifies_cleanly_against_both_sources() {
    for side in ["axum", "fastapi"] {
        let dir = tempdir().expect("tempdir");
        let root = dir.path().join(side);
        copy_source(side, &root);
        fs::copy(
            fixture(side).join("openapi.yaml"),
            root.join("openapi.yaml"),
        )
        .expect("copy fixture spec");
        fs::copy(
            fixture(side).join("evidence.json"),
            root.join("evidence.json"),
        )
        .expect("copy fixture evidence");
        let output = Command::new(BIN)
            .args([
                "verify",
                "--strict",
                "--repo",
                root.to_str().unwrap(),
                "--spec",
                root.join("openapi.yaml").to_str().unwrap(),
                "--evidence",
                root.join("evidence.json").to_str().unwrap(),
                "--json",
            ])
            .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
            .output()
            .expect("portable verify");
        assert!(
            output.status.success(),
            "{side}: stdout {} stderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report = report(&output);
        assert_eq!(report["checked"], 23, "{side}: {report}");
        assert_eq!(report["valid"], 23, "{side}: {report}");
        assert_eq!(report["stale"], json!([]), "{side}: {report}");
        assert_eq!(report["missing_evidence"], json!([]), "{side}: {report}");
        assert_eq!(report["orphan_evidence"], json!([]), "{side}: {report}");
    }
}

#[test]
fn both_real_adapters_discover_the_fixture_sources() {
    for side in ["axum", "fastapi"] {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join(side);
        copy_source(side, &repo);
        let mut app = App::init(&repo).expect("init");
        let discovery = app
            .discover_with_options(
                &[],
                DiscoverOptions {
                    schemas: SchemaSelection::All,
                    ..DiscoverOptions::default()
                },
            )
            .unwrap_or_else(|err| panic!("{side} discovery: {err}"));
        assert!(discovery.routes_enqueued >= 3, "{side}: {discovery:?}");
        assert!(discovery.schemas_enqueued >= 3, "{side}: {discovery:?}");
        assert_eq!(discovery.schemas_parked, 0, "{side}: {discovery:?}");
    }
}

fn fixture_source_file(side: &str) -> &'static str {
    if side == "axum" {
        "src/main.rs"
    } else {
        "main.py"
    }
}

fn source_citation(side: &str, needle: &str) -> Citation {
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

fn assert_eq_one<T>(matches: &[(usize, T)], side: &str, needle: &str) {
    assert_eq!(
        matches.len(),
        1,
        "{side}: expected exactly one source line containing {needle:?}, got {}",
        matches.len()
    );
}

fn fixture_method(method: &str) -> Method {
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

fn fixture_response(
    content_type: Option<&str>,
    schema_ref: Option<&str>,
    headers: BTreeMap<String, PropertyDraft>,
    citation: Citation,
) -> ResponseDraft {
    ResponseDraft {
        content_type: content_type.map(str::to_owned),
        schema_ref: schema_ref.map(str::to_owned),
        properties: BTreeMap::new(),
        headers,
        citation,
        description: None,
    }
}

fn fixture_schema_fragment(task: &ClaimPayload) -> DraftFragment {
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
        task_id: task.task_id.clone(),
        name: task.target_key.clone(),
        source_kind,
        citation: declaration,
        description: None,
        properties,
    })
}

fn handler_operation_id(snippet: &str) -> Option<String> {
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

fn fixture_route_fragment(side: &str, task: &ClaimPayload) -> DraftFragment {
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
        parameters,
        request_body,
        responses,
    }))
}

#[test]
fn full_pipeline_loop_matches_committed_fixture_artifacts_for_both_sides() {
    for side in ["axum", "fastapi"] {
        let dir = tempdir().expect("tempdir");
        let repo = dir.path().join(side);
        copy_source(side, &repo);
        let mut app = App::init(&repo).expect("init");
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

        let assembled = app.assemble(false).expect("assemble");
        assert!(assembled.stale.is_empty(), "{side}: {:?}", assembled.stale);
        assert!(
            assembled.requeued_tasks.is_empty(),
            "{side}: {:?}",
            assembled.requeued_tasks
        );
        assert!(
            assembled.path_findings.is_empty(),
            "{side}: {:?}",
            assembled.path_findings
        );
        assert_eq!(assembled.routes, 3, "{side}");
        assert_eq!(assembled.schemas, 3, "{side}");
        let assembled_value: Value =
            serde_yaml_ng::from_str(&assembled.yaml).expect("assembled yaml");
        assert_eq!(
            assembled_value["paths"]["/nodes"]["post"]["requestBody"]["required"],
            json!(true),
            "{side}: required JSON request body must be emitted"
        );

        let verify = Command::new(BIN)
            .args([
                "verify",
                "--strict",
                "--repo",
                repo.to_str().unwrap(),
                "--spec",
                repo.join("openapi.yaml").to_str().unwrap(),
                "--evidence",
                repo.join("evidence.json").to_str().unwrap(),
                "--json",
            ])
            .env("GIT_CEILING_DIRECTORIES", "/nonexistent")
            .output()
            .expect("verify assembled fixture");
        assert!(
            verify.status.success(),
            "{side}: verify stdout {} stderr {}",
            String::from_utf8_lossy(&verify.stdout),
            String::from_utf8_lossy(&verify.stderr)
        );

        let committed = fixture(side);
        let normalize_evidence = |text: &str| -> Value {
            let mut value: Value = serde_json::from_str(text).expect("evidence JSON");
            if let Some(object) = value.as_object_mut() {
                // Provenance commit/timestamp depend on the checkout and wall
                // clock; everything else in the sidecar is deterministic.
                object.remove("provenance");
            }
            value
        };
        if std::env::var_os("NASCA_UPDATE_PORT_FIXTURES").is_some() {
            fs::write(committed.join("openapi.yaml"), &assembled.yaml).expect("update spec");
            let mut normalized =
                serde_json::to_string_pretty(&normalize_evidence(&assembled.evidence_json))
                    .expect("serialize normalized evidence");
            normalized.push('\n');
            fs::write(committed.join("evidence.json"), normalized).expect("update evidence");
        }
        assert_eq!(
            assembled.yaml,
            fs::read_to_string(committed.join("openapi.yaml")).expect("committed spec"),
            "{side}: assembled contract differs from committed fixture; regenerate with NASCA_UPDATE_PORT_FIXTURES=1"
        );
        assert_eq!(
            normalize_evidence(&assembled.evidence_json),
            normalize_evidence(
                &fs::read_to_string(committed.join("evidence.json")).expect("committed evidence")
            ),
            "{side}: assembled evidence differs from committed fixture; regenerate with NASCA_UPDATE_PORT_FIXTURES=1"
        );
    }
}
