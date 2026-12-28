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
mod tests;
