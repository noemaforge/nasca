use super::*;
use crate::core::discovery::{Method, Transport};
use crate::core::fragment::{Citation, RequestBodyDraft, ResponseDraft};

fn citation() -> Citation {
    Citation {
        file: "src/server.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: ".route(\"/api/runs\", get(h))".to_owned(),
    }
}

fn property(schema_type: SchemaType) -> PropertyDraft {
    PropertyDraft {
        constraints: crate::core::fragment::Constraints::default(),
        pattern: None,
        schema_type,
        format: None,
        schema_ref: None,
        required: true,
        nullable: false,
        citation: citation(),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}

fn response(schema_ref: Option<&str>) -> ResponseDraft {
    ResponseDraft {
        items: None,
        content_type: Some("application/json".to_owned()),
        schema_ref: schema_ref.map(str::to_owned),
        properties: BTreeMap::new(),
        headers: BTreeMap::new(),
        citation: citation(),
        description: None,
        sse: None,
    }
}

fn route(request: Option<RequestBodyDraft>, responses: &[(&str, ResponseDraft)]) -> RouteFragment {
    RouteFragment {
        task_id: "route:POST /api/runs".to_owned(),
        method: Method::Post,
        operation_id: None,
        path: "/api/runs".to_owned(),
        transport: Transport::Http,
        operation_citation: citation(),
        handler_citation: citation(),
        summary: None,
        description: None,
        security: None,
        parameters: Vec::new(),
        request_body: request,
        responses: responses
            .iter()
            .map(|(status, response)| ((*status).to_owned(), response.clone()))
            .collect(),
        security_alternatives: Vec::new(),
    }
}

fn request(schema_ref: Option<&str>, properties: &[(&str, SchemaType)]) -> RequestBodyDraft {
    RequestBodyDraft {
        items: None,
        content_type: "application/json".to_owned(),
        required: false,
        schema_ref: schema_ref.map(str::to_owned),
        properties: properties
            .iter()
            .map(|(name, ty)| ((*name).to_owned(), property(*ty)))
            .collect(),
        citation: citation(),
        description: None,
    }
}

#[test]
fn derive_shape_distinguishes_sides() {
    assert_eq!(
        derive_shape("#[derive(Debug, Serialize)]\npub struct A {"),
        Some(DeriveShape::SerializeOnly)
    );
    assert_eq!(
        derive_shape("#[derive(Deserialize)]\npub struct A {"),
        Some(DeriveShape::DeserializeOnly)
    );
    assert_eq!(
        derive_shape("#[derive(Serialize, Deserialize)]\npub struct A {"),
        Some(DeriveShape::Both)
    );
    assert_eq!(
        derive_shape("#[derive(serde::Serialize)]"),
        Some(DeriveShape::SerializeOnly)
    );
    assert_eq!(derive_shape("pub struct A {"), None);
    assert_eq!(
        derive_shape("#[derive(Debug, Clone)]"),
        Some(DeriveShape::Both)
    );
}

#[test]
fn shared_request_response_ref_is_flagged() {
    let route = route(
        Some(request(Some("Run"), &[])),
        &[("200", response(Some("Run")))],
    );
    let findings = derive_swap_findings(&route, &BTreeMap::new());
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, SemanticCheckKind::RequestResponseSwap);
    assert_eq!(findings[0].pointer, "/paths/POST ~1api~1runs/requestBody");
}

#[test]
fn serialize_only_request_ref_is_flagged() {
    let route = route(
        Some(request(Some("Summary"), &[])),
        &[("200", response(Some("Run")))],
    );
    let derives = BTreeMap::from([("Summary".to_owned(), DeriveShape::SerializeOnly)]);
    let findings = derive_swap_findings(&route, &derives);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].detail.contains("Serialize but not Deserialize"));
}

#[test]
fn deserialize_only_response_ref_is_flagged() {
    let route = route(
        Some(request(Some("Create"), &[])),
        &[("201", response(Some("Create")))],
    );
    let derives = BTreeMap::from([("Create".to_owned(), DeriveShape::DeserializeOnly)]);
    let findings = derive_swap_findings(&route, &derives);
    // The same ref on both sides and the reverse derive both fire.
    assert_eq!(findings.len(), 2);
    assert!(
        findings
            .iter()
            .any(|finding| finding.pointer == "/paths/POST ~1api~1runs/responses/201")
    );
}

#[test]
fn matching_inline_shapes_are_flagged() {
    let route = route(
        Some(request(None, &[("ok", SchemaType::Boolean)])),
        &[("200", {
            let mut response = response(None);
            response
                .properties
                .insert("ok".to_owned(), property(SchemaType::Boolean));
            response
        })],
    );
    let findings = derive_swap_findings(&route, &BTreeMap::new());
    assert_eq!(findings.len(), 1);
    assert!(
        findings[0]
            .detail
            .contains("inline request body fields match")
    );
}

#[test]
fn different_inline_shapes_are_not_flagged() {
    let route = route(
        Some(request(None, &[("ok", SchemaType::Boolean)])),
        &[("200", {
            let mut response = response(None);
            response
                .properties
                .insert("ok".to_owned(), property(SchemaType::String));
            response
        })],
    );
    assert!(derive_swap_findings(&route, &BTreeMap::new()).is_empty());
}

#[test]
fn both_direction_derives_and_unknown_schemas_are_not_flagged() {
    let route = route(
        Some(request(Some("Run"), &[])),
        &[("200", response(Some("Run")))],
    );
    let derives = BTreeMap::from([("Run".to_owned(), DeriveShape::Both)]);
    let findings = derive_swap_findings(&route, &derives);
    // Only the shared-ref heuristic fires; the derive rules stay quiet.
    assert_eq!(findings.len(), 1);
    assert!(derive_swap_findings(&route, &BTreeMap::new()).len() == 1);
}

#[test]
fn correct_direction_produces_no_finding() {
    let route = route(
        Some(request(Some("Create"), &[])),
        &[("201", response(Some("Summary")))],
    );
    let derives = BTreeMap::from([
        ("Create".to_owned(), DeriveShape::DeserializeOnly),
        ("Summary".to_owned(), DeriveShape::SerializeOnly),
    ]);
    assert!(derive_swap_findings(&route, &derives).is_empty());
}
