use super::diff::SpecView;
use super::report::{Change, EvidenceCitation, EvidenceRef};
use super::types::ChangesError;
use crate::io::pointer::unescape_token;
use crate::standalone::{SidecarProblems, sidecar_problems};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

// ---------------------------------------------------------------------------
// Evidence sidecar
// ---------------------------------------------------------------------------

/// One element of `evidence.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EvidenceElement {
    /// Evidence grade (`static`, `cited`, `observed:N`, `inferred`).
    #[serde(default)]
    pub evidence: String,
    /// Verified citation, when the element carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<EvidenceCitation>,
}

/// A sidecar as read, with everything that is wrong with its structure.
#[derive(Debug, Default)]
pub(super) struct LoadedEvidence {
    pub(super) elements: BTreeMap<String, EvidenceElement>,
    pub(super) problems: SidecarProblems,
    pub(super) unreadable: Option<ChangesError>,
}

pub(super) fn parse_evidence(bytes: &[u8], source: &str) -> Result<LoadedEvidence, ChangesError> {
    let error = |message: String| ChangesError::Evidence {
        source: source.to_owned(),
        message,
    };
    let value: Value = serde_json::from_slice(bytes).map_err(|err| error(err.to_string()))?;
    let mut loaded = LoadedEvidence {
        problems: sidecar_problems(&value),
        ..LoadedEvidence::default()
    };
    let mut unreadable = |message: String| {
        loaded.unreadable.get_or_insert_with(|| error(message));
    };
    match value.get("elements") {
        Some(Value::Object(elements)) => {
            for (pointer, entry) in elements {
                match EvidenceElement::deserialize(entry) {
                    Ok(element) => {
                        loaded.elements.insert(pointer.clone(), element);
                    }
                    Err(err) => unreadable(format!("elements[{pointer:?}]: {err}")),
                }
            }
        }
        None if value.is_object() => {}
        _ => unreadable("root and elements must be objects".to_owned()),
    }
    Ok(loaded)
}

/// Look up the evidence element for `pointer`: exact, then after stripping
/// trailing schema keywords; never a parent pointer.
pub(super) fn lookup_evidence<'a>(
    elements: &'a BTreeMap<String, EvidenceElement>,
    pointer: &str,
) -> Option<(&'a str, &'a EvidenceElement)> {
    let stripped = strip_schema_keywords(pointer);
    for candidate in [pointer, stripped.as_str()] {
        if let Some((key, element)) = elements.get_key_value(candidate) {
            return Some((key.as_str(), element));
        }
        // Fingerprint header names are canonical lowercase; evidence keeps
        // the source spelling, so match only the header-name token
        // case-insensitively (path/operation/status segments stay exact).
        if candidate.contains("/headers/") {
            let mut matches = elements
                .iter()
                .filter(|(key, _)| header_pointer_matches_case_insensitive(candidate, key));
            if let Some((key, element)) = matches.next()
                && matches.next().is_none()
            {
                return Some((key.as_str(), element));
            }
        }
    }
    None
}

fn header_pointer_matches_case_insensitive(candidate: &str, key: &str) -> bool {
    let Some((candidate_prefix, candidate_rest)) = candidate.split_once("/headers/") else {
        return false;
    };
    let Some((key_prefix, key_rest)) = key.split_once("/headers/") else {
        return false;
    };
    fn is_response_header_prefix(prefix: &str) -> bool {
        if let Some(status) = prefix.strip_prefix("/x-static-fallback/responses/") {
            return !status.is_empty() && !status.contains('/');
        }
        let Some(route_and_status) = prefix.strip_prefix("/paths/") else {
            return false;
        };
        let Some((route, status)) = route_and_status.split_once("/responses/") else {
            return false;
        };
        !route.is_empty() && !route.contains('/') && !status.is_empty() && !status.contains('/')
    }
    if candidate_prefix != key_prefix
        || !is_response_header_prefix(candidate_prefix)
        || !is_response_header_prefix(key_prefix)
    {
        return false;
    }
    fn split_header(rest: &str) -> (&str, Option<&str>) {
        match rest.split_once('/') {
            Some((header, tail)) => (header, Some(tail)),
            None => (rest, None),
        }
    }
    let (candidate_header, candidate_tail) = split_header(candidate_rest);
    let (key_header, key_tail) = split_header(key_rest);
    candidate_header.eq_ignore_ascii_case(key_header) && candidate_tail == key_tail
}

/// Schema keywords that may trail an element pointer in a structural diff
/// (for example `/properties/id/type`) but are not evidence elements
/// themselves.
const SCHEMA_KEYWORDS: [&str; 41] = [
    "type",
    "required",
    "format",
    "enum",
    "nullable",
    "default",
    "description",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
    "uniqueItems",
    "pattern",
    "additionalProperties",
    "$ref",
    "properties",
    "items",
    "content",
    "schema",
    "boolean",
    "headers",
    "operationId",
    "x-fingerprint-truncated",
    "const",
    "oneOf",
    "anyOf",
    "allOf",
    "not",
    "patternProperties",
    "prefixItems",
    "discriminator",
    "xml",
    "x-fingerprint-unsupported",
    "x-fingerprint-truncated-sha256",
];

pub(super) fn strip_schema_keywords(pointer: &str) -> String {
    let mut current = pointer.to_owned();
    while let Some((head, tail)) = current.rsplit_once('/') {
        let schema_array_index = !tail.is_empty()
            && tail.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(
                head.rsplit('/').next(),
                Some("oneOf" | "anyOf" | "allOf" | "prefixItems")
            );
        if !SCHEMA_KEYWORDS.contains(&tail) && !schema_array_index {
            break;
        }
        // Never strip a property/pattern/tuple entry that is literally named
        // like a keyword: `/components/schemas/User/properties/type` is the
        // property `type`, and a patternProperties key may also be `type`.
        if !schema_array_index
            && (head.ends_with("/properties")
                || head.ends_with("/patternProperties")
                || head.ends_with("/prefixItems"))
        {
            break;
        }
        current = head.to_owned();
    }
    current
}

fn evidence_ref(
    elements: &BTreeMap<String, EvidenceElement>,
    pointer: &str,
) -> Option<EvidenceRef> {
    let (matched, element) = lookup_evidence(elements, pointer)?;
    Some(EvidenceRef {
        pointer: matched.to_owned(),
        evidence: element.evidence.clone(),
        citation: element.citation.clone(),
    })
}

pub(super) fn attach_evidence(
    change: &mut Change,
    from_evidence: &BTreeMap<String, EvidenceElement>,
    to_evidence: &BTreeMap<String, EvidenceElement>,
    from_view: &SpecView,
    to_view: &SpecView,
) {
    let before_pointer = change
        .pointer_before
        .clone()
        .unwrap_or_else(|| change.pointer.clone());
    let after_pointer = change
        .pointer_after
        .clone()
        .unwrap_or_else(|| change.pointer.clone());
    change.evidence_before = if change.skip_before {
        None
    } else {
        evidence_ref(from_evidence, &before_pointer)
    };
    change.evidence_after = if change.skip_after {
        None
    } else {
        evidence_ref(to_evidence, &after_pointer)
    };
    if change.affected_operations.is_empty() {
        if let Some(label) = change.operation_label() {
            change.affected_operations.push(label);
        } else if let Some(name) = schema_name_from_pointer(&change.pointer) {
            let mut operations = BTreeSet::new();
            if let Some(uses) = from_view.schema_uses.get(&name) {
                operations.extend(uses.iter().cloned());
            }
            if let Some(uses) = to_view.schema_uses.get(&name) {
                operations.extend(uses.iter().cloned());
            }
            change.affected_operations.extend(operations);
        }
    }
}

fn schema_name_from_pointer(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/components/schemas/")?;
    let token = rest.split('/').next()?;
    unescape_token(token).ok()
}
