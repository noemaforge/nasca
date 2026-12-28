use super::*;
use crate::core::evidence::Evidence;
use crate::core::fragment::{RouteFragment, SchemaFragment};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};

fn evidence(pointer: &str) -> PointerEvidence {
    PointerEvidence::new(pointer, Evidence::Cited).with_citation(Citation {
        file: "src/main.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "fn main() {}".to_owned(),
    })
}

fn cyclic_contract() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Cycle", "version": "1"},
        "paths": {"/nodes/{id}": {"get": {
            "operationId": "getNode",
            "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
            "responses": {"200": {"content": {"application/json": {"schema": {"$ref": "#/components/schemas/Node"}}}}}
        }}},
        "components": {"schemas": {"Node": {
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "string", "format": "uuid"},
                "children": {"type": "array", "items": {"$ref": "#/components/schemas/Node"}}
            }
        }}}
    })
}

fn cyclic_evidence() -> Vec<PointerEvidence> {
    [
        "/paths/GET ~1nodes~1{id}",
        "/paths/GET ~1nodes~1{id}/parameters/0",
        "/paths/GET ~1nodes~1{id}/responses/200",
        "/components/schemas/Node",
        "/components/schemas/Node/properties/id",
        "/components/schemas/Node/properties/children",
        "/components/schemas/Node/properties/children/items",
    ]
    .iter()
    .map(|pointer| evidence(pointer))
    .collect()
}

fn input() -> VerifiedContract {
    VerifiedContract {
        yaml: serde_yaml_ng::to_string(&cyclic_contract()).expect("yaml"),
        commit: "0123456789abcdef".to_owned(),
        schemas: Vec::<SchemaFragment>::new(),
        routes: Vec::<RouteFragment>::new(),
        evidence: cyclic_evidence(),
    }
}

#[test]
fn cyclic_closure_terminates_and_marks_backedge() {
    let bundle = generate(&input(), &[], false).expect("brief");
    assert_eq!(bundle.manifest.operations.len(), 1);
    let node = &bundle.shared_schemas["Node"];
    assert_eq!(node.cycle_markers.len(), 1);
    assert_eq!(node.cycle_markers[0].target, "Node");
    assert_eq!(
        node.cycle_markers[0].pointer,
        "/components/schemas/Node/properties/children/items/$ref"
    );
    assert_eq!(bundle.operations[0].shared_schemas, vec!["Node"]);
}

#[test]
fn checklist_is_exact_fingerprint_per_operation_view() {
    let contract = cyclic_contract();
    let document = fingerprint(&contract);
    let bundle = generate(&input(), &[], false).expect("brief");
    let expected = serde_json::to_value(document.per_operation_view()["GET /nodes/{id}"])
        .expect("fingerprint json");
    let actual =
        serde_json::to_value(&bundle.operations[0].acceptance_checklist).expect("checklist json");
    assert_eq!(actual, expected);
}

fn assert_markdown_represents(markdown: &str, value: &Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                assert!(
                    markdown.contains(key.as_str()),
                    "markdown is missing JSON key {key:?}"
                );
                assert_markdown_represents(markdown, child);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_markdown_represents(markdown, item);
            }
        }
        Value::String(text) => {
            let escaped = serde_json::to_string(text).expect("string JSON");
            assert!(
                markdown.contains(text.as_str()) || markdown.contains(&escaped),
                "markdown is missing JSON string {text:?}"
            );
        }
        Value::Null => assert!(markdown.contains("null"), "markdown is missing null"),
        Value::Bool(boolean) => assert!(
            markdown.contains(&boolean.to_string()),
            "markdown is missing bool {boolean}"
        ),
        Value::Number(number) => assert!(
            markdown.contains(&number.to_string()),
            "markdown is missing number {number}"
        ),
    }
}

#[test]
fn markdown_contains_every_json_field_and_scalar() {
    let bundle = generate(&input(), &[], false).expect("brief");
    let operation = &bundle.operations[0];
    let markdown = operation.render_markdown();
    let value = serde_json::to_value(operation).expect("json");
    for (field, field_value) in value.as_object().expect("object") {
        assert!(
            markdown.contains(&format!("## `{field}`")),
            "missing {field}"
        );
        assert_markdown_represents(&markdown, field_value);
    }
}

#[test]
fn selectors_agree_with_manifest_and_unknown_fails() {
    let bundle = generate(&input(), &["getNode".to_owned()], false).expect("selected");
    assert_eq!(
        bundle.manifest.operations[0].operation_id.as_deref(),
        Some("getNode")
    );
    let error = generate(&input(), &["missing".to_owned()], false).expect_err("unknown");
    assert!(matches!(error, BriefError::UnknownSelector { .. }));
}

#[test]
fn generation_is_byte_deterministic() {
    let first = generate(&input(), &[], false).expect("first").files();
    let second = generate(&input(), &[], false).expect("second").files();
    assert_eq!(first, second);
}

#[test]
fn missing_snippet_fails_closed() {
    let mut input = input();
    input.evidence[0].citation = None;
    let error = generate(&input, &[], false).expect_err("missing citation");
    assert!(matches!(error, BriefError::MissingSource { .. }));
}
#[test]
fn shared_schema_filenames_are_unique_case_insensitively() {
    let contract = json!({
        "openapi": "3.1.0",
        "info": {"title": "Case", "version": "1"},
        "paths": {"/x": {"get": {
            "operationId": "getX",
            "responses": {"200": {
                "description": "ok",
                "content": {
                    "application/json": {"schema": {"$ref": "#/components/schemas/Foo"}},
                    "application/x-foo": {"schema": {"$ref": "#/components/schemas/foo"}}
                }
            }}
        }}},
        "components": {"schemas": {
            "Foo": {"type": "object", "properties": {"a": {"type": "string"}}},
            "foo": {"type": "object", "properties": {"b": {"type": "integer"}}}
        }}
    });
    let evidence: Vec<PointerEvidence> = [
        "/paths/GET ~1x",
        "/paths/GET ~1x/responses/200",
        "/components/schemas/Foo",
        "/components/schemas/Foo/properties/a",
        "/components/schemas/foo",
        "/components/schemas/foo/properties/b",
    ]
    .iter()
    .map(|pointer| evidence(pointer))
    .collect();
    let bundle = generate(
        &VerifiedContract {
            yaml: serde_yaml_ng::to_string(&contract).expect("yaml"),
            commit: "fixture".to_owned(),
            schemas: Vec::new(),
            routes: Vec::new(),
            evidence,
        },
        &[],
        false,
    )
    .expect("brief");
    let files = bundle.files();
    let schema_files: Vec<&String> = files
        .keys()
        .filter(|path| path.starts_with("shared/schemas/"))
        .collect();
    assert_eq!(schema_files.len(), 2, "{schema_files:?}");
    let lower: BTreeSet<String> = schema_files
        .iter()
        .map(|path| path.to_ascii_lowercase())
        .collect();
    assert_eq!(
        lower.len(),
        2,
        "case-insensitive collision: {schema_files:?}"
    );
    let foo: Value = serde_json::from_str(&files["shared/schemas/Foo.json"]).expect("Foo");
    let lower_foo: Value = serde_json::from_str(&files["shared/schemas/foo~2.json"]).expect("foo");
    assert_eq!(foo["name"], "Foo");
    assert_eq!(lower_foo["name"], "foo");
}

#[test]
fn a_path_item_is_read_beside_and_behind_its_reference() {
    let contract = json!({
        "paths": {"/a": {"$ref": "#/components/pathItems/A", "get": {"operationId": "near"}}},
        "components": {"pathItems": {"A": {
            "get": {"operationId": "hidden"},
            "post": {"operationId": "behind"},
        }}},
    });
    let id = |method| raw_operation(&contract, method, "/a").map(|raw| &raw["operationId"]);
    assert_eq!(id("GET"), Some(&json!("near")));
    assert_eq!(id("POST"), Some(&json!("behind")));
    assert_eq!(id("PUT"), None);
}

#[test]
fn brief_elements_cover_composition_additional_properties_and_path_item_parameters() {
    let contract = json!({
        "openapi": "3.1.0",
        "info": {"title": "Coverage", "version": "1"},
        "paths": {"/things": {
            "parameters": [
                {"name": "trace", "in": "query", "required": false, "schema": {"type": "string"}}
            ],
            "get": {
                "operationId": "listThings",
                "parameters": [
                    {"name": "id", "in": "query", "required": false, "schema": {"type": "string"}}
                ],
                "responses": {"200": {
                    "description": "ok",
                    "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Thing"}}}
                }}
            }
        }},
        "components": {"schemas": {
            "Thing": {
                "type": "object",
                "properties": {
                    "extra": {"type": "object", "additionalProperties": {"type": "string"}},
                    "choice": {"oneOf": [{"type": "string"}, {"type": "number"}]},
                    "patternMap": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
                    "tuple": {"type": "array", "prefixItems": [{"type": "string"}, {"type": "integer"}]},
                    "negated": {"not": {"type": "string"}}
                }
            }
        }}
    });
    let pointers = [
        "/paths/GET ~1things",
        "/paths/~1things/parameters/0",
        "/paths/GET ~1things/parameters/0",
        "/paths/GET ~1things/responses/200",
        "/components/schemas/Thing",
        "/components/schemas/Thing/properties/extra",
        "/components/schemas/Thing/properties/extra/additionalProperties",
        "/components/schemas/Thing/properties/choice",
        "/components/schemas/Thing/properties/choice/oneOf/0",
        "/components/schemas/Thing/properties/choice/oneOf/1",
        "/components/schemas/Thing/properties/patternMap",
        "/components/schemas/Thing/properties/patternMap/patternProperties/^x-",
        "/components/schemas/Thing/properties/tuple",
        "/components/schemas/Thing/properties/tuple/prefixItems/0",
        "/components/schemas/Thing/properties/tuple/prefixItems/1",
        "/components/schemas/Thing/properties/negated",
        "/components/schemas/Thing/properties/negated/not",
    ];
    let evidence: Vec<PointerEvidence> = pointers.iter().map(|pointer| evidence(pointer)).collect();
    let bundle = generate(
        &VerifiedContract {
            yaml: serde_yaml_ng::to_string(&contract).expect("yaml"),
            commit: "fixture".to_owned(),
            schemas: Vec::new(),
            routes: Vec::new(),
            evidence,
        },
        &[],
        false,
    )
    .expect("brief");
    let operation_pointers: Vec<&str> = bundle.operations[0]
        .elements
        .iter()
        .map(|element| element.pointer.as_str())
        .collect();
    assert!(
        operation_pointers.contains(&"/paths/~1things/parameters/0"),
        "{operation_pointers:?}"
    );
    let schema_pointers: Vec<&str> = bundle.shared_schemas["Thing"]
        .elements
        .iter()
        .map(|element| element.pointer.as_str())
        .collect();
    for expected in [
        "/components/schemas/Thing/properties/extra/additionalProperties",
        "/components/schemas/Thing/properties/choice/oneOf/0",
        "/components/schemas/Thing/properties/choice/oneOf/1",
        "/components/schemas/Thing/properties/patternMap/patternProperties/^x-",
        "/components/schemas/Thing/properties/tuple/prefixItems/0",
        "/components/schemas/Thing/properties/tuple/prefixItems/1",
        "/components/schemas/Thing/properties/negated/not",
    ] {
        assert!(
            schema_pointers.contains(&expected),
            "missing {expected}: {schema_pointers:?}"
        );
    }
}

#[test]
fn prose_fields_and_markdown_tables_cover_expanded_metadata_and_pipes() {
    let mut bundle = generate(&input(), &[], false).expect("brief");
    for field in ["title", "$schema", "$id", "$comment"] {
        assert!(
            bundle.operations[0]
                .prose_fields
                .iter()
                .any(|listed| listed == field),
            "prose_fields missing {field}: {:?}",
            bundle.operations[0].prose_fields
        );
    }
    let operation = &mut bundle.operations[0];
    operation.parameters[0].name = "id|raw".to_owned();
    operation.responses[0].status = "2|0".to_owned();
    operation.responses[0]
        .headers
        .insert("X|Header".to_owned(), SchemaShape::default());
    let markdown = operation.render_markdown();
    assert!(markdown.contains("`id\\|raw`"), "{markdown}");
    assert!(markdown.contains("`2\\|0`"), "{markdown}");
    assert!(markdown.contains("X\\|Header"), "{markdown}");
}

#[cfg(unix)]
#[test]
fn write_to_rejects_symlink_output_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let bundle = generate(&input(), &[], false).expect("brief");
    let dir = std::env::temp_dir().join(format!(
        "nasca-brief-symlink-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let target = dir.join("target");
    std::fs::create_dir_all(&target).expect("target");
    let out = dir.join("briefs");
    symlink(&target, &out).expect("symlink");
    let error = bundle.write_to(&out).expect_err("symlink rejected");
    match error {
        BriefError::Output { message, .. } => {
            assert!(message.contains("symbolic link"), "{message}");
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(
        std::fs::symlink_metadata(&out)
            .expect("symlink metadata")
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::read_dir(&target)
            .expect("target entries")
            .next()
            .is_none()
    );
    std::fs::remove_file(&out).expect("remove symlink");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_to_stages_atomically_and_leaves_no_temp_directory() {
    let bundle = generate(&input(), &[], false).expect("brief");
    let dir = std::env::temp_dir().join(format!(
        "nasca-brief-atomic-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("parent");
    let out = dir.join("briefs");
    std::fs::create_dir_all(&out).expect("empty out dir");
    bundle.write_to(&out).expect("write briefs");
    assert!(out.join("manifest.json").is_file());
    let entries: Vec<String> = std::fs::read_dir(&dir)
        .expect("parent entries")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(entries, vec!["briefs".to_owned()], "{entries:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
