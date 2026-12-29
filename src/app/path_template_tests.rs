use super::*;
use crate::core::fragment::{ParameterDraft, ResponseDraft, SchemaType};

fn citation() -> Citation {
    Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "path".to_owned(),
    }
}

fn path_parameter(name: &str) -> ParameterDraft {
    ParameterDraft {
        constraints: crate::core::fragment::Constraints::default(),
        name: name.to_owned(),
        location: ParameterLocation::Path,
        required: false,
        schema_type: SchemaType::String,
        format: None,
        pattern: None,
        citation: citation(),
        description: None,
    }
}

fn route(path: &str, parameters: Vec<ParameterDraft>) -> RouteFragment {
    RouteFragment {
        task_id: format!("route:GET {path}"),
        method: Method::Get,
        operation_id: None,
        path: path.to_owned(),
        transport: Transport::Http,
        operation_citation: citation(),
        handler_citation: citation(),
        summary: None,
        description: None,
        security: None,
        parameters,
        request_body: None,
        responses: BTreeMap::from([(
            "200".to_owned(),
            ResponseDraft {
                items: None,
                content_type: Some("application/json".to_owned()),
                schema_ref: None,
                properties: BTreeMap::new(),
                headers: BTreeMap::new(),
                citation: citation(),
                description: None,
                sse: None,
            },
        )]),
        security_alternatives: Vec::new(),
    }
}

#[test]
fn normalize_stored_route_fills_only_plausible_regex_constraints() {
    let mut kept = Vec::new();
    let (converter, findings) = normalize_stored_route(
        &route("/item/<int:id>", vec![path_parameter("id")]),
        &mut kept,
    );
    assert!(findings.is_empty());
    let converter = converter.expect("normalized");
    assert_eq!(converter.path, "/item/{id}");
    // A converter name is metadata, never a regex pattern.
    assert_eq!(converter.parameters[0].pattern, None);
    assert!(converter.parameters[0].required);

    let mut kept = Vec::new();
    let (regex, _) = normalize_stored_route(
        &route(r"/api/{id:\d+}", vec![path_parameter("id")]),
        &mut kept,
    );
    assert_eq!(
        regex.expect("normalized").parameters[0].pattern.as_deref(),
        Some(r"^(?:\d+)$")
    );

    let mut kept = Vec::new();
    let (invalid, _) = normalize_stored_route(
        &route(r"/api/{id:)}", vec![path_parameter("id")]),
        &mut kept,
    );
    // Obviously invalid ECMA regex is not emitted as a pattern.
    assert_eq!(invalid.expect("normalized").parameters[0].pattern, None);
}

fn verified_route_row(path: &str) -> VerifiedFragment {
    let route = route(path, Vec::new());
    let draft = DraftFragment::Route(Box::new(route.clone()));
    let base = route_pointer("GET", path);
    let records = vec![KeptElementRecord {
        pointer: base,
        element_kind: ElementKind::Operation.as_str().to_owned(),
        evidence: Evidence::Cited.as_str(),
        citation: Some(citation()),
        gate_verified: false,
        depends_on: Vec::new(),
        dependency_status: None,
    }];
    let evidence = FragmentEvidence {
        task_id: route.task_id.clone(),
        kind: "route".to_owned(),
        target_key: route.target_key(),
        kept: records.clone(),
    };
    verified_fragment_from_draft(
        &draft,
        serde_json::to_string(&evidence).expect("evidence json"),
        records.len(),
        format_timestamp(1_000),
    )
    .expect("verified fragment")
}

#[test]
fn raw_route_identity_attribution_is_deterministic() {
    // Two raw spellings normalize to the same operation. The map must pick
    // the lexicographically first task id regardless of row order.
    let rows = vec![
        verified_route_row("/users/{id}"),
        verified_route_row("/users/:id"),
    ];
    let identities = raw_route_identities(&rows).expect("identities");
    assert_eq!(
        identities.get("GET /users/{id}"),
        Some(&(
            "route:GET /users/:id".to_owned(),
            "GET /users/:id".to_owned()
        ))
    );

    let reversed = vec![rows[1].clone(), rows[0].clone()];
    assert_eq!(
        raw_route_identities(&reversed).expect("identities"),
        identities
    );
}
