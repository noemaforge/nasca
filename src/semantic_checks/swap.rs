//! Request/response swap check (issue #101).
//!
//! A citation anchor cannot tell request from response position, so a draft
//! can cite the right type in the wrong direction. This check looks for clear
//! evidence of a swap in one route fragment:
//!
//! - the request body and a response of the same operation reference the
//!   same component schema;
//! - the request body's inline field set (name -> type) equals a response's
//!   inline field set;
//! - the request body references a schema whose declaration derives
//!   `Serialize` but not `Deserialize` (a response-shaped type), or a response
//!   references a schema that derives `Deserialize` but not `Serialize` (a
//!   request-shaped type).
//!
//! The last rule is the strongest, and it is only applied when the derive list
//! is explicit: a schema that derives both (a DTO used in both directions), or
//! whose declaration snippet has no `derive(...)` at all, is never reported.
//! All findings are [`Confidence::Review`]: a deliberately echoed request
//! schema is legal, and derives describe the type, not the handler's intent.

use std::collections::BTreeMap;

use crate::core::fragment::{PropertyDraft, RouteFragment, SchemaType};
use crate::io::pointer::{append_token, route_fragment_pointer};

use super::{Confidence, SemanticCheckKind, SemanticFinding};

/// Which serde derives a schema declaration carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeriveShape {
    /// Derives both `Serialize` and `Deserialize` (or neither).
    Both,
    /// Derives only `Serialize` (a response-shaped type).
    SerializeOnly,
    /// Derives only `Deserialize` (a request-shaped type).
    DeserializeOnly,
}

/// Read the serde derive shape from a schema declaration snippet.
///
/// Returns `None` when the snippet has no `derive(...)` attribute at all, so
/// an unknown declaration is never guessed.
#[must_use]
pub fn derive_shape(snippet: &str) -> Option<DeriveShape> {
    let mut found_derive = false;
    let mut serialize = false;
    let mut deserialize = false;
    let bytes = snippet.as_bytes();
    let mut index = 0usize;
    while let Some(offset) = snippet[index..].find("derive") {
        let start = index + offset;
        let before_ok =
            start == 0 || !bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_';
        let after = start + "derive".len();
        let after_ok =
            after >= bytes.len() || !bytes[after].is_ascii_alphanumeric() && bytes[after] != b'_';
        index = after;
        if !before_ok || !after_ok {
            continue;
        }
        let mut open = after;
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if bytes.get(open) != Some(&b'(') {
            continue;
        }
        let mut depth = 0usize;
        let mut close = open;
        for (position, byte) in bytes.iter().enumerate().skip(open) {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = position;
                        break;
                    }
                }
                _ => {}
            }
        }
        if close <= open {
            continue;
        }
        found_derive = true;
        for item in snippet[open + 1..close].split(',') {
            let name = item.trim().rsplit("::").next().unwrap_or("").trim();
            match name {
                "Serialize" => serialize = true,
                "Deserialize" => deserialize = true,
                _ => {}
            }
        }
    }
    if !found_derive {
        return None;
    }
    Some(match (serialize, deserialize) {
        (true, false) => DeriveShape::SerializeOnly,
        (false, true) => DeriveShape::DeserializeOnly,
        _ => DeriveShape::Both,
    })
}

/// Derive swap findings for one route fragment.
///
/// `derives` maps referenced schema names to their declaration's derive
/// shape; unknown schemas are absent and skipped.
#[must_use]
pub fn derive_swap_findings(
    route: &RouteFragment,
    derives: &BTreeMap<String, DeriveShape>,
) -> Vec<SemanticFinding> {
    let base = route_fragment_pointer(route);
    let task_id = route.task_id.clone();
    let target_key = route.target_key();
    let responses_pointer = append_token(&base, "responses");
    let request_pointer = append_token(&base, "requestBody");
    let mut findings = Vec::new();

    let mut response_refs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (status, response) in &route.responses {
        if let Some(name) = response.schema_ref.as_deref() {
            response_refs.entry(name).or_default().push(status);
        }
    }

    if let Some(body) = &route.request_body {
        if let Some(request_ref) = body.schema_ref.as_deref() {
            if let Some(statuses) = response_refs.get(request_ref) {
                let mut finding = SemanticFinding::new(
                    SemanticCheckKind::RequestResponseSwap,
                    Confidence::Review,
                    &task_id,
                    &target_key,
                    request_pointer.clone(),
                    "requestField",
                    format!(
                        "request body and response(s) {statuses:?} all reference schema \
                         {request_ref}; possible request/response swap"
                    ),
                );
                finding.expected = Some("a request-only schema".to_owned());
                finding.observed = Some(request_ref.to_owned());
                findings.push(finding);
            }
            if derives.get(request_ref) == Some(&DeriveShape::SerializeOnly) {
                let mut finding = SemanticFinding::new(
                    SemanticCheckKind::RequestResponseSwap,
                    Confidence::Review,
                    &task_id,
                    &target_key,
                    request_pointer.clone(),
                    "requestField",
                    format!(
                        "request body references {request_ref}, whose declaration derives \
                         Serialize but not Deserialize (response-shaped); possible swap"
                    ),
                );
                finding.expected = Some("Deserialize".to_owned());
                finding.observed = Some("Serialize".to_owned());
                findings.push(finding);
            }
        }
        if !body.properties.is_empty() {
            let request_shape = property_shape(&body.properties);
            for (status, response) in &route.responses {
                if response.properties.is_empty()
                    || property_shape(&response.properties) != request_shape
                {
                    continue;
                }
                let mut finding = SemanticFinding::new(
                    SemanticCheckKind::RequestResponseSwap,
                    Confidence::Review,
                    &task_id,
                    &target_key,
                    request_pointer.clone(),
                    "requestField",
                    format!(
                        "inline request body fields match response {status} fields; \
                         possible request/response swap"
                    ),
                );
                finding.expected = Some("request-only fields".to_owned());
                finding.observed = Some(format!("response {status} fields"));
                findings.push(finding);
            }
        }
    }

    for (status, response) in &route.responses {
        let Some(name) = response.schema_name() else {
            continue;
        };
        if derives.get(name) != Some(&DeriveShape::DeserializeOnly) {
            continue;
        }
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::RequestResponseSwap,
            Confidence::Review,
            &task_id,
            &target_key,
            append_token(&responses_pointer, status),
            "responseField",
            format!(
                "response {status} references {name}, whose declaration derives Deserialize \
                 but not Serialize (request-shaped); possible swap"
            ),
        );
        finding.expected = Some("Serialize".to_owned());
        finding.observed = Some("Deserialize".to_owned());
        findings.push(finding);
    }

    findings
}

fn property_shape(properties: &BTreeMap<String, PropertyDraft>) -> Vec<(&str, SchemaType)> {
    properties
        .iter()
        .map(|(name, property)| (name.as_str(), property.schema_type))
        .collect()
}

#[cfg(test)]
mod tests {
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
        }
    }

    fn route(
        request: Option<RequestBodyDraft>,
        responses: &[(&str, ResponseDraft)],
    ) -> RouteFragment {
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
        }
    }

    fn request(schema_ref: Option<&str>, properties: &[(&str, SchemaType)]) -> RequestBodyDraft {
        RequestBodyDraft {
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
}
