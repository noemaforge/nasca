use crate::core::evidence::ElementKind;
use crate::io::citation_reader::{AnchorLanguage, AnchorTarget, identifier_anchor_matches_in};
use crate::io::pointer::unescape_token;

use super::spec_walk::{SpecElement, description_element};

pub(super) fn exact_status_target(status: &str) -> Option<AnchorTarget> {
    if status.len() != 3 || !status.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    status
        .parse::<u16>()
        .ok()
        .filter(|code| (100..=599).contains(code))
        .map(AnchorTarget::status_code)
}

pub(super) fn schema_ref_target(object: &serde_yaml_ng::Value) -> Option<AnchorTarget> {
    let schema = object.get("content").and_then(|content| {
        content
            .as_mapping()
            .and_then(|content| content.values().next())
            .and_then(|media| media.get("schema"))
    })?;
    ref_name(schema).map(AnchorTarget::identifier)
}

/// The name of the shared schema that `schema` refers to.
pub(super) fn ref_name(schema: &serde_yaml_ng::Value) -> Option<String> {
    let reference = schema.get("$ref").and_then(serde_yaml_ng::Value::as_str)?;
    let token = reference.rsplit('/').next()?;
    let name = unescape_token(token).unwrap_or_else(|_| token.to_owned());
    (!name.is_empty()).then_some(name)
}

/// Identifier anchor for a pointer: the last reference token, walking back
/// over trailing `/items` array markers. A token literally named `items`
/// directly beneath a structural parent is a real name, not a marker.
pub(super) fn pointer_anchor_identifier(pointer: &str) -> String {
    const STRUCTURAL_PARENTS: [&str; 6] = [
        "properties",
        "schemas",
        "headers",
        "responses",
        "parameters",
        "securitySchemes",
    ];
    let tokens: Vec<&str> = pointer.split('/').collect();
    let mut index = tokens.len().saturating_sub(1);
    while index > 0
        && tokens.get(index) == Some(&"items")
        && !tokens
            .get(index - 1)
            .is_some_and(|parent| STRUCTURAL_PARENTS.contains(parent))
    {
        index -= 1;
    }
    let raw = tokens.get(index).copied().unwrap_or("");
    unescape_token(raw).unwrap_or_else(|_| raw.to_owned())
}

pub(super) fn identifier_target_from_pointer(pointer: &str) -> Option<AnchorTarget> {
    let identifier = pointer_anchor_identifier(pointer);
    (!identifier.is_empty()).then(|| AnchorTarget::identifier(identifier))
}

/// Identifier anchor with a serde-rename fallback.
///
/// `evidence.json` records the emitted wire name while the source may declare
/// a differently-cased identifier (`everyone` for `Everyone`,
/// `build_shelter` for `BuildShelter`). Without the draft's type metadata the
/// exact name is tried first, then the common `rename_all` spellings.
pub(super) fn identifier_anchor_with_case_spellings(
    text: &str,
    name: &str,
    language: AnchorLanguage,
) -> bool {
    identifier_anchor_matches_in(text, name, language)
        || serde_rename_spellings(name)
            .iter()
            .any(|candidate| identifier_anchor_matches_in(text, candidate, language))
}

/// Alternative identifier spellings produced by serde's common
/// `rename_all` conventions: PascalCase, camelCase, SCREAMING_SNAKE_CASE,
/// kebab-case, and snake_case (the input spelling is excluded). Words come
/// from `_`/`-` separators *and* camelCase/PascalCase case boundaries, so a
/// wire name like `runId` also retries the declared `run_id` spelling (an
/// uppercase run followed by a lowercase letter ends a word: `HTTPServer`
/// splits into `HTTP` + `Server`).
pub(super) fn serde_rename_spellings(name: &str) -> Vec<String> {
    let words = split_rename_words(name);
    if words.is_empty() {
        return Vec::new();
    }
    let capitalized = |word: &str| {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    let pascal: String = words.iter().map(|word| capitalized(word)).collect();
    let camel = {
        let mut chars = pascal.chars();
        match chars.next() {
            Some(first) => first.to_lowercase().chain(chars).collect::<String>(),
            None => String::new(),
        }
    };
    let mut spellings = vec![
        pascal,
        camel,
        words.join("_").to_uppercase(),
        words.join("-").to_lowercase(),
        words.join("_").to_lowercase(),
    ];
    spellings.retain(|spelling| spelling != name);
    spellings.sort();
    spellings.dedup();
    spellings
}

/// Words of a serialized name: split on `_`/`-` separators and on
/// camelCase/PascalCase case boundaries. A lowercase-to-uppercase
/// transition starts a new word, and an uppercase run followed by a
/// lowercase letter ends the previous word (`IDs` -> [`I`, `Ds`]).
pub(super) fn split_rename_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '_' || ch == '-' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let is_upper = ch.is_uppercase();
        let boundary = !current.is_empty()
            && is_upper
            && (current
                .chars()
                .next_back()
                .is_some_and(|last| last.is_lowercase())
                || chars.peek().is_some_and(|next| next.is_lowercase()));
        if boundary {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Best-effort element classification for an evidence pointer that is not an
/// element of the parsed spec (an orphan): enough to still re-check its
/// citation and report a reason.
pub(super) fn element_from_pointer(pointer: &str) -> Option<SpecElement> {
    let tokens: Vec<&str> = pointer
        .split('/')
        .filter(|token| !token.is_empty())
        .collect();
    let first = *tokens.first()?;
    let last = *tokens.last()?;

    if first == "paths" && tokens.len() == 2 {
        let operation = unescape_token(tokens[1]).unwrap_or_default();
        let mut parts = operation.split_whitespace();
        let method = parts.next()?.to_owned();
        let path = parts.next()?.to_owned();
        return Some(SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation(method, path)),
        });
    }
    if first == "x-static-fallback" && tokens.len() == 1 {
        return Some(SpecElement {
            label: "operation",
            gate_kind: ElementKind::Operation,
            target: Some(AnchorTarget::operation("GET", "/*")),
        });
    }
    if first == "components" && tokens.get(1) == Some(&"securitySchemes") {
        return Some(SpecElement {
            label: "securityScheme",
            gate_kind: ElementKind::Security,
            target: Some(AnchorTarget::security()),
        });
    }
    if last == "description" || last == "summary" {
        return Some(description_element());
    }
    if first == "components" && tokens.get(1) == Some(&"schemas") {
        return Some(SpecElement {
            label: if tokens.len() > 3 {
                "schemaProperty"
            } else {
                "schema"
            },
            gate_kind: ElementKind::RequestField,
            target: identifier_target_from_pointer(pointer),
        });
    }

    let has = |token: &str| tokens.contains(&token);
    let (label, gate_kind, target) = if has("responses") && last.parse::<u16>().is_ok() {
        (
            "response",
            ElementKind::StatusCode,
            last.parse::<u16>().ok().map(AnchorTarget::status_code),
        )
    } else if has("headers") {
        (
            "header",
            ElementKind::Header,
            identifier_target_from_pointer(pointer),
        )
    } else if has("security") {
        (
            "security",
            ElementKind::Security,
            Some(AnchorTarget::security()),
        )
    } else if has("parameters") {
        (
            "parameter",
            ElementKind::Param,
            identifier_target_from_pointer(pointer),
        )
    } else if has("requestBody") || has("responses") {
        (
            "field",
            ElementKind::RequestField,
            identifier_target_from_pointer(pointer),
        )
    } else {
        ("unknown", ElementKind::RequestField, None)
    };
    Some(SpecElement {
        label,
        gate_kind,
        target,
    })
}
