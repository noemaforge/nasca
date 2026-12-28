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
mod tests;
