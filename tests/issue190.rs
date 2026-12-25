//! Issue #190: a port in a language without an adapter writes out the schemas
//! that the original refers to, and passes the port gate if they say the same.

use std::fs;
use std::path::Path;
use std::process::Command;

use nasca::core::schema_places::{ContractSide, align_fingerprints};
use nasca::fingerprint::{diff_fingerprints, fingerprint};
use serde_json::{Value, json};

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/components/schemas/{name}")})
}

fn health() -> Value {
    json!({"type": "object", "required": ["status"], "properties": {"status": {"type": "string"}}})
}

/// A contract with one operation for each used schema.
fn contract(uses: &[Value], schemas: Value) -> Value {
    let paths: serde_json::Map<_, _> = uses
        .iter()
        .enumerate()
        .map(|(at, schema)| {
            let content = json!({"application/json": {"schema": schema}});
            let operation = json!({"get": {"responses": {
                "200": {"description": "ok", "content": content}
            }}});
            (format!("/r{at}"), operation)
        })
        .collect();
    json!({
        "openapi": "3.1.0",
        "info": {"title": "t", "version": "1"},
        "paths": paths,
        "components": {"schemas": schemas}
    })
}

/// The kinds of the differences that the port gate would see.
fn differences(from: &Value, to: &Value) -> Vec<String> {
    let (a, b) = (fingerprint(from), fingerprint(to));
    let side = |contract, fingerprint| ContractSide {
        contract,
        fingerprint,
    };
    let aligned = align_fingerprints(side(from, &a), side(to, &b), None);
    let (a, b) = aligned.as_ref().map_or((&a, &b), |(a, b)| (a, b));
    diff_fingerprints(a, b)
        .into_iter()
        .map(|delta| format!("{} {}", delta.kind, delta.pointer))
        .collect()
}

fn aligns(from: &Value, to: &Value) -> bool {
    let (a, b) = (fingerprint(from), fingerprint(to));
    let side = |contract, fingerprint| ContractSide {
        contract,
        fingerprint,
    };
    align_fingerprints(side(from, &a), side(to, &b), None).is_some()
}

#[track_caller]
fn assert_same(from: &Value, to: &Value) {
    assert_eq!(differences(from, to), Vec::<String>::new());
    assert_eq!(differences(to, from), Vec::<String>::new());
}

#[track_caller]
fn assert_differs(from: &Value, to: &Value) {
    assert!(!differences(from, to).is_empty(), "{from} and {to}");
    assert!(!differences(to, from).is_empty(), "{to} and {from}");
}

#[test]
fn a_written_out_schema_is_the_same() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    assert_same(&from, &contract(&[health()], json!({})));

    // Nested, in every keyword that holds schemas.
    let holder = |inner: &Value| {
        json!({
            "type": "object",
            "properties": {"a": inner, "b": {"type": "array", "items": inner}},
            "patternProperties": {"^x/y": inner},
            "additionalProperties": inner,
            "oneOf": [inner, {"type": "null"}],
            "anyOf": [inner],
            "allOf": [inner],
            "prefixItems": [inner],
            "not": inner
        })
    };
    let from = contract(
        &[reference("Holder")],
        json!({"Holder": holder(&reference("Health")), "Health": health()}),
    );
    assert_same(&from, &contract(&[holder(&health())], json!({})));
}

#[test]
fn a_written_out_schema_that_differs_is_reported() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let mut other = health();
    other["properties"]["status"]["type"] = json!("integer");
    assert_differs(&from, &contract(&[other], json!({})));
    let mut other = health();
    other["properties"]["extra"] = json!({"type": "string"});
    assert_differs(&from, &contract(&[other], json!({})));
    let mut other = health();
    other["required"] = json!([]);
    assert_differs(&from, &contract(&[other], json!({})));
}

#[test]
fn a_renamed_or_missing_schema_is_reported() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let renamed = contract(&[reference("Status")], json!({"Status": health()}));
    assert_differs(&from, &renamed);
    // The port still refers to a schema that it does not declare.
    let uses = [reference("Health"), reference("Health")];
    let twice = contract(&uses, json!({"Health": health()}));
    let half = contract(&[health(), reference("Health")], json!({}));
    assert_differs(&twice, &half);
    // A declared schema that nothing uses.
    let unused = contract(&[health()], json!({"Health": health()}));
    assert_differs(&unused, &contract(&[health()], json!({})));
}

#[test]
fn a_schema_that_refers_to_itself_does_not_run_on() {
    let node = |inner: Value| json!({"type": "object", "properties": {"next": inner}});
    let from = contract(
        &[reference("Node")],
        json!({"Node": node(reference("Node"))}),
    );
    assert_same(&from, &from);
    let to = contract(
        &[node(reference("Node"))],
        json!({"Node": node(reference("Node"))}),
    );
    assert_same(&from, &to);
    assert_differs(&from, &contract(&[node(node(json!({})))], json!({})));

    // Each schema holds four more, two levels down. The port is one level out of
    // step, so that a reference always meets a schema that is written out.
    let pair = |inner: &Value| json!({"properties": {"a": inner, "b": inner}});
    let deep = |prefix: &str, count: usize, first: &dyn Fn(Value) -> Value| {
        let schemas: serde_json::Map<_, _> = (0..count)
            .map(|at| {
                let next = reference(&format!("{prefix}{}", at + 1));
                (format!("{prefix}{at}"), pair(&pair(&next)))
            })
            .collect();
        contract(
            &[first(reference(&format!("{prefix}0")))],
            Value::Object(schemas),
        )
    };
    // Too deep, and not too deep but 4^12 schemas in all.
    for count in [40, 12] {
        let from = deep("A", count, &|inner| pair(&pair(&inner)));
        let to = deep("B", count, &|inner| pair(&inner));
        assert!(!aligns(&from, &to), "{count}");
        assert_differs(&from, &to);
    }
    let from = deep("A", 3, &|inner| pair(&pair(&inner)));
    let to = deep("B", 3, &|inner| pair(&inner));
    assert!(aligns(&from, &to));
}

fn body(schema: &Value) -> Value {
    json!({"content": {"application/json": {"schema": schema}}})
}

fn post(schema: &Value) -> Value {
    json!({"post": {"requestBody": body(schema), "responses": {}}})
}

fn parameter(schema: &Value) -> Value {
    let mut parameter = body(schema);
    parameter["name"] = json!("q");
    parameter["in"] = json!("query");
    parameter
}

/// The fingerprint holds no callbacks, webhooks or `content` of a parameter, but
/// they can refer to a schema all the same.
#[test]
fn a_schema_that_an_unseen_place_uses_is_not_dropped() {
    type Place = (&'static str, Box<dyn Fn(&mut Value, &Value)>);
    let places: Vec<Place> = vec![
        (
            "callback",
            Box::new(move |spec, schema| {
                spec["paths"]["/r0"]["get"]["callbacks"] =
                    json!({"done": {"{$url}": post(schema)}});
            }),
        ),
        (
            "parameter",
            Box::new(move |spec, schema| {
                spec["paths"]["/r0"]["get"]["parameters"] = json!([parameter(schema)]);
            }),
        ),
        (
            "webhook",
            Box::new(move |spec, schema| {
                spec["webhooks"] = json!({"done": post(schema)});
            }),
        ),
        (
            "unused response",
            Box::new(move |spec, schema| {
                spec["components"]["responses"] = json!({"Unused": body(schema)});
            }),
        ),
        (
            "replaced parameter",
            Box::new(move |spec, schema| {
                let parameter =
                    |schema: &Value| json!([{"name": "q", "in": "query", "schema": schema}]);
                spec["paths"]["/r0"]["parameters"] = parameter(schema);
                spec["paths"]["/r0"]["get"]["parameters"] = parameter(&json!({"type": "string"}));
            }),
        ),
    ];
    for (name, place) in places {
        let mut from = contract(&[reference("Health")], json!({"Health": health()}));
        place(&mut from, &reference("Health"));
        for schema in [reference("Health"), json!({"type": "integer"})] {
            let mut to = contract(&[health()], json!({}));
            place(&mut to, &schema);
            assert!(!differences(&from, &to).is_empty(), "{name}: {schema}");
            // A brief for the operation sees what belongs to it.
            let other = |spec: &Value| {
                let mut spec = spec.clone();
                spec["paths"]["/other"] = contract(&[health()], json!({}))["paths"]["/r0"].clone();
                spec
            };
            let (code, text) = gate(&other(&from), &other(&to), Some("/r0"));
            let of_operation = !["webhook", "unused response"].contains(&name);
            let expected = if of_operation { 3 } else { 0 };
            assert_eq!(code, Some(expected), "{name}: {text}");
        }
    }
}

/// What a callback leads to counts too, even if an operation uses it as well.
/// The gate must refuse all of these, with a brief for `/r0` and without one.
#[test]
fn a_schema_behind_an_unseen_place_is_not_dropped() {
    let holder = |inner: &Value| json!({"type": "object", "properties": {"p": inner}});
    let callback =
        |target: &str| json!({"done": {"{$url}": {"post": {"requestBody": {"$ref": target}}}}});
    let refused = |name: &str, from: &Value, to: &Value| {
        for scope in [None, Some("/r0")] {
            let (code, text) = gate(from, to, scope);
            assert_eq!(code, Some(3), "{name} {scope:?}: {text}");
        }
    };

    // Through another schema, which the port keeps or changes.
    let mut from = contract(
        &[reference("Health")],
        json!({"Health": health(), "K": holder(&reference("Health"))}),
    );
    from["paths"]["/r0"]["get"]["callbacks"] = json!({"done": {"{$url}": post(&reference("K"))}});
    for inner in [reference("Health"), json!({"type": "integer"})] {
        let mut to = contract(&[health()], json!({"K": holder(&inner)}));
        to["paths"]["/r0"]["get"]["callbacks"] = from["paths"]["/r0"]["get"]["callbacks"].clone();
        refused("schema", &from, &to);
    }

    // Through a shared body that another operation, or this one, uses too.
    for user in ["/r0", "/r1"] {
        let shared = "#/components/requestBodies/S";
        let uses = [reference("Health"), json!({"type": "string"})];
        let mut from = contract(&uses, json!({"Health": health()}));
        from["components"]["requestBodies"] = json!({"S": body(&reference("Health"))});
        from["paths"][user]["get"]["requestBody"] = json!({"$ref": shared});
        from["paths"]["/r0"]["get"]["callbacks"] = callback(shared);
        let mut to = contract(&[health(), json!({"type": "string"})], json!({}));
        to["paths"][user]["get"]["requestBody"] = body(&health());
        to["paths"]["/r0"]["get"]["callbacks"] = callback(shared);
        refused(user, &from, &to);
        to["components"]["requestBodies"] = from["components"]["requestBodies"].clone();
        refused(user, &from, &to);
    }

    // Beside the reference that is followed, and behind a shared operation.
    let place = json!({"done": {"{$url}": post(&reference("Health"))}});
    let mut from = contract(&[reference("Health")], json!({"Health": health()}));
    from["paths"]["/r0"]["get"]["callbacks"] = place.clone();
    let mut to = contract(&[health()], json!({}));
    to["paths"]["/r0"]["get"]["callbacks"] = place;
    for spec in [&mut from, &mut to] {
        spec["paths"]["/alias"] = json!({"$ref": "#/paths/~1r0"});
    }
    refused("alias", &from, &to);
}

/// The fingerprint drops a known keyword whose value has the wrong type.
#[test]
fn a_reference_that_the_fingerprint_drops_keeps_its_schema() {
    for schema in [
        json!({"items": [reference("Health")]}),
        json!({"oneOf": {"a": reference("Health")}}),
        json!({"additionalProperties": [reference("Health")]}),
        json!({"properties": {"p": {"items": [reference("Health")]}}}),
    ] {
        let uses = [reference("Health"), schema.clone()];
        let from = contract(&uses, json!({"Health": health()}));
        assert_differs(&from, &contract(&[health(), schema], json!({})));
    }
}

/// A media type that refers to a schema, where its `schema` should.
#[test]
fn a_misplaced_reference_keeps_its_schema() {
    let spec = |used: Value, media: Value, schemas: Value| {
        let mut spec = contract(&[used, json!({})], schemas);
        spec["paths"]["/r1"]["get"]["responses"]["200"]["content"]["application/json"] = media;
        spec
    };
    let from = spec(
        reference("Health"),
        reference("Health"),
        json!({"Health": health()}),
    );
    assert_differs(&from, &spec(health(), json!({}), json!({})));
}

/// Every operation of a large port writes its schemas out.
#[test]
fn a_large_port_is_compared() {
    let wide = |at: usize| {
        let properties: serde_json::Map<_, _> = (0..40)
            .map(|field| {
                (
                    format!("f{field}"),
                    json!({"type": "string", "minLength": at}),
                )
            })
            .collect();
        json!({"type": "object", "properties": properties})
    };
    let count = 2000;
    let uses: Vec<_> = (0..count).map(|at| reference(&format!("S{at}"))).collect();
    let schemas = (0..count).map(|at| (format!("S{at}"), wide(at))).collect();
    let from = contract(&uses, Value::Object(schemas));
    let written: Vec<_> = (0..count).map(wide).collect();
    assert_same(&from, &contract(&written, json!({})));
}

#[test]
fn the_report_says_when_schemas_are_compared_as_written() {
    let mut discriminated = health();
    discriminated["discriminator"] = json!({"propertyName": "status"});
    let from = contract(
        &[reference("Health")],
        json!({"Health": discriminated.clone()}),
    );
    let (code, text) = gate(&from, &contract(&[discriminated], json!({})), None);
    assert_eq!(code, Some(3), "{text}");
    assert!(text.contains("inline schemas were not compared"), "{text}");
    let (code, text) = gate(&from, &from, None);
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("inline schemas were not compared"), "{text}");
}

#[test]
fn a_property_is_not_a_pattern() {
    let holder = |property: &str| {
        json!({
            "properties": {"a": {"type": property}},
            "patternProperties": {"a": {"type": "string"}}
        })
    };
    let from = contract(&[reference("Holder")], json!({"Holder": holder("string")}));
    assert_same(&from, &contract(&[holder("string")], json!({})));
    assert_differs(&from, &contract(&[holder("integer")], json!({})));
}

/// Unfolding copies what the schemas hold, so a large enumeration counts.
#[test]
fn a_large_schema_that_is_used_often_is_not_copied_each_time() {
    let holder = |inner: Value| {
        let properties: serde_json::Map<_, _> = (0..1500)
            .map(|at| (format!("p{at}"), inner.clone()))
            .collect();
        json!({"properties": properties})
    };
    let to = contract(&[holder(json!({}))], json!({}));
    for (values, expected) in [(10, true), (3000, false)] {
        let names: Vec<_> = (0..values).map(|at| format!("value{at}")).collect();
        let schemas = json!({"Big": {"enum": names}});
        let from = contract(&[holder(reference("Big"))], schemas);
        assert_eq!(aligns(&from, &to), expected, "{values}");
    }
}

/// A shared response is read where an operation refers to it, so its schemas are
/// compared, and its name is not the name of a schema.
#[test]
fn a_shared_response_can_be_written_out_too() {
    let content = |schema: Value| json!({"content": {"application/json": {"schema": schema}}});
    let mut from = contract(&[], json!({"Health": health()}));
    from["paths"]["/r0"]["get"]["responses"]["200"] =
        json!({"$ref": "#/components/responses/Health"});
    from["components"]["responses"] = json!({"Health": content(reference("Health"))});
    let mut to = contract(&[], json!({}));
    to["paths"]["/r0"]["get"]["responses"]["200"] = content(health());
    assert_same(&from, &to);
}

/// References that are not exactly the name of a schema, and other mentions,
/// keep the schema that they name.
#[test]
fn a_mentioned_schema_is_not_dropped() {
    let mentions = [
        json!({"$ref": "#/components/schemas/Health/properties/status"}),
        json!({"$ref": "#/components/schemas/Health", "minProperties": 1}),
        json!({"$ref": "#/components/schemas/%48ealth"}),
        json!({"contains": reference("Health")}),
        json!({"$ref": "#health"}),
        json!({"$dynamicRef": "#/components/schemas/Health"}),
        json!({"$dynamicRef": "#health"}),
        json!({"oneOf": [reference("Health")], "discriminator": {"propertyName": "kind"}}),
        json!({"discriminator": {"propertyName": "kind"}}),
        json!({"contains": {"discriminator": {"propertyName": "kind"}}}),
        json!({"$ref": "https://example.com/health"}),
        json!({"$ref": "schemas.yaml#/Health"}),
    ];
    for mention in mentions {
        let from = contract(
            &[reference("Health"), mention.clone()],
            json!({"Health": health()}),
        );
        assert_differs(&from, &contract(&[health(), mention], json!({})));
    }
    // Hidden below the depth limit of the fingerprint.
    let deep = (0..40).fold(reference("Health"), |inner, _| json!({"items": inner}));
    let from = contract(
        &[reference("Health"), deep.clone()],
        json!({"Health": health()}),
    );
    assert_differs(&from, &contract(&[health(), deep], json!({})));
}

#[test]
fn escaped_names_are_the_names_they_spell() {
    let schemas = json!({"a/b~c": health()});
    let from = contract(&[reference("a~1b~0c")], schemas.clone());
    assert_same(&from, &contract(&[health()], json!({})));
    assert_same(&from, &contract(&[reference("a~1b~0c")][..], schemas));
}

fn write_side(dir: &Path, spec: &Value) {
    fs::create_dir_all(dir).expect("side");
    fs::write(dir.join("openapi.yaml"), spec.to_string()).expect("spec");
    let value = serde_yaml_ng::to_value(spec).expect("value");
    let elements: serde_json::Map<_, _> = nasca::standalone::contract_evidence(&value, |_| None)
        .required
        .into_iter()
        .map(|pointer| {
            let citation = json!({"file": "a.rs", "start_line": 1, "end_line": 1});
            (pointer, json!({"evidence": "cited", "citation": citation}))
        })
        .collect();
    let evidence = json!({
        "$schema": nasca::io::openapi_emit::EVIDENCE_SCHEMA_URL,
        "format_version": "1.0",
        "openapi": "3.1.0",
        "elements": elements
    });
    fs::write(dir.join("evidence.json"), evidence.to_string()).expect("evidence");
}

/// Runs the port gate, for the operations of `from` alone if `scope` is set.
fn gate(from: &Value, to: &Value, scope: Option<&str>) -> (Option<i32>, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    write_side(&a, from);
    write_side(&b, to);
    let mut command = Command::new(env!("CARGO_BIN_EXE_nasca"));
    command
        .current_dir(dir.path())
        .env("GIT_CEILING_DIRECTORIES", dir.path())
        .args([
            "changes",
            "--profile",
            "port",
            "--json",
            "--vimanam",
            "/nonexistent",
        ])
        .arg("--spec-a")
        .arg(a.join("openapi.yaml"))
        .arg("--spec-b")
        .arg(b.join("openapi.yaml"));
    if let Some(path) = scope {
        let spec = fs::read(a.join("openapi.yaml")).expect("spec");
        let manifest = json!({
            "brief_version": nasca::brief::BRIEF_VERSION,
            "fingerprint_version": nasca::fingerprint::FINGERPRINT_VERSION,
            "nasca_version": "0",
            "spec_sha256": nasca::io::sha256::sha256_hex(&spec),
            "commit": "",
            "operations": [{
                "method": "GET",
                "path": path,
                "slug": "r",
                "pointer": nasca::io::pointer::route_pointer("GET", path)
            }],
        });
        let briefs = dir.path().join("briefs");
        fs::create_dir_all(&briefs).expect("briefs");
        fs::write(briefs.join("manifest.json"), manifest.to_string()).expect("manifest");
        command.arg("--briefs").arg(briefs);
    }
    let output = command.output().expect("nasca");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.code(), text)
}

#[test]
fn the_port_gate_passes_an_inline_port() {
    let from = contract(&[reference("Health")], json!({"Health": health()}));
    let (code, text) = gate(&from, &contract(&[health()], json!({})), None);
    assert_eq!(code, Some(0), "{text}");
    let mut other = health();
    other["properties"]["status"]["type"] = json!("integer");
    let (code, text) = gate(&from, &contract(&[other], json!({})), None);
    assert_eq!(code, Some(3), "{text}");
}

/// Scoping to a brief keeps every schema that a used one reaches. Otherwise the
/// port's missing `Pet` would be missing on both sides.
#[test]
fn a_brief_keeps_the_schemas_that_any_keyword_reaches() {
    for keyword in [
        "allOf",
        "oneOf",
        "anyOf",
        "prefixItems",
        "not",
        "additionalProperties",
        "patternProperties",
        "contains",
    ] {
        let pet = reference("Pet");
        let dog = match keyword {
            "not" | "contains" | "additionalProperties" => json!({keyword: pet}),
            "patternProperties" => json!({keyword: {"^a": pet}}),
            _ => json!({keyword: [pet]}),
        };
        let from = contract(
            &[reference("Dog"), reference("Other")],
            json!({"Dog": dog, "Pet": health(), "Other": {"type": "string"}}),
        );
        let (code, text) = gate(&from, &contract(&[dog], json!({})), Some("/r0"));
        assert_eq!(code, Some(3), "{keyword}: {text}");
    }
}

/// An operation outside the brief can go on using the schema.
#[test]
fn a_brief_ignores_what_other_operations_use() {
    let mut from = contract(
        &[reference("Health"), json!({"type": "string"})],
        json!({"Health": health()}),
    );
    let callback = json!({"content": {"application/json": {"schema": reference("Health")}}});
    from["paths"]["/r1"]["get"]["callbacks"] =
        json!({"done": {"{$url}": {"post": {"requestBody": callback}}}});
    let to = contract(&[health()], json!({}));
    let (code, text) = gate(&from, &to, Some("/r0"));
    assert_eq!(code, Some(0), "{text}");
}
