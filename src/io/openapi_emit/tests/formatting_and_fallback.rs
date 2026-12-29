use super::*;
use std::collections::BTreeMap;

#[test]
fn special_characters_are_quoted_and_pointers_escaped() {
    let mut properties = BTreeMap::new();
    properties.insert(
        "weird/name~x".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("weird file.rs", 1, 1, "field"),
            description: Some("line1\nline2: \"quoted\" \\ backslash".to_owned()),
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Weird/Name".to_owned(),
        name: "Weird/Name".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("weird file.rs", 1, 2, "struct Weird"),
        description: Some("Multi\nline: \"quoted\"".to_owned()),
        properties,
    };
    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Weird: #1".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("weird file.rs", 3, 3, "header"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/vnd.test+json".to_owned()),
            schema_ref: Some("Weird/Name".to_owned()),
            properties: BTreeMap::new(),
            headers,
            citation: citation("weird file.rs", 4, 4, "200"),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /api/weird/{a}:{b}".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/api/weird/{a}:{b}".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("weird file.rs", 5, 5, "route"),
        handler_citation: citation("weird file.rs", 6, 6, "handler"),
        summary: Some("Summary: with \"quotes\"".to_owned()),
        description: Some("Line one\nLine two".to_owned()),
        security: None,
        security_alternatives: Vec::new(),
        parameters: vec![
            ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "a".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation("weird file.rs", 7, 7, "Path(a)"),
                description: None,
            },
            ParameterDraft {
                constraints: crate::core::fragment::Constraints::default(),
                name: "b".to_owned(),
                location: ParameterLocation::Path,
                required: true,
                schema_type: SchemaType::String,
                format: None,
                pattern: None,
                citation: citation("weird file.rs", 8, 8, "Path(b)"),
                description: None,
            },
        ],
        request_body: None,
        responses,
    };

    let output = emit(&EmitInput::new(&[schema], &[route], &[])).expect("emit weird spec");
    // Schema/property keys with special characters are quoted and escaped.
    assert!(output.yaml.contains("    \"Weird/Name\":\n"));
    assert!(output.yaml.contains("        \"weird/name~x\":\n"));
    // $ref escapes the JSON Pointer token.
    assert!(
        output
            .yaml
            .contains("$ref: \"#/components/schemas/Weird~1Name\"\n")
    );
    // Path keys with braces/colons are quoted; YAML special characters in
    // descriptions are escaped.
    assert!(output.yaml.contains("  \"/api/weird/{a}:{b}\":\n"));
    assert!(
        output
            .yaml
            .contains("      summary: \"Summary: with \\\"quotes\\\"\"\n")
    );
    assert!(
        output
            .yaml
            .contains("      description: \"Line one\\nLine two\"\n")
    );
    assert!(
        output
            .yaml
            .contains("      description: \"Multi\\nline: \\\"quoted\\\"\"\n")
    );
    assert!(
        output
            .yaml
            .contains("          description: \"line1\\nline2: \\\"quoted\\\" \\\\ backslash\"\n")
    );
    assert!(output.yaml.contains("            \"X-Weird: #1\":\n"));
    assert!(
        output
            .yaml
            .contains("            \"application/vnd.test+json\":\n")
    );
    // Evidence pointers use canonical RFC 6901 escaping.
    let elements = evidence_map(&output.evidence_json);
    assert!(elements.contains_key("/components/schemas/Weird~1Name"));
    assert!(elements.contains_key("/components/schemas/Weird~1Name/properties/weird~1name~0x"));
    assert!(elements.contains_key("/paths/GET ~1api~1weird~1{a}:{b}"));
    assert!(
        elements.contains_key("/paths/GET ~1api~1weird~1{a}:{b}/responses/200/headers/X-Weird: #1")
    );
}
#[test]
fn unused_schemas_and_empty_paths_are_emitted() {
    let schemas = vec![schema_fragment()];
    let output = emit(&EmitInput::new(&schemas, &[], &[])).expect("emit schemas only");
    assert!(output.yaml.contains("paths: {}\n"));
    assert!(output.yaml.contains("components:\n  schemas:\n"));
    assert!(!output.yaml.contains("securitySchemes"));
    assert!(output.yaml.contains("    RunSummary:\n"));

    let empty = emit(&EmitInput::default()).expect("emit empty spec");
    assert_eq!(
        empty.yaml,
        "openapi: \"3.1.0\"\ninfo:\n  title: \"Nasca API\"\n  version: \"0.1.0\"\npaths: {}\n"
    );
    let elements = evidence_map(&empty.evidence_json);
    assert!(elements.is_empty());
}
#[test]
fn methods_are_emitted_in_contract_order() {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
            description: None,
            sse: None,
        },
    );
    let methods = [
        Method::Options,
        Method::Delete,
        Method::Post,
        Method::Get,
        Method::Head,
        Method::Patch,
        Method::Put,
    ];
    let routes: Vec<RouteFragment> = methods
        .into_iter()
        .map(|method| RouteFragment {
            task_id: format!("route:{} /items", method.as_str()),
            method,
            operation_id: None,
            path: "/items".to_owned(),
            transport: Transport::Http,
            operation_citation: citation("sim/src/server.rs", 1, 1, "route"),
            handler_citation: citation("sim/src/server.rs", 2, 2, "handler"),
            summary: None,
            description: None,
            security: None,
            security_alternatives: Vec::new(),
            parameters: Vec::new(),
            request_body: None,
            responses: responses.clone(),
        })
        .collect();
    let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit methods");
    let positions: Vec<usize> = [
        "    get:\n",
        "    post:\n",
        "    put:\n",
        "    patch:\n",
        "    delete:\n",
        "    head:\n",
        "    options:\n",
    ]
    .iter()
    .map(|needle| output.yaml.find(needle).expect("method present"))
    .collect();
    let mut sorted = positions.clone();
    sorted.sort_unstable();
    assert_eq!(positions, sorted);
}
#[test]
fn quote_string_escapes_yaml_forbidden_control_characters() {
    // Ordinary strings stay byte-identical to JSON escaping.
    for plain in [
        "",
        "plain",
        "line1\nline2",
        "tab\there",
        "quote\"slash\\",
        "café ☃",
    ] {
        assert_eq!(
            quote_string(plain),
            serde_json::to_string(plain).expect("json escaping")
        );
    }
    // C0 controls (other than the short escapes) are \u00XX.
    assert_eq!(quote_string("\u{0}\u{1f}"), "\"\\u0000\\u001f\"");
    // DEL and C1 controls are YAML-forbidden raw; escape them too.
    assert_eq!(quote_string("del\u{7f}"), "\"del\\u007f\"");
    assert_eq!(
        quote_string("\u{80}\u{81}\u{85}\u{9f}"),
        "\"\\u0080\\u0081\\u0085\\u009f\""
    );
    // Characters above C1 stay verbatim UTF-8.
    assert_eq!(quote_string("\u{00a0}"), "\"\u{00a0}\"");
}
#[test]
fn del_and_c1_control_characters_are_escaped_in_yaml_strings() {
    let mut properties = BTreeMap::new();
    properties.insert(
        "field".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("src/weird.rs", 1, 1, "field"),
            description: Some("prop\u{7f}\u{80}\u{9f}desc".to_owned()),
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Weird".to_owned(),
        name: "Weird".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("src/weird\u{7f}.rs", 1, 2, "struct Weird"),
        description: Some("del\u{7f}c1\u{80}\u{85}\u{9f}end".to_owned()),
        properties,
    };
    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Ctl\u{7f}\u{80}\u{9f}".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("src/weird.rs", 3, 3, "header"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers,
            citation: citation("src/weird.rs", 4, 4, "200"),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /ctl".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/ctl".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("src/weird.rs", 5, 5, "route"),
        handler_citation: citation("src/weird.rs", 6, 6, "handler"),
        summary: Some("sum\u{7f}\u{80}\u{9f}mary".to_owned()),
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    };
    // Inline evidence also renders the citation `file` name in YAML.
    let output = emit(&EmitInput::new(&[schema], &[route], &[]).with_inline_evidence(true))
        .expect("emit control-character spec");

    // No raw DEL/C1 byte survives anywhere in the YAML; each is escaped.
    assert!(
        !output
            .yaml
            .bytes()
            .any(|byte| byte == 0x7f || (0x80..=0x9f).contains(&byte)),
        "raw control byte in YAML:\n{}",
        output.yaml
    );
    assert!(
        output
            .yaml
            .contains(r#"description: "del\u007fc1\u0080\u0085\u009fend""#)
    );
    assert!(
        output
            .yaml
            .contains(r#"description: "prop\u007f\u0080\u009fdesc""#)
    );
    assert!(
        output
            .yaml
            .contains(r#"summary: "sum\u007f\u0080\u009fmary""#)
    );
    assert!(output.yaml.contains(r#""X-Ctl\u007f\u0080\u009f":"#));
    assert!(output.yaml.contains(r#"file: "src/weird\u007f.rs""#));
}
#[test]
fn static_fallback_route_emits_top_level_x_static_fallback() {
    // The rust-axum adapter still reports the fallback as `GET /*` with
    // transport `static_fallback` so it can be claimed and drafted, but
    // assembly emits it as the top-level `x-static-fallback` extension
    // object, never under `paths["/*"]`. Its evidence pointer is
    // `/x-static-fallback` with operation children beneath it.
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("text/html".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /*".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/*".to_owned(),
        transport: Transport::StaticFallback,
        operation_citation: citation("sim/src/server.rs", 1, 1, ".fallback(static_fallback)"),
        handler_citation: citation("sim/src/server.rs", 2, 2, "async fn static_fallback()"),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    };
    let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit fallback");
    assert!(
        !output.yaml.contains("  \"/*\":\n"),
        "fallback must not be emitted under paths: {}",
        output.yaml
    );
    assert!(output.yaml.contains("paths: {}\n"), "{}", output.yaml);
    assert!(
        output
            .yaml
            .contains("x-static-fallback:\n  method: \"GET\"\n  path: \"/*\"\n  transport: \"static_fallback\"\n"),
        "{}",
        output.yaml
    );
    assert!(
        output.yaml.contains("  responses:\n    \"200\":"),
        "{}",
        output.yaml
    );
    assert!(
        !output.yaml.contains("x-transport"),
        "fallback transport is carried by the transport field: {}",
        output.yaml
    );
    let elements = evidence_map(&output.evidence_json);
    assert!(elements.contains_key("/x-static-fallback"));
    assert!(elements.contains_key("/x-static-fallback/responses/200"));
    assert!(!elements.contains_key("/paths/GET ~1*"));
    assert_eq!(
        elements["/x-static-fallback"]["citation"]["start_line"],
        serde_json::json!(1)
    );
}
#[test]
fn static_fallback_route_emits_summary_and_security_under_x_static_fallback() {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("text/html".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /*".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/*".to_owned(),
        transport: Transport::StaticFallback,
        operation_citation: citation("sim/src/server.rs", 1, 1, ".fallback(static_fallback)"),
        handler_citation: citation("sim/src/server.rs", 2, 2, "async fn static_fallback()"),
        summary: Some("Static fallback page.".to_owned()),
        description: None,
        security: Some(crate::core::fragment::SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation("sim/src/server.rs", 3, 3, "require_auth"),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    };
    let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit fallback");
    assert!(
        output.yaml.contains("x-static-fallback:\n"),
        "{}",
        output.yaml
    );
    assert!(
        output
            .yaml
            .contains("  summary: \"Static fallback page.\"\n"),
        "{}",
        output.yaml
    );
    assert!(
        output
            .yaml
            .contains("  security:\n    - operatorPasscode: []\n"),
        "{}",
        output.yaml
    );
    let elements = evidence_map(&output.evidence_json);
    assert!(elements.contains_key("/x-static-fallback"));
    assert!(elements.contains_key("/x-static-fallback/summary"));
    assert!(elements.contains_key("/x-static-fallback/security"));
    assert!(elements["/x-static-fallback/summary"]["evidence"] == "inferred");
    assert!(elements["/x-static-fallback/security"]["evidence"] == "cited");
    assert!(!elements.contains_key("/paths/GET ~1*"));
}
#[test]
fn api_key_header_name_overrides_scheme_name_with_documented_fallback() {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
            description: None,
            sse: None,
        },
    );
    let make_route = |path: &str, name: &str, header_name: Option<&str>| RouteFragment {
        task_id: format!("route:GET {path}"),
        method: Method::Get,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation("sim/src/server.rs", 1, 1, "route"),
        handler_citation: citation("sim/src/server.rs", 2, 2, "handler"),
        summary: None,
        description: None,
        security: Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: name.to_owned(),
            header_name: header_name.map(str::to_owned),
            citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: responses.clone(),
    };
    let routes = [
        // Explicit header_name wins over the scheme component name.
        make_route("/keyed", "operatorKey", Some("X-Operator-Key")),
        // Absent header_name falls back to the scheme component name.
        make_route("/fallback", "X-Fallback-Key", None),
    ];
    let output = emit(&EmitInput::new(&[], &routes, &[])).expect("emit api_key spec");
    assert!(
        output.yaml.contains(
            "    operatorKey:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-Operator-Key\"\n"
        ),
        "{}",
        output.yaml
    );
    assert!(
        output.yaml.contains(
            "    X-Fallback-Key:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-Fallback-Key\"\n"
        ),
        "{}",
        output.yaml
    );
    // The operation still references the scheme by component name.
    assert!(
        output
            .yaml
            .contains("      security:\n        - operatorKey: []\n")
    );
}
#[test]
fn required_request_body_emits_required_true() {
    let schemas = vec![schema_fragment(), request_schema_fragment()];
    let mut route = typed_route();
    route.request_body.as_mut().expect("body").required = true;
    let output = emit(&EmitInput::new(&schemas, &[route], &[])).expect("emit required body");
    assert!(
        output
            .yaml
            .contains("      requestBody:\n        required: true\n        content:\n"),
        "{}",
        output.yaml
    );
}
#[test]
fn property_schema_ref_with_format_is_rejected_by_emitter() {
    let mut schema = schema_fragment();
    schema.properties.insert(
        "child".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: Some("uuid".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            required: false,
            citation: citation("sim/src/domain.rs", 130, 130, "    pub child: Node,"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let error = emit(&EmitInput::new(&[schema], &[], &[])).expect_err("rejected sibling");
    assert!(matches!(
        error,
        EmitError::Fragment(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
            if pointer == "properties.child" && field == "format"
    ));
}
#[test]
fn property_schema_ref_with_description_is_rejected_by_emitter() {
    let mut schema = schema_fragment();
    schema.properties.insert(
        "child".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: Some("RunSummary".to_owned()),
            required: false,
            citation: citation("sim/src/domain.rs", 130, 130, "    pub child: Node,"),
            description: Some("would be dropped".to_owned()),
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let error = emit(&EmitInput::new(&[schema], &[], &[])).expect_err("rejected sibling");
    assert!(matches!(
        error,
        EmitError::Fragment(FragmentError::InvalidSchemaRefSibling { ref pointer, ref field })
            if pointer == "properties.child" && field == "description"
    ));
}
#[test]
fn body_with_schema_ref_and_inline_properties_is_rejected() {
    let mut route = typed_route();
    let body = route.request_body.as_mut().expect("body");
    body.properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/server.rs", 482, 482, "\"seed\": seed"),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    assert_eq!(
        emit(&EmitInput::new(&[], &[route], &[])),
        Err(EmitError::Fragment(FragmentError::ConflictingBodySchema {
            pointer: "request_body".to_owned(),
        }))
    );
}
#[test]
fn conflicting_api_key_header_names_are_rejected_regardless_of_order() {
    let make_route = |path: &str, header_name: &str| {
        let mut route = typed_route();
        route.task_id = format!("route:GET {path}");
        route.method = Method::Get;
        route.path = path.to_owned();
        route.security = Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "shared".to_owned(),
            header_name: Some(header_name.to_owned()),
            citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            location: None,
            cookie_name: None,
        });
        for response in route.responses.values_mut() {
            response.schema_ref = None;
        }
        route
    };
    let a = make_route("/a", "X-One");
    let b = make_route("/b", "X-Two");
    for routes in [vec![a.clone(), b.clone()], vec![b, a]] {
        let err = emit(&EmitInput::new(&[], &routes, &[])).expect_err("conflict");
        assert!(
            matches!(err, EmitError::ConflictingSecurityScheme { ref name } if name == "shared"),
            "{err:?}"
        );
    }
}
#[test]
fn blank_api_key_header_name_is_rejected() {
    let scheme = SecurityScheme::new(
        "shared",
        "api_key",
        citation("sim/src/server.rs", 3, 3, "require_api_key"),
    )
    .with_header_name("  ");
    let err = emit(&EmitInput::new(&[], &[], &[]).with_security_schemes(&[scheme]))
        .expect_err("blank header");
    assert!(matches!(err, EmitError::InvalidHeaderName { ref name } if name == "shared"));
}
#[test]
fn status_reason_phrase_covers_exact_codes_ranges_classes_and_default() {
    let cases = [
        ("200", "OK"),
        ("2XX", "Successful"),
        ("default", "Default response"),
        ("599", "Server Error"),
        ("100", "Informational"),
        ("zzz", "Response"),
    ];
    for (status, expected) in cases {
        assert_eq!(status_reason_phrase(status), expected, "status {status}");
    }
}
#[test]
fn quote_string_escapes_noncharacters_and_line_separators() {
    let quoted = quote_string("a\u{2028}b\u{2029}c\u{fffe}d\u{ffff}e");
    assert_eq!(quoted, "\"a\\u2028b\\u2029c\\ufffed\\uffffe\"");
    assert!(!quoted.contains('\u{2028}'));
    assert!(!quoted.contains('\u{fffe}'));
}
#[test]
fn emits_servers_block_and_rejects_invalid_server_urls() {
    let output = emit(
        &EmitInput::new(&[], &[], &[])
            .with_servers(["https://api.example.com/v1", "http://localhost:8080"]),
    )
    .expect("emit servers");
    assert!(
        output.yaml.contains(
            "servers:\n  - url: \"https://api.example.com/v1\"\n  - url: \"http://localhost:8080\"\n"
        ),
        "{}",
        output.yaml
    );
    let without = emit(&EmitInput::new(&[], &[], &[])).expect("emit without servers");
    assert!(!without.yaml.contains("servers:"), "{}", without.yaml);

    for invalid in [
        "api.example.com",
        "/relative/path",
        "ftp://example.com",
        "http:example.com",
        "http://",
        "http:///",
        "http:///example.com",
        "https:///path",
        "http://\\example.com",
        "",
        "   ",
        " https://api.example.com",
        "https://api.example.com ",
        "https://api.example.com\t/v1",
        "https://api.example.com\n",
        "https://api.example.com/v1\r",
        "https://api.example.com/\u{0000}v1",
        "https://api.example.com/\u{0007}v1",
    ] {
        let err = emit(&EmitInput::new(&[], &[], &[]).with_servers([invalid]))
            .expect_err("invalid server URL must fail");
        assert!(
            matches!(err, EmitError::InvalidServerUrl { ref url, .. } if url == invalid),
            "{invalid:?}: {err:?}"
        );
    }
    assert!(validate_server_url("https://api.example.com/v1").is_ok());
    assert!(validate_server_url("http://localhost:8080").is_ok());
    assert!(validate_server_url("HTTPS://API.EXAMPLE.COM/V1").is_ok());
}
#[test]
fn parameter_pattern_is_emitted_into_the_parameter_schema() {
    let mut route = inline_route();
    route.parameters[0].pattern = Some(r"\d+".to_owned());
    let output = emit(&EmitInput::new(&[], &[route], &[])).expect("emit");
    assert!(
        output.yaml.contains("pattern: \"\\\\d+\"\n"),
        "{}",
        output.yaml
    );
}
#[test]
fn emitter_rejects_unnormalized_and_unexpressible_paths() {
    let mut unnormalized = typed_route();
    unnormalized.path = "/api/runs/:id".to_owned();
    unnormalized.task_id = "route:POST /api/runs/:id".to_owned();
    let err = emit(&EmitInput::new(&[], &[unnormalized], &[]))
        .expect_err("colon placeholder must be normalized first");
    assert!(
        matches!(err, EmitError::UnnormalizedPath { ref path, ref normalized, .. }
            if path == "/api/runs/:id" && normalized == "/api/runs/{id}"),
        "{err:?}"
    );

    let mut wildcard = typed_route();
    wildcard.path = "/files/*rest".to_owned();
    wildcard.task_id = "route:POST /files/*rest".to_owned();
    let err = emit(&EmitInput::new(&[], &[wildcard], &[])).expect_err("wildcard cannot be emitted");
    assert!(
        matches!(err, EmitError::UnsupportedPathTemplate { .. }),
        "{err:?}"
    );
}
#[test]
fn emitter_rejects_path_parameter_mismatches() {
    let mut missing = inline_route();
    missing.path = "/api/runs/{id}/{other}".to_owned();
    missing.task_id = "route:GET /api/runs/{id}/{other}".to_owned();
    let err = emit(&EmitInput::new(&[], &[missing], &[])).expect_err("missing other");
    match err {
        EmitError::PathParameterMismatch {
            missing,
            undeclared,
            duplicate,
            ..
        } => {
            assert_eq!(missing, ["other"]);
            assert!(undeclared.is_empty());
            assert!(duplicate.is_empty());
        }
        other => panic!("expected PathParameterMismatch, got {other:?}"),
    }

    let mut undeclared = typed_route();
    undeclared.parameters = vec![ParameterDraft {
        constraints: crate::core::fragment::Constraints::default(),
        name: "id".to_owned(),
        location: ParameterLocation::Path,
        required: true,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation("sim/src/server.rs", 521, 521, "Path(id): Path<String>"),
        description: None,
    }];
    let err = emit(&EmitInput::new(&[], &[undeclared], &[])).expect_err("undeclared id");
    match err {
        EmitError::PathParameterMismatch { undeclared, .. } => {
            assert_eq!(undeclared, ["id"]);
        }
        other => panic!("expected PathParameterMismatch, got {other:?}"),
    }

    let mut duplicate = inline_route();
    duplicate.parameters.push(duplicate.parameters[0].clone());
    let err = emit(&EmitInput::new(&[], &[duplicate], &[])).expect_err("duplicate id");
    match err {
        EmitError::PathParameterMismatch { duplicate, .. } => {
            assert_eq!(duplicate, ["id"]);
        }
        other => panic!("expected PathParameterMismatch, got {other:?}"),
    }
}
