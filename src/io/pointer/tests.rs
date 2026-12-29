use super::*;
use crate::core::fragment::SchemaType;
use crate::core::fragment::SourceKind;

fn citation(file: &str, line: u32) -> Citation {
    Citation {
        file: file.to_owned(),
        start_line: line,
        end_line: line,
        snippet: "snippet".to_owned(),
    }
}

#[test]
fn only_a_response_body_and_its_entries_have_a_body_status() {
    for (pointer, expected) in [
        ("/paths/GET ~1a/responses/200", Some(("200", 0))),
        ("/paths/GET ~1a/responses/200/items", Some(("200", 1))),
        (
            "/x-static-fallback/responses/default/items/items",
            Some(("default", 2)),
        ),
        ("/paths/GET ~1a/responses/200/items/properties/id", None),
        ("/paths/GET ~1a/responses/200/headers/items", None),
        ("/paths/GET ~1a/responses/200/properties/items", None),
        ("/paths/GET ~1a/requestBody/items", None),
        ("/components/schemas/responses/properties/items", None),
        (
            "/components/schemas/A/properties/responses/properties/items",
            None,
        ),
    ] {
        let expected = expected.map(|(status, depth): (&str, usize)| (status.to_owned(), depth));
        assert_eq!(response_body_status(pointer), expected, "{pointer}");
    }
}

#[test]
fn token_escaping_roundtrips_and_rejects_malformed() {
    assert_eq!(escape_token("a/b~c"), "a~1b~0c");
    assert_eq!(escape_token("plain"), "plain");
    assert_eq!(unescape_token("a~1b~0c").expect("unescape"), "a/b~c");
    assert_eq!(unescape_token("plain").expect("unescape"), "plain");
    assert_eq!(
        unescape_token("bad~2escape"),
        Err(PointerError::InvalidEscape {
            token: "bad~2escape".to_owned()
        })
    );
    assert_eq!(
        unescape_token("trailing~"),
        Err(PointerError::InvalidEscape {
            token: "trailing~".to_owned()
        })
    );
    for raw in ["", "a", "a/b", "~", "~1", "x/~0/y", "POST /api/runs/{id}"] {
        assert_eq!(
            unescape_token(&escape_token(raw)).expect("roundtrip"),
            raw,
            "token {raw:?}"
        );
    }
}

#[test]
fn canonical_pointer_spellings() {
    assert_eq!(
        schema_pointer("RunSummary"),
        "/components/schemas/RunSummary"
    );
    assert_eq!(
        schema_pointer("weird/name~x"),
        "/components/schemas/weird~1name~0x"
    );
    assert_eq!(
        route_pointer("POST", "/api/runs"),
        "/paths/POST ~1api~1runs"
    );
    assert_eq!(route_pointer("GET", "/"), "/paths/GET ~1");
    assert_eq!(
        append_token("/components/schemas/RunSummary", "properties"),
        "/components/schemas/RunSummary/properties"
    );
    assert_eq!(
        append_token("/components/schemas/RunSummary/properties", "a/b"),
        "/components/schemas/RunSummary/properties/a~1b"
    );
    assert_eq!(
        security_scheme_pointer("operator/Passcode~1"),
        "/components/securitySchemes/operator~1Passcode~01"
    );
    // Static fallback routes use the dedicated top-level extension
    // pointer rather than a `/*` path key.
    assert_eq!(static_fallback_pointer(), "/x-static-fallback");
    let fallback = RouteFragment {
        task_id: "route:GET /*".to_owned(),
        method: crate::core::discovery::Method::Get,
        operation_id: None,
        path: "/*".to_owned(),
        transport: Transport::StaticFallback,
        operation_citation: citation("src/server.rs", 1),
        handler_citation: citation("src/server.rs", 2),
        summary: None,
        description: None,
        security: None,
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses: std::collections::BTreeMap::new(),
    };
    assert_eq!(route_fragment_pointer(&fallback), "/x-static-fallback");
    assert!(is_static_fallback_route(&fallback));
    let normal = RouteFragment {
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        ..fallback.clone()
    };
    assert_eq!(route_fragment_pointer(&normal), "/paths/GET ~1api~1runs");
    // The generic route_pointer helper still accepts any method/path.
    assert_eq!(route_pointer("GET", "/*"), "/paths/GET ~1*");
}

#[test]
fn static_fallback_fragment_flattens_summary_security_and_responses_at_x_extension() {
    let mut responses = BTreeMap::new();
    responses.insert(
        "200".to_owned(),
        crate::core::fragment::ResponseDraft {
            items: None,
            content_type: Some("text/html".to_owned()),
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("src/server.rs", 10),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:GET /*".to_owned(),
        method: crate::core::discovery::Method::Get,
        operation_id: None,
        path: "/*".to_owned(),
        transport: Transport::StaticFallback,
        operation_citation: citation("src/server.rs", 1),
        handler_citation: citation("src/server.rs", 2),
        summary: Some("Static fallback.".to_owned()),
        description: None,
        security: Some(crate::core::fragment::SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation("src/server.rs", 3),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: Vec::new(),
        request_body: None,
        responses,
    };
    let elements = flatten_fragment(&crate::core::fragment::DraftFragment::Route(Box::new(
        route,
    )));
    let pointers: Vec<&str> = elements
        .iter()
        .map(|element| element.pointer.as_str())
        .collect();
    assert_eq!(
        pointers,
        [
            "/x-static-fallback",
            "/x-static-fallback/summary",
            "/x-static-fallback/responses/200",
            "/x-static-fallback/security",
        ]
    );
    assert!(
        elements
            .iter()
            .all(|element| !element.pointer.starts_with("/paths/")),
        "{pointers:?}"
    );
}

#[test]
fn pointer_id_is_stable_and_distinct_for_distinct_spellings() {
    let a = pointer_id("/components/schemas/RunSummary");
    assert_eq!(a, pointer_id("/components/schemas/RunSummary"));
    assert_ne!(a, pointer_id("/components/schemas/CreateRunRequest"));
    assert_ne!(
        pointer_id(&schema_pointer("RunSummary")),
        pointer_id(&route_pointer("POST", "/api/runs"))
    );
    // Raw and escaped spellings are different identities: callers must
    // use the canonical constructors.
    assert_ne!(
        pointer_id("/paths/POST /api/runs"),
        pointer_id("/paths/POST ~1api~1runs")
    );
}

#[test]
fn registry_interning_is_idempotent_bidirectional_and_detects_collisions() {
    let mut registry = PointerRegistry::new();
    assert!(registry.is_empty());

    let run = "/components/schemas/RunSummary".to_owned();
    let route = route_pointer("POST", "/api/runs");
    let run_id = registry.intern(&run).expect("intern schema");
    assert_eq!(run_id, pointer_id(&run));
    assert_eq!(registry.intern(&run).expect("re-intern"), run_id);
    let route_id = registry.intern(&route).expect("intern route");
    assert_ne!(run_id, route_id);

    assert_eq!(registry.len(), 2);
    assert!(!registry.is_empty());
    assert_eq!(registry.id_of(&run), Some(run_id));
    assert_eq!(registry.spelling(run_id), Some(run.as_str()));
    assert_eq!(registry.id_of(&route), Some(route_id));
    assert_eq!(registry.spelling(route_id), Some(route.as_str()));
    assert_eq!(registry.id_of("/components/schemas/Other"), None);
    assert_eq!(registry.spelling(0), None);

    // Force a hash collision: claim the identity of `other` for a
    // different spelling, then try to intern `other`.
    let other = "/components/schemas/Collision".to_owned();
    let other_id = pointer_id(&other);
    registry.by_pointer.insert("spoofed".to_owned(), other_id);
    registry.by_id.insert(other_id, "spoofed".to_owned());
    assert_eq!(
        registry.intern(&other),
        Err(PointerError::Collision {
            pointer: other,
            existing: "spoofed".to_owned(),
        })
    );
    // The colliding spelling was not recorded.
    assert_eq!(registry.id_of("/components/schemas/Collision"), None);
}

#[test]
fn flatten_schema_fragment_emits_canonical_pointers_in_order() {
    let mut nested_properties = BTreeMap::new();
    nested_properties.insert(
        "label".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/domain.rs", 131),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut properties = BTreeMap::new();
    properties.insert(
        "nested".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("sim/src/domain.rs", 130),
            description: Some("Nested metadata.".to_owned()),
            properties: nested_properties,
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
            citation: citation("sim/src/domain.rs", 132),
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
                citation: citation("sim/src/domain.rs", 133),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            })),
        },
    );
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:RunSummary".to_owned(),
        name: "RunSummary".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("sim/src/domain.rs", 120),
        description: Some("Summary metadata for a simulation run.".to_owned()),
        properties,
    };

    let elements = flatten_fragment(&DraftFragment::Schema(schema.clone()));
    let pointers: Vec<&str> = elements.iter().map(|e| e.pointer.as_str()).collect();
    assert_eq!(
        pointers,
        [
            "/components/schemas/RunSummary",
            "/components/schemas/RunSummary/description",
            "/components/schemas/RunSummary/properties/nested",
            "/components/schemas/RunSummary/properties/nested/description",
            "/components/schemas/RunSummary/properties/nested/properties/label",
            "/components/schemas/RunSummary/properties/tags",
            "/components/schemas/RunSummary/properties/tags/items",
        ]
    );

    // Declaration and properties carry their citations; descriptions are
    // inferred-only and uncited.
    assert_eq!(
        elements[0].citation,
        Some(citation("sim/src/domain.rs", 120))
    );
    assert_eq!(elements[0].kind, None);
    assert_eq!(elements[1].kind, Some(ElementKind::Description));
    assert_eq!(elements[1].citation, None);
    assert_eq!(
        elements[5].citation,
        Some(citation("sim/src/domain.rs", 132))
    );
    assert_eq!(
        elements[6].citation,
        Some(citation("sim/src/domain.rs", 133))
    );
    assert!(elements.iter().all(|e| e.ref_target.is_none()));

    // Every flattened pointer interns uniquely.
    let mut registry = PointerRegistry::new();
    let ids: Vec<u64> = elements
        .iter()
        .map(|element| registry.intern(&element.pointer).expect("intern"))
        .collect();
    assert_eq!(registry.len(), elements.len());
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());

    let by_pointer = flatten_schema_fragment_by_pointer(&schema);
    assert_eq!(by_pointer.len(), elements.len());
    assert!(by_pointer.contains_key("/components/schemas/RunSummary/properties/tags/items"));
}

#[test]
fn flatten_schema_fragment_omits_absent_descriptions_and_properties() {
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:Empty".to_owned(),
        name: "Empty".to_owned(),
        source_kind: SourceKind::DeterministicStatic,
        citation: citation("sim/src/domain.rs", 1),
        description: None,
        properties: BTreeMap::new(),
    };
    let elements = flatten_schema_fragment(&schema);
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].pointer, "/components/schemas/Empty");
}

#[test]
fn flatten_route_fragment_emits_canonical_pointers_kinds_and_refs() {
    use crate::core::discovery::{Method, Transport};
    use crate::core::fragment::{
        ParameterDraft, ParameterLocation, RequestBodyDraft, ResponseDraft, RouteFragment,
        SchemaType, SecurityDraft,
    };

    let mut response_properties = BTreeMap::new();
    response_properties.insert(
        "error".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/server.rs", 40),
            description: Some("Failure detail.".to_owned()),
            properties: BTreeMap::new(),
            items: None,
        },
    );
    response_properties.insert(
        "tags".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Array,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("sim/src/server.rs", 41),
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
                citation: citation("sim/src/server.rs", 42),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            })),
        },
    );
    let mut nested_header = BTreeMap::new();
    nested_header.insert(
        "value".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::String,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/server.rs", 43),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut headers = BTreeMap::new();
    headers.insert(
        "X-Rate-Limit".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Object,
            format: None,
            schema_ref: None,
            required: false,
            citation: citation("sim/src/server.rs", 44),
            description: Some("Rate limit metadata.".to_owned()),
            properties: nested_header,
            items: None,
        },
    );
    let mut request_properties = BTreeMap::new();
    request_properties.insert(
        "seed".to_owned(),
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type: SchemaType::Integer,
            format: None,
            schema_ref: None,
            required: true,
            citation: citation("sim/src/server.rs", 30),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        },
    );
    let mut responses = BTreeMap::new();
    responses.insert(
        "201".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: Some("RunSummary".to_owned()),
            properties: BTreeMap::new(),
            headers,
            citation: citation("sim/src/server.rs", 50),
            description: Some("Created.".to_owned()),
            sse: None,
        },
    );
    responses.insert(
        "400".to_owned(),
        ResponseDraft {
            items: None,
            content_type: Some("application/json".to_owned()),
            schema_ref: None,
            properties: response_properties,
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 39),
            description: None,
            sse: None,
        },
    );
    responses.insert(
        "default".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 60),
            description: None,
            sse: None,
        },
    );
    let route = RouteFragment {
        task_id: "route:POST /api/runs".to_owned(),
        method: Method::Post,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: citation("sim/src/server.rs", 10),
        handler_citation: citation("sim/src/server.rs", 20),
        summary: Some("Create a run.".to_owned()),
        description: Some("Creates a simulation run.".to_owned()),
        security: Some(SecurityDraft {
            scheme: "bearer".to_owned(),
            name: "operatorPasscode".to_owned(),
            header_name: None,
            citation: citation("sim/src/server.rs", 70),
            location: None,
            cookie_name: None,
        }),
        security_alternatives: Vec::new(),
        parameters: vec![ParameterDraft {
            constraints: crate::core::fragment::Constraints::default(),
            name: "limit".to_owned(),
            location: ParameterLocation::Query,
            required: false,
            schema_type: SchemaType::Integer,
            format: None,
            pattern: None,
            citation: citation("sim/src/server.rs", 25),
            description: Some("Page size.".to_owned()),
        }],
        request_body: Some(RequestBodyDraft {
            items: None,
            content_type: "application/json".to_owned(),
            required: false,
            schema_ref: None,
            properties: request_properties,
            citation: citation("sim/src/server.rs", 29),
            description: Some("Run parameters.".to_owned()),
        }),
        responses,
    };

    let base = "/paths/POST ~1api~1runs";
    let elements = flatten_fragment(&DraftFragment::Route(Box::new(route.clone())));
    let pointers: Vec<&str> = elements.iter().map(|e| e.pointer.as_str()).collect();
    assert_eq!(
        pointers,
        [
            base.to_owned(),
            format!("{base}/summary"),
            format!("{base}/description"),
            format!("{base}/parameters/0"),
            format!("{base}/parameters/0/description"),
            format!("{base}/requestBody"),
            format!("{base}/requestBody/description"),
            format!("{base}/requestBody/properties/seed"),
            format!("{base}/responses/201"),
            format!("{base}/responses/201/description"),
            format!("{base}/responses/201/headers/X-Rate-Limit"),
            format!("{base}/responses/201/headers/X-Rate-Limit/description"),
            format!("{base}/responses/201/headers/X-Rate-Limit/properties/value"),
            format!("{base}/responses/400"),
            format!("{base}/responses/400/properties/error"),
            format!("{base}/responses/400/properties/error/description"),
            format!("{base}/responses/400/properties/tags"),
            format!("{base}/responses/400/properties/tags/items"),
            format!("{base}/responses/default"),
            format!("{base}/security"),
        ]
    );

    let kinds: Vec<Option<ElementKind>> = elements.iter().map(|e| e.kind).collect();
    use ElementKind::{
        Description, Header, Operation, Param, RequestField, ResponseField, Security, StatusCode,
    };
    assert_eq!(
        kinds,
        [
            Some(Operation),
            Some(Description),
            Some(Description),
            Some(Param),
            Some(Description),
            Some(RequestField),
            Some(Description),
            Some(RequestField),
            Some(StatusCode),
            Some(Description),
            Some(Header),
            Some(Description),
            Some(Header),
            Some(StatusCode),
            Some(ResponseField),
            Some(Description),
            Some(ResponseField),
            Some(ResponseField),
            Some(StatusCode),
            Some(Security),
        ]
    );

    // Cited structural elements carry their citations; annotations are
    // uncited inferred-only descriptions.
    assert_eq!(
        elements[0].citation,
        Some(citation("sim/src/server.rs", 10))
    );
    assert_eq!(elements[1].citation, None);
    assert_eq!(elements[2].citation, None);
    assert_eq!(
        elements[3].citation,
        Some(citation("sim/src/server.rs", 25))
    );
    assert_eq!(elements[4].citation, None);
    assert_eq!(
        elements[5].citation,
        Some(citation("sim/src/server.rs", 29))
    );
    assert_eq!(
        elements[13].citation,
        Some(citation("sim/src/server.rs", 39))
    );
    assert_eq!(
        elements[18].citation,
        Some(citation("sim/src/server.rs", 60))
    );
    assert_eq!(
        elements[19].citation,
        Some(citation("sim/src/server.rs", 70))
    );

    // `$ref` targets are canonical schema pointers on body/response only.
    let ref_targets: Vec<Option<&str>> = elements.iter().map(|e| e.ref_target.as_deref()).collect();
    let mut expected_refs = vec![None; elements.len()];
    expected_refs[8] = Some("/components/schemas/RunSummary");
    assert_eq!(ref_targets, expected_refs);

    // A route with no annotations or sub-elements still yields the
    // operation pointer, and `schema_ref` on the request body is recorded.
    let mut minimal = route;
    minimal.summary = None;
    minimal.description = None;
    minimal.security = None;
    minimal.parameters.clear();
    minimal.request_body = Some(RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: false,
        schema_ref: Some("CreateRunRequest".to_owned()),
        properties: BTreeMap::new(),
        citation: citation("sim/src/server.rs", 80),
        description: None,
    });
    minimal.responses = BTreeMap::from([(
        "204".to_owned(),
        ResponseDraft {
            items: None,
            content_type: None,
            schema_ref: None,
            properties: BTreeMap::new(),
            headers: BTreeMap::new(),
            citation: citation("sim/src/server.rs", 81),
            description: None,
            sse: None,
        },
    )]);
    let minimal_elements = flatten_fragment(&DraftFragment::Route(Box::new(minimal)));
    assert_eq!(
        minimal_elements
            .iter()
            .map(|e| (e.pointer.as_str(), e.kind))
            .collect::<Vec<_>>(),
        [
            (base, Some(Operation)),
            (format!("{base}/requestBody").as_str(), Some(RequestField)),
            (format!("{base}/responses/204").as_str(), Some(StatusCode)),
        ]
    );
    assert_eq!(
        minimal_elements[1].ref_target.as_deref(),
        Some("/components/schemas/CreateRunRequest")
    );
    assert_eq!(minimal_elements[0].ref_target, None);
    assert_eq!(minimal_elements[2].ref_target, None);
}

#[test]
fn constraint_pointers_are_told_from_elements_of_that_name() {
    for yes in [
        "/components/schemas/X/enum/0",
        "/components/schemas/X/properties/properties/minimum",
        "/components/schemas/X/properties/a/items/pattern",
        "/paths/GET ~1x/parameters/0/enum/1",
        "/paths/GET ~1x/responses/200/headers/X/maxLength",
        "/paths/GET ~1x/requestBody/properties/enum/enum/0",
    ] {
        assert!(is_constraint_pointer(yes), "{yes}");
    }
    for no in [
        "/components/schemas/minimum",
        "/components/schemas/X/properties/minimum",
        "/components/schemas/X/properties/enum",
        "/components/schemas/X/description",
        "/paths/GET ~1x",
        "/paths/GET ~1x/parameters/0",
        "/paths/GET ~1x/responses/200",
        "/x-static-fallback",
    ] {
        assert!(!is_constraint_pointer(no), "{no}");
    }
}
