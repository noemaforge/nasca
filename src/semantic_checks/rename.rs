//! Serialization-rename check (issue #101): a drafted property name must
//! agree with the source's effective wire name.
//!
//! # With adapter metadata
//!
//! Deterministic adapters record `rust_name` (the declaration identifier) and
//! `wire_name` (after `#[serde(rename)]` / `rename_all`, Pydantic-style keys,
//! and so on) for every property. The metadata map is keyed by `wire_name`.
//! Using a property's declaration name while metadata says the wire name
//! differs is mechanical ([`Confidence::Error`]): the source applies a rename
//! the draft ignored.
//!
//! A draft that uses the recorded wire name is correct, whether or not the
//! wire name differs from the declaration name: the rename is explained.
//!
//! # Without metadata
//!
//! When the claimed task payload carries no metadata entry for the drafted
//! name, the check falls back to the property's own cited snippet
//! (comment-stripped). If the drafted name appears as a token there (or inside
//! an explicit `#[serde(rename = "...")]` attribute) it is citable and not
//! reported. Otherwise, if the snippet's declaration token differs from the
//! drafted name, the check reports a [`Confidence::Review`] finding: a
//! container `rename_all` rule may explain the wire name, but without
//! metadata the explanation cannot be verified from the citation. This is the
//! documented heuristic's limit: it reads the first declaration-like token of
//! the span and never guesses a rename rule.

use std::collections::BTreeMap;

use crate::adapters::AdapterProperty;
use crate::core::fragment::SchemaFragment;
use crate::io::pointer::{append_token, schema_pointer};

use super::{Confidence, SemanticCheckKind, SemanticFinding, language_for_file};

/// Derive rename findings for one schema fragment.
///
/// Only top-level properties are checked. Results follow the properties
/// map's deterministic key order.
#[must_use]
pub fn derive_rename_findings(
    schema: &SchemaFragment,
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Vec<SemanticFinding> {
    let task_id = format!("schema:{}", schema.name);
    let mut declaration_to_wire: BTreeMap<&str, &str> = BTreeMap::new();
    for (wire, metadata) in property_metadata {
        if metadata.rust_name != *wire {
            declaration_to_wire
                .entry(metadata.rust_name.as_str())
                .or_insert(wire.as_str());
        }
    }
    let mut findings = Vec::new();
    for (drafted, property) in &schema.properties {
        if property_metadata.contains_key(drafted) {
            // The draft uses the effective wire name; any rename is explained.
            continue;
        }
        let pointer = append_token(
            &append_token(&schema_pointer(&schema.name), "properties"),
            drafted,
        );
        if let Some(wire) = declaration_to_wire.get(drafted.as_str()) {
            let mut finding = SemanticFinding::new(
                SemanticCheckKind::RenameMismatch,
                Confidence::Error,
                &task_id,
                &schema.name,
                pointer,
                "requestField",
                format!(
                    "schema {} property {:?}: drafted declaration name but the source's \
                     effective wire name is {:?}",
                    schema.name, drafted, wire
                ),
            );
            finding.expected = Some((*wire).to_owned());
            finding.observed = Some(drafted.clone());
            findings.push(finding);
            continue;
        }
        // No metadata entry: only the cited snippet can explain the name.
        let language = language_for_file(&property.citation.file);
        if snippet_mentions_token(&property.citation.snippet, drafted, language) {
            continue;
        }
        let Some(token) = declared_field_token(&property.citation.snippet, language) else {
            continue;
        };
        if token == *drafted {
            continue;
        }
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::RenameMismatch,
            Confidence::Review,
            &task_id,
            &schema.name,
            pointer,
            "requestField",
            format!(
                "schema {} property {:?}: the wire name has no citable source token; the \
                 cited declaration names {:?} (a container rename rule would need adapter \
                 metadata to verify)",
                schema.name, drafted, token
            ),
        );
        finding.expected = Some(token);
        finding.observed = Some(drafted.clone());
        findings.push(finding);
    }
    findings
}

/// Identifiers that introduce a declaration rather than name it.
const DECLARATION_KEYWORDS: &[&str] = &[
    "pub",
    "private",
    "public",
    "protected",
    "internal",
    "export",
    "interface",
    "type",
    "enum",
    "struct",
    "default",
    "readonly",
    "static",
    "async",
    "fn",
    "def",
    "class",
    "let",
    "const",
    "val",
    "var",
    "mut",
    "ref",
];

/// The first declaration-like token of `snippet`, comment-stripped.
///
/// Understands Rust/Python field declarations (`pub created_at: String,`,
/// `created_at: str`), TypeScript members (`readonly createdAt?: string`), and
/// quoted JSON-ish keys (`"created_at": ...`). Visibility groups such as
/// `pub(crate)` are skipped.
fn declared_field_token(
    snippet: &str,
    language: crate::io::citation_reader::AnchorLanguage,
) -> Option<String> {
    let stripped = crate::io::citation_reader::strip_comments_in(snippet, language);
    for line in stripped.lines() {
        let mut rest = line.trim();
        if rest.is_empty() || rest.starts_with('#') || rest.starts_with("//") {
            continue;
        }
        loop {
            rest = rest.trim_start();
            if let Some(quote) = rest.chars().next().filter(|ch| matches!(ch, '"' | '\'')) {
                let inner = &rest[1..];
                let end = inner.find(quote)?;
                return Some(inner[..end].to_owned());
            }
            let end = rest
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            let word = &rest[..end];
            let after = &rest[end..];
            if DECLARATION_KEYWORDS.contains(&word) {
                // `pub(crate)`: skip the visibility group.
                let after_trimmed = after.trim_start();
                if after_trimmed.starts_with('(') {
                    let mut depth = 0usize;
                    let mut consumed = 0usize;
                    for (index, ch) in after_trimmed.char_indices() {
                        match ch {
                            '(' => depth += 1,
                            ')' => {
                                depth -= 1;
                                if depth == 0 {
                                    consumed = index + 1;
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    rest = &after_trimmed[consumed..];
                } else {
                    rest = after;
                }
                continue;
            }
            return Some(word.to_owned());
        }
    }
    None
}

/// Whether `name` appears in `snippet` as a whole identifier token (or as a
/// plain substring when the name is not identifier-shaped).
fn snippet_mentions_token(
    snippet: &str,
    name: &str,
    language: crate::io::citation_reader::AnchorLanguage,
) -> bool {
    if name.is_empty() {
        return false;
    }
    let stripped = crate::io::citation_reader::strip_comments_in(snippet, language);
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return stripped.contains(name);
    }
    let bytes = stripped.as_bytes();
    let needle = name.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = stripped[start..].find(name) {
        let index = start + offset;
        let before_ok = index == 0 || !is_ident_byte(bytes[index - 1]);
        let after = index + needle.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = index + needle.len();
    }
    false
}

const fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::{Citation, PropertyDraft, SchemaType};

    fn citation(snippet: &str) -> Citation {
        Citation {
            file: "src/domain.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: snippet.to_owned(),
        }
    }

    fn property(name: &str, snippet: &str) -> (String, PropertyDraft) {
        (
            name.to_owned(),
            PropertyDraft {
                constraints: crate::core::fragment::Constraints::default(),
                pattern: None,
                schema_type: SchemaType::String,
                format: None,
                schema_ref: None,
                required: true,
                nullable: false,
                citation: citation(snippet),
                description: None,
                properties: BTreeMap::new(),
                items: None,
            },
        )
    }

    fn schema_fragment(properties: Vec<(String, PropertyDraft)>) -> SchemaFragment {
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:S".to_owned(),
            name: "S".to_owned(),
            source_kind: crate::core::citation::SourceKind::DeterministicStatic,
            citation: citation("pub struct S {"),
            description: None,
            properties: properties.into_iter().collect(),
        }
    }

    fn metadata(rust: &str, wire: &str) -> AdapterProperty {
        AdapterProperty::new(rust, wire, SchemaType::String, true)
    }

    #[test]
    fn correct_wire_name_with_rename_all_is_not_flagged() {
        let schema = schema_fragment(vec![property("createdAt", "pub created_at: String,")]);
        let metadata =
            BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
        assert!(derive_rename_findings(&schema, &metadata).is_empty());
    }

    #[test]
    fn declaration_name_instead_of_wire_name_is_flagged() {
        let schema = schema_fragment(vec![property("created_at", "pub created_at: String,")]);
        let metadata =
            BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
        let findings = derive_rename_findings(&schema, &metadata);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, SemanticCheckKind::RenameMismatch);
        assert_eq!(findings[0].confidence, Confidence::Error);
        assert_eq!(findings[0].expected.as_deref(), Some("createdAt"));
        assert_eq!(findings[0].observed.as_deref(), Some("created_at"));
        assert_eq!(
            findings[0].pointer,
            "/components/schemas/S/properties/created_at"
        );
    }

    #[test]
    fn invented_third_name_is_flagged() {
        let schema = schema_fragment(vec![property("creationTime", "pub created_at: String,")]);
        let metadata =
            BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
        let findings = derive_rename_findings(&schema, &metadata);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].confidence, Confidence::Review);
    }

    #[test]
    fn rename_all_without_metadata_is_a_review_finding() {
        let schema = schema_fragment(vec![property("createdAt", "pub created_at: String,")]);
        let findings = derive_rename_findings(&schema, &BTreeMap::new());
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].confidence, Confidence::Review);
        assert_eq!(findings[0].expected.as_deref(), Some("created_at"));
    }

    #[test]
    fn citable_token_or_serde_rename_attribute_is_not_flagged_without_metadata() {
        for snippet in [
            "pub createdAt: String,",
            "#[serde(rename = \"createdAt\")]\npub created_at: String,",
            "\"createdAt\": value,",
        ] {
            let schema = schema_fragment(vec![property("createdAt", snippet)]);
            assert!(
                derive_rename_findings(&schema, &BTreeMap::new()).is_empty(),
                "snippet {snippet:?} should be citable"
            );
        }
    }

    #[test]
    fn python_and_typescript_metadata_names_are_checked() {
        let schema = schema_fragment(vec![property("wrong", "timeout: float")]);
        let metadata = BTreeMap::from([("timeout".to_owned(), metadata("timeout", "timeout"))]);
        assert_eq!(derive_rename_findings(&schema, &metadata).len(), 1);
    }

    #[test]
    fn visibility_groups_and_keywords_are_skipped() {
        assert_eq!(
            declared_field_token(
                "pub(crate) created_at: String,",
                crate::io::citation_reader::AnchorLanguage::Rust
            )
            .as_deref(),
            Some("created_at")
        );
        assert_eq!(
            declared_field_token(
                "export interface X {",
                crate::io::citation_reader::AnchorLanguage::JavaScript
            )
            .as_deref(),
            Some("X")
        );
    }

    #[test]
    fn results_are_deterministic() {
        let schema = schema_fragment(vec![
            property("zeta", "zeta_field"),
            property("alpha", "alpha_field"),
        ]);
        let first = derive_rename_findings(&schema, &BTreeMap::new());
        let second = derive_rename_findings(&schema, &BTreeMap::new());
        assert_eq!(first, second);
        let names: Vec<&str> = first
            .iter()
            .map(|finding| finding.observed.as_deref().unwrap_or(""))
            .collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
    }
}
