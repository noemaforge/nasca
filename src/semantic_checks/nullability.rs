//! Nullability check (issue #101): compare a drafted property's nullable
//! claim with the adapter metadata.
//!
//! # Source of truth
//!
//! [`AdapterProperty::nullable`] is set by the deterministic adapters from the
//! declaration's own type spelling:
//!
//! - Rust `Option<T>` (unless a `skip` / `skip_serializing_if` would omit the
//!   value instead of serializing `null`);
//! - Python `Optional[...]`, `T | None`, `Union[..., None]`;
//! - TypeScript `T | null` (`T | undefined` is optionality only, not
//!   nullability).
//!
//! A source whose mapped type is [`SchemaType::Null`] (for example Rust
//! `()`) is null-only and therefore nullable too.
//!
//! `nullable` is `None` for metadata stored before issue #101 and for
//! properties the adapter cannot decide (enum tag/content discriminators and
//! flattened fields); the check skips those instead of assuming
//! non-nullable. Newtype enum variants keep their payload's `Option`
//! nullability.
//!
//! # Drafted claim
//!
//! A drafted [`PropertyDraft`] is nullable when its `nullable` flag is set or
//! its `schema_type` is `null`. The check reports a disagreement in either
//! direction. It is mechanical ([`Confidence::Error`]) but report-only: the
//! property is never dropped or rewritten.
//!
//! Only top-level schema properties are compared, because adapter property
//! metadata is recorded per top-level property; nested inline fields have no
//! metadata and are skipped.

use std::collections::BTreeMap;

use crate::adapters::AdapterProperty;
use crate::core::fragment::{SchemaFragment, SchemaType};
use crate::io::pointer::{append_token, schema_pointer};

use super::{Confidence, SemanticCheckKind, SemanticFinding};

/// Derive nullability findings for one schema fragment.
///
/// Results follow the properties map's deterministic key order. Properties
/// without metadata (for example externally flattened fields) are skipped.
#[must_use]
pub fn derive_nullability_findings(
    schema: &SchemaFragment,
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Vec<SemanticFinding> {
    let properties_pointer = append_token(&schema_pointer(&schema.name), "properties");
    let task_id = format!("schema:{}", schema.name);
    let mut findings = Vec::new();
    for (wire_name, draft) in &schema.properties {
        let Some(source) = property_metadata.get(wire_name) else {
            continue;
        };
        // Requiredness is #89's comparison: when it already differs, the same
        // pointer is reported there and the task is requeued, so nullability
        // would only duplicate the finding. Nullability adds information only
        // when the draft agrees on requiredness.
        if source.required != draft.required {
            continue;
        }
        // `None` is an older payload without the field: skip rather than
        // assume non-nullable.
        let Some(source_nullable) = source.nullable else {
            continue;
        };
        let source_nullable = source_nullable || source.schema_type == SchemaType::Null;
        let drafted_nullable = draft.nullable || draft.schema_type == SchemaType::Null;
        if source_nullable == drafted_nullable {
            continue;
        }
        let (expected, observed, detail) = if source_nullable {
            (
                "nullable".to_owned(),
                "non-nullable".to_owned(),
                format!(
                    "schema {} property {}: source type allows null but the draft is \
                     non-nullable",
                    schema.name, wire_name
                ),
            )
        } else {
            (
                "non-nullable".to_owned(),
                "nullable".to_owned(),
                format!(
                    "schema {} property {}: source type does not allow null but the draft \
                     is nullable",
                    schema.name, wire_name
                ),
            )
        };
        let mut finding = SemanticFinding::new(
            SemanticCheckKind::NullabilityMismatch,
            Confidence::Error,
            &task_id,
            &schema.name,
            append_token(&properties_pointer, wire_name),
            "requestField",
            detail,
        );
        finding.expected = Some(expected);
        finding.observed = Some(observed);
        findings.push(finding);
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fragment::{Citation, PropertyDraft};

    fn citation() -> Citation {
        Citation {
            file: "src/domain.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "pub maybe: Option<String>,".to_owned(),
        }
    }

    fn property(schema_type: SchemaType, nullable: bool) -> PropertyDraft {
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            schema_type,
            format: None,
            schema_ref: None,
            required: false,
            nullable,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        }
    }

    fn schema_fragment(properties: &[(&str, PropertyDraft)]) -> SchemaFragment {
        SchemaFragment {
            constraints: crate::core::fragment::Constraints::default(),
            schema_type: crate::core::fragment::SchemaType::Object,
            task_id: "schema:S".to_owned(),
            name: "S".to_owned(),
            source_kind: crate::core::citation::SourceKind::DeterministicStatic,
            citation: citation(),
            description: None,
            properties: properties
                .iter()
                .map(|(name, prop)| ((*name).to_owned(), prop.clone()))
                .collect(),
        }
    }

    fn metadata(nullable: bool) -> AdapterProperty {
        AdapterProperty::new("maybe", "maybe", SchemaType::String, false).with_nullable(nullable)
    }

    #[test]
    fn option_drafted_non_nullable_is_flagged() {
        let schema = schema_fragment(&[("maybe", property(SchemaType::String, false))]);
        let findings = derive_nullability_findings(
            &schema,
            &BTreeMap::from([("maybe".to_owned(), metadata(true))]),
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, SemanticCheckKind::NullabilityMismatch);
        assert_eq!(findings[0].confidence, Confidence::Error);
        assert_eq!(
            findings[0].pointer,
            "/components/schemas/S/properties/maybe"
        );
        assert_eq!(findings[0].expected.as_deref(), Some("nullable"));
        assert_eq!(findings[0].observed.as_deref(), Some("non-nullable"));
    }

    #[test]
    fn nullable_drafted_where_source_is_not_is_flagged() {
        let schema = schema_fragment(&[("maybe", property(SchemaType::String, true))]);
        let findings = derive_nullability_findings(
            &schema,
            &BTreeMap::from([("maybe".to_owned(), metadata(false))]),
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].expected.as_deref(), Some("non-nullable"));
        assert_eq!(findings[0].observed.as_deref(), Some("nullable"));
    }

    #[test]
    fn agreeing_nullability_produces_no_finding() {
        for nullable in [true, false] {
            let schema = schema_fragment(&[("maybe", property(SchemaType::String, nullable))]);
            assert!(
                derive_nullability_findings(
                    &schema,
                    &BTreeMap::from([("maybe".to_owned(), metadata(nullable))])
                )
                .is_empty()
            );
        }
    }

    #[test]
    fn null_schema_type_counts_as_nullable_on_both_sides() {
        let schema = schema_fragment(&[("maybe", property(SchemaType::Null, false))]);
        let mut source = metadata(false);
        source.schema_type = SchemaType::Null;
        assert!(
            derive_nullability_findings(&schema, &BTreeMap::from([("maybe".to_owned(), source)]))
                .is_empty()
        );

        let schema = schema_fragment(&[("maybe", property(SchemaType::Null, false))]);
        let findings = derive_nullability_findings(
            &schema,
            &BTreeMap::from([("maybe".to_owned(), metadata(false))]),
        );
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn property_without_metadata_is_skipped() {
        let schema = schema_fragment(&[("flattened", property(SchemaType::String, true))]);
        assert!(derive_nullability_findings(&schema, &BTreeMap::new()).is_empty());
    }

    #[test]
    fn requiredness_mismatch_is_left_to_type_mismatch() {
        // Source Option<T> (not required, nullable) drafted required and
        // non-nullable: #89 reports requiredness at the same pointer, so the
        // nullability check stays quiet instead of duplicating the finding.
        let mut draft = property(SchemaType::String, false);
        draft.required = true;
        let schema = schema_fragment(&[("maybe", draft)]);
        let findings = derive_nullability_findings(
            &schema,
            &BTreeMap::from([("maybe".to_owned(), metadata(true))]),
        );
        assert!(findings.is_empty());
    }
}
