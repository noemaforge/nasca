use super::*;
use std::collections::BTreeMap;

#[test]
fn security_schemes_are_lifted_and_referenced() {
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
            citation: citation("sim/src/domain.rs", 1, 1, "pub id: String,"),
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
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 10, 10, "StatusCode::OK"),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /secure".to_owned(),
        method: Method::Get,
        operation_id: None,
        path: "/secure".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("sim/src/server.rs", 1, 1, ".route(\"/secure\", get(h))"),
        handler_citation: citation("sim/src/server.rs", 2, 2, "async fn h()"),
        summary: None,
        description: None,
        security: Some(SecurityDraft {
            scheme: "api_key".to_owned(),
            name: "X-API-Key".to_owned(),
            header_name: None,
            citation: citation("sim/src/server.rs", 3, 3, "require_api_key"),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    };
    let extra = vec![
        SecurityScheme::new(
            "basicAuth",
            "basic",
            citation("sim/src/server.rs", 4, 4, "middleware"),
        ),
        SecurityScheme::new(
            "oauth",
            "oauth2",
            citation("sim/src/server.rs", 5, 5, "middleware"),
        ),
        SecurityScheme::new(
            "oidc",
            "openIdConnect",
            citation("sim/src/server.rs", 6, 6, "middleware"),
        ),
    ];
    let routes = [route];
    let input = EmitInput::new(&[], &routes, &[]).with_security_schemes(&extra);
    let output = emit(&input).expect("emit security spec");
    assert!(
        output
            .yaml
            .contains("      security:\n        - X-API-Key: []\n")
    );
    assert!(output.yaml.contains(
        "  securitySchemes:\n    X-API-Key:\n      type: \"apiKey\"\n      in: \"header\"\n      name: \"X-API-Key\"\n"
    ));
    assert!(
        output
            .yaml
            .contains("    basicAuth:\n      type: \"http\"\n      scheme: \"basic\"\n")
    );
    assert!(
        output
            .yaml
            .contains("    oauth:\n      type: \"oauth2\"\n      flows: {}\n")
    );
    assert!(
        output
            .yaml
            .contains("    oidc:\n      type: \"openIdConnect\"\n      openIdConnectUrl: \"\"\n")
    );
    let elements = evidence_map(&output.evidence_json);
    assert!(elements.contains_key("/components/securitySchemes/X-API-Key"));
    assert!(elements.contains_key("/paths/GET ~1secure/security"));
}
#[test]
fn conflicting_security_schemes_are_rejected() {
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
    let mut route = typed_route();
    route.security = Some(SecurityDraft {
        scheme: "bearer".to_owned(),
        name: "shared".to_owned(),
        header_name: None,
        citation: citation("sim/src/server.rs", 3, 3, "require_auth"),
        location: None,
        cookie_name: None,
    });
    route.responses = responses;
    route.path = "/conflict".to_owned();
    route.task_id = "route:POST /conflict".to_owned();
    route.request_body = None;
    let extra = vec![SecurityScheme::new(
        "shared",
        "api_key",
        citation("sim/src/server.rs", 4, 4, "require_auth"),
    )];
    let routes = [route];
    let input = EmitInput::new(&[], &routes, &[]).with_security_schemes(&extra);
    assert_eq!(
        emit(&input),
        Err(EmitError::ConflictingSecurityScheme {
            name: "shared".to_owned()
        })
    );
}
#[test]
fn dangling_refs_are_rejected() {
    let mut route = typed_route();
    let request_body = route.request_body.as_mut().expect("request body");
    request_body.schema_ref = Some("MissingSchema".to_owned());
    let routes = [route];
    let input = EmitInput::new(&[], &routes, &[]);
    assert_eq!(
        emit(&input),
        Err(EmitError::DanglingRef {
            pointer: "/paths/POST ~1api~1runs/requestBody".to_owned(),
            target: "MissingSchema".to_owned(),
        })
    );

    let mut route = inline_route();
    let response = route.responses.get_mut("200").expect("200 response");
    // A body is either a `$ref` or inline properties, never both (L2);
    // clear the inline fields so this exercises the dangling `$ref` check.
    response.properties.clear();
    response.schema_ref = Some("Gone".to_owned());
    let routes = [route];
    let input = EmitInput::new(&[], &routes, &[]);
    assert_eq!(
        emit(&input),
        Err(EmitError::DanglingRef {
            pointer: "/paths/GET ~1api~1runs~1{id}/responses/200".to_owned(),
            target: "Gone".to_owned(),
        })
    );
}
#[test]
fn inline_evidence_matches_sidecar_and_clean_mode_has_no_extensions() {
    let schemas = vec![schema_fragment(), request_schema_fragment()];
    let routes = vec![typed_route(), inline_route()];
    let evidence = vec![PointerEvidence::new(
        "/paths/POST ~1api~1runs",
        Evidence::Observed(2),
    )];
    let clean = emit(&fixture_input(&schemas, &routes, &evidence)).expect("clean emit");
    let inline = emit(&fixture_input(&schemas, &routes, &evidence).with_inline_evidence(true))
        .expect("inline emit");

    assert!(!clean.yaml.contains("x-evidence"));
    assert_eq!(clean.evidence_json, inline.evidence_json);

    // Every emitted element object carries x-evidence; scalar children are
    // folded into the parent's x-evidence.children map.
    assert!(inline.yaml.contains(
        "    RunSummary:\n      type: \"object\"\n      description: \"Summary metadata for a simulation run.\"\n      required:\n        - \"id\"\n        - \"seed\"\n      properties:\n        id:\n          type: \"string\"\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 121\n              end_line: 121\n        seed:\n          type: \"integer\"\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 122\n              end_line: 122\n        tags:\n          type: \"array\"\n          items:\n            type: \"string\"\n            x-evidence:\n              evidence: \"static\"\n              citation:\n                file: \"sim/src/domain.rs\"\n                start_line: 123\n                end_line: 123\n          x-evidence:\n            evidence: \"static\"\n            citation:\n              file: \"sim/src/domain.rs\"\n              start_line: 123\n              end_line: 123\n      x-evidence:\n        evidence: \"static\"\n        citation:\n          file: \"sim/src/domain.rs\"\n          start_line: 120\n          end_line: 123\n        children:\n          description:\n            evidence: \"inferred\"\n"
    ));
    assert!(inline.yaml.contains(
        "      x-evidence:\n        evidence: \"observed:2\"\n        citation:\n          file: \"sim/src/server.rs\"\n          start_line: 334\n          end_line: 334\n        children:\n          summary:\n            evidence: \"inferred\"\n          description:\n            evidence: \"inferred\"\n          security:\n            evidence: \"cited\"\n            citation:\n              file: \"sim/src/server.rs\"\n              start_line: 485\n              end_line: 487\n"
    ));

    // Inline x-evidence records the same grades as the sidecar.
    let elements = evidence_map(&clean.evidence_json);
    for (pointer, entry) in &elements {
        let grade = entry["evidence"].as_str().expect("evidence string");
        assert!(
            inline.yaml.contains(&format!("evidence: \"{grade}\"")),
            "inline YAML missing grade for {pointer}: {grade}"
        );
    }
}
#[test]
fn evidence_covers_every_emitted_element_pointer() {
    let schemas = vec![schema_fragment(), request_schema_fragment()];
    let routes = vec![typed_route(), inline_route(), sse_route()];
    let output = emit(&fixture_input(&schemas, &routes, &[])).expect("emit spec");
    let elements = evidence_map(&output.evidence_json);
    let mut pointers: Vec<&str> = elements.keys().map(String::as_str).collect();
    pointers.sort_unstable();

    let expected = [
        "/components/schemas/CreateRunRequest",
        "/components/schemas/CreateRunRequest/properties/seed",
        "/components/schemas/RunSummary",
        "/components/schemas/RunSummary/description",
        "/components/schemas/RunSummary/properties/id",
        "/components/schemas/RunSummary/properties/seed",
        "/components/schemas/RunSummary/properties/tags",
        "/components/schemas/RunSummary/properties/tags/items",
        "/components/securitySchemes/operatorPasscode",
        "/paths/GET ~1api~1runs~1{id}",
        "/paths/GET ~1api~1runs~1{id}/parameters/0",
        "/paths/GET ~1api~1runs~1{id}/parameters/0/description",
        "/paths/GET ~1api~1runs~1{id}/responses/200",
        "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id",
        "/paths/GET ~1api~1runs~1{id}/responses/200/headers/X-Request-Id/description",
        "/paths/GET ~1api~1runs~1{id}/responses/200/properties/ok",
        "/paths/GET ~1api~1runs~1{id}~1replay~1stream",
        "/paths/GET ~1api~1runs~1{id}~1replay~1stream/parameters/0",
        "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200",
        "/paths/GET ~1api~1runs~1{id}~1replay~1stream/responses/200/description",
        "/paths/POST ~1api~1runs",
        "/paths/POST ~1api~1runs/description",
        "/paths/POST ~1api~1runs/requestBody",
        "/paths/POST ~1api~1runs/responses/201",
        "/paths/POST ~1api~1runs/responses/201/description",
        "/paths/POST ~1api~1runs/responses/401",
        "/paths/POST ~1api~1runs/security",
        "/paths/POST ~1api~1runs/summary",
    ];
    assert_eq!(pointers, expected);

    for entry in elements.values() {
        let grade = entry["evidence"].as_str().expect("evidence string");
        assert!(
            matches!(grade, "inferred" | "cited" | "static") || grade.starts_with("observed:"),
            "unexpected evidence spelling {grade:?}"
        );
        if let Some(citation) = entry.get("citation") {
            assert!(citation["file"].is_string());
            assert!(citation["start_line"].is_u64());
            assert!(citation["end_line"].is_u64());
            assert!(citation.get("snippet").is_none());
        }
    }
}
#[test]
fn output_is_deterministic_and_input_order_independent() {
    let schemas = vec![schema_fragment(), request_schema_fragment()];
    let routes = vec![typed_route(), inline_route(), sse_route()];
    let evidence = vec![
        PointerEvidence::new("/components/schemas/RunSummary", Evidence::Static),
        PointerEvidence::new("/paths/POST ~1api~1runs", Evidence::Observed(3)),
    ];
    let baseline = emit(&fixture_input(&schemas, &routes, &evidence)).expect("emit");
    let repeated = emit(&fixture_input(&schemas, &routes, &evidence)).expect("emit again");
    assert_eq!(baseline, repeated);

    let mut schemas_rev = schemas.clone();
    schemas_rev.reverse();
    let mut routes_rev = routes.clone();
    routes_rev.reverse();
    let mut evidence_rev = evidence.clone();
    evidence_rev.reverse();
    let shuffled =
        emit(&fixture_input(&schemas_rev, &routes_rev, &evidence_rev)).expect("emit shuffled");
    assert_eq!(baseline, shuffled);

    assert!(baseline.yaml.ends_with('\n'));
    assert!(baseline.evidence_json.ends_with('\n'));
    assert!(!baseline.yaml.contains('\t'));
}
#[test]
fn duplicate_evidence_entries_merge_deterministically() {
    let schemas = vec![schema_fragment()];
    let evidence = vec![
        PointerEvidence::new("/components/schemas/RunSummary", Evidence::Observed(2)),
        PointerEvidence::new("/components/schemas/RunSummary", Evidence::Observed(5)),
        PointerEvidence::new("/components/schemas/RunSummary", Evidence::Cited)
            .with_citation(citation("a.rs", 1, 1, "snippet")),
    ];
    let output = emit(&EmitInput::new(&schemas, &[], &evidence)).expect("emit");
    let elements = evidence_map(&output.evidence_json);
    let entry = &elements["/components/schemas/RunSummary"];
    assert_eq!(entry["evidence"], "observed:5");
    assert_eq!(entry["citation"]["file"], "a.rs");
}
#[test]
fn inadmissible_evidence_is_rejected() {
    let schemas = vec![schema_fragment()];
    let evidence = vec![PointerEvidence::new(
        "/components/schemas/RunSummary",
        Evidence::Observed(0),
    )];
    assert_eq!(
        emit(&EmitInput::new(&schemas, &[], &evidence)),
        Err(EmitError::InadmissibleEvidence {
            pointer: "/components/schemas/RunSummary".to_owned(),
            evidence: Evidence::Observed(0),
        })
    );

    let evidence = vec![PointerEvidence::new(
        "/components/schemas/RunSummary/properties/id",
        Evidence::Inferred,
    )];
    assert_eq!(
        emit(&EmitInput::new(&schemas, &[], &evidence)),
        Err(EmitError::InadmissibleEvidence {
            pointer: "/components/schemas/RunSummary/properties/id".to_owned(),
            evidence: Evidence::Inferred,
        })
    );
}
#[test]
fn captured_values_are_read_back_as_they_were() {
    let mut texts: Vec<String> = [
        "", "~", "null", "yes", "1e3", "- a", "a: b # c", "{", "&a", "*a", "<<",
    ]
    .map(str::to_owned)
    .to_vec();
    texts.extend(
        (0..=0x2_ffff)
            .filter_map(char::from_u32)
            .collect::<Vec<_>>()
            .chunks(97)
            .map(|chars| chars.iter().collect::<String>()),
    );
    let mut fields: serde_json::Map<String, serde_json::Value> = texts
        .iter()
        .map(|text| (text.clone(), serde_json::json!([text, {}, [], [[text]]])))
        .collect();
    fields.insert(
        "numbers".to_owned(),
        serde_json::json!([0, -1, 1.5, 1e300, 1e-9, i64::MIN, u64::MAX, true, null]),
    );
    let value = serde_json::Value::Object(fields);
    let yaml = render_yaml(&Yaml::Map(vec![("value".to_owned(), json_yaml(&value))]));
    let read: serde_json::Value = serde_yaml_ng::from_str(&yaml).expect("yaml");
    assert_eq!(read["value"], value);
}
#[test]
fn inadmissible_evidence_entries_are_rejected_before_merging() {
    let schemas = vec![schema_fragment()];
    let pointer = "/components/schemas/RunSummary/properties/id";

    // An inadmissible `Inferred` for a structural pointer is rejected even
    // when an admissible `Cited` duplicate for the same pointer exists
    // (filter-first, mirroring `core::merge::assemble_spec`).
    for entries in [
        vec![
            PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                "sim/src/domain.rs",
                121,
                121,
                "pub id: String,",
            )),
            PointerEvidence::new(pointer, Evidence::Inferred),
        ],
        vec![
            PointerEvidence::new(pointer, Evidence::Inferred),
            PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                "sim/src/domain.rs",
                121,
                121,
                "pub id: String,",
            )),
        ],
    ] {
        assert_eq!(
            emit(&EmitInput::new(&schemas, &[], &entries)),
            Err(EmitError::InadmissibleEvidence {
                pointer: pointer.to_owned(),
                evidence: Evidence::Inferred,
            })
        );
    }

    // `Observed(0)` is rejected individually rather than being absorbed by
    // (or poisoning) a valid `Cited` duplicate for the same pointer.
    for entries in [
        vec![
            PointerEvidence::new(pointer, Evidence::Observed(0)),
            PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                "sim/src/domain.rs",
                121,
                121,
                "pub id: String,",
            )),
        ],
        vec![
            PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
                "sim/src/domain.rs",
                121,
                121,
                "pub id: String,",
            )),
            PointerEvidence::new(pointer, Evidence::Observed(0)),
        ],
    ] {
        assert_eq!(
            emit(&EmitInput::new(&schemas, &[], &entries)),
            Err(EmitError::InadmissibleEvidence {
                pointer: pointer.to_owned(),
                evidence: Evidence::Observed(0),
            })
        );
    }

    // Admissible duplicates still merge as before.
    let entries = [
        PointerEvidence::new(pointer, Evidence::Cited).with_citation(citation(
            "sim/src/domain.rs",
            121,
            121,
            "pub id: String,",
        )),
        PointerEvidence::new(pointer, Evidence::Observed(2)),
    ];
    let output = emit(&EmitInput::new(&schemas, &[], &entries)).expect("emit");
    let elements = evidence_map(&output.evidence_json);
    assert_eq!(elements[pointer]["evidence"], "observed:2");
}
#[test]
fn pointer_evidence_from_verified_element_converts() {
    let element = VerifiedElement {
        task_id: "route:GET /health".to_owned(),
        element_kind: ElementKind::Operation,
        pointer: "/paths/GET ~1health".to_owned(),
        citation: Some(citation("sim/src/server.rs", 1, 1, "route")),
        evidence: Evidence::Cited,
        check: crate::io::citation_reader::CitationCheck {
            facts: crate::core::citation::CitationFacts::default(),
            failure: None,
        },
    };
    let converted = PointerEvidence::from(&element);
    assert_eq!(converted.pointer, "/paths/GET ~1health");
    assert_eq!(converted.evidence, Evidence::Cited);
    assert_eq!(converted.citation, element.citation);
}
