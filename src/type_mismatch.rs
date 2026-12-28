//! Phase 1 report-only schema type comparison (issue #89).
//!
//! Deterministic adapters already read each source field's type into
//! [`AdapterProperty`] metadata (`schema_type`, `required`, `item_type`,
//! `type_name`). This module compares that source-of-truth metadata with the
//! schema properties an agent drafted in a [`SchemaFragment`]:
//!
//! - Rust scalars: `String`, `&str`, `Uuid`, chrono types -> `string`;
//!   integer types -> `integer`; `f32`/`f64` -> `number`; `bool` -> `boolean`.
//! - Rust containers: `Vec<T>` / `HashSet<T>` -> `array`; `HashMap<_, _>` ->
//!   `object`.
//! - `Option<T>` and `#[serde(default)]` -> not required.
//! - Python annotations where the adapter recorded them (`str`, `int`,
//!   `float`, `bool`, `list[...]`, `dict[...]`, `Optional[...]`).
//!
//! The adapter mappings live in `src/adapters/{rust_axum,python_ha}.rs`; this
//! module only compares the stored metadata. For properties carrying a named
//! reference (`type_name`, including unresolved generic parameters and custom
//! types), the type diff is skipped as unknown but requiredness is still
//! compared (`Option<NamedType>` is not required; a required named field is
//! required). Properties with no metadata at all (for example
//! `#[serde(flatten)]` of an external shape) are skipped entirely.
//!
//! Findings are report-only in Phase 1: they never drop the drafted property
//! or rewrite the fragment. They surface in `SubmitResult.type_mismatches`,
//! `Report.type_mismatches`, and as a `type-mismatch` hygiene finding that
//! requeues `requeue:<schema>` for the affected schema task.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::adapters::AdapterProperty;
use crate::core::fragment::PropertyDraft;
use crate::io::pointer::{append_token, schema_pointer};

/// Hygiene finding code for a drafted schema property whose type or
/// requiredness disagrees with the adapter's source metadata.
pub const FINDING_TYPE_MISMATCH: &str = "type-mismatch";

/// Maximum mismatch examples retained in [`TypeMismatchReport::examples`].
pub const MAX_TYPE_MISMATCH_EXAMPLES: usize = 50;

/// One deterministic schema property type/requiredness mismatch.
///
/// "Source" is the adapter metadata read from the cited declaration; "drafted"
/// is the submitted [`PropertyDraft`]. Both types use the contract's
/// [`SchemaType`](crate::core::fragment::SchemaType) spellings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeMismatch {
    /// Component schema name.
    pub schema: String,
    /// Property wire/OpenAPI name.
    pub property: String,
    /// Canonical RFC 6901 pointer
    /// `/components/schemas/{schema}/properties/{property}`.
    pub pointer: String,
    /// Source type spelling from adapter metadata, omitted when the source is
    /// a named/generic type whose primitive mapping is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    /// Drafted type spelling from the submitted schema fragment, omitted when
    /// the source is a named/generic type whose primitive mapping is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafted_type: Option<String>,
    /// Whether the source declaration requires the property.
    pub source_required: bool,
    /// Whether the drafted property marks the property required.
    pub drafted_required: bool,
}

impl TypeMismatch {
    /// Whether the JSON Schema type differs. Unknown named-type comparisons
    /// carry no source/drafted type and are never type mismatches.
    #[must_use]
    pub fn type_differs(&self) -> bool {
        matches!(
            (&self.source_type, &self.drafted_type),
            (Some(source), Some(drafted)) if source != drafted
        )
    }

    /// Whether requiredness differs.
    #[must_use]
    pub fn required_differs(&self) -> bool {
        self.source_required != self.drafted_required
    }

    /// Stable mismatch-kind classification used by the report breakdown.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match (self.type_differs(), self.required_differs()) {
            (true, true) => "type_and_required",
            (true, false) => "type",
            (false, true) => "required",
            (false, false) => "unchanged",
        }
    }

    /// Expected-value label for requeue payloads: the source type when known,
    /// otherwise the source requiredness.
    #[must_use]
    pub fn expected(&self) -> String {
        self.source_type
            .clone()
            .unwrap_or_else(|| format!("required={}", self.source_required))
    }

    /// Observed-value label for requeue payloads: the drafted type when known,
    /// otherwise the drafted requiredness.
    #[must_use]
    pub fn observed(&self) -> String {
        self.drafted_type
            .clone()
            .unwrap_or_else(|| format!("required={}", self.drafted_required))
    }

    /// Human-readable detail passed to the hygiene finding.
    #[must_use]
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        if self.type_differs() {
            parts.push(format!(
                "source type {} differs from drafted type {}",
                self.source_type.as_deref().unwrap_or("unknown"),
                self.drafted_type.as_deref().unwrap_or("unknown")
            ));
        }
        if self.required_differs() {
            parts.push(format!(
                "source required {} differs from drafted required {}",
                self.source_required, self.drafted_required
            ));
        }
        format!(
            "schema {} property {}: {}",
            self.schema,
            self.property,
            parts.join("; ")
        )
    }
}

/// Deterministically compare a drafted schema's properties with adapter
/// property metadata keyed by effective wire name.
///
/// Only top-level properties are compared. Properties absent from
/// `property_metadata` (for example a flattened external shape) are skipped.
/// For properties whose metadata carries a named `type_name`
/// (custom/unknown/generic types), only the type diff is skipped; requiredness
/// is still compared and reported as a `required` mismatch. Results follow the
/// properties map's deterministic key order.
#[must_use]
pub fn derive_type_mismatches(
    schema: &str,
    properties: &BTreeMap<String, PropertyDraft>,
    property_metadata: &BTreeMap<String, AdapterProperty>,
) -> Vec<TypeMismatch> {
    let properties_pointer = append_token(&schema_pointer(schema), "properties");
    let mut mismatches = Vec::new();
    for (wire_name, draft) in properties {
        let Some(source) = property_metadata.get(wire_name) else {
            continue;
        };
        // Named/generic references are unknown to the static type mapping:
        // skip only the type diff and still compare requiredness.
        let type_known = source.type_name.is_none();
        let type_differs = type_known && source.schema_type != draft.schema_type;
        let required_differs = source.required != draft.required;
        if !type_differs && !required_differs {
            continue;
        }
        let (source_type, drafted_type) = if type_known {
            (
                Some(source.schema_type.as_str().to_owned()),
                Some(draft.schema_type.as_str().to_owned()),
            )
        } else {
            (None, None)
        };
        mismatches.push(TypeMismatch {
            schema: schema.to_owned(),
            property: wire_name.clone(),
            pointer: append_token(&properties_pointer, wire_name),
            source_type,
            drafted_type,
            source_required: source.required,
            drafted_required: draft.required,
        });
    }
    mismatches
}

/// Read-only type-mismatch section of [`crate::app::Report`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TypeMismatchReport {
    /// Total mismatches across stored verified schema fragments.
    pub total: usize,
    /// Mismatch counts keyed by schema name (deterministic order).
    pub by_schema: BTreeMap<String, usize>,
    /// Mismatch counts keyed by kind: `type`, `required`, or
    /// `type_and_required`.
    pub by_kind: BTreeMap<String, usize>,
    /// Bounded, deterministically ordered mismatch examples.
    #[serde(default)]
    pub examples: Vec<TypeMismatch>,
}

impl TypeMismatchReport {
    /// Build a deterministic report from derived mismatches.
    #[must_use]
    pub fn from_mismatches(mut mismatches: Vec<TypeMismatch>) -> Self {
        mismatches.sort_by(|left, right| {
            left.schema
                .cmp(&right.schema)
                .then_with(|| left.property.cmp(&right.property))
        });
        let mut by_schema = BTreeMap::new();
        let mut by_kind = BTreeMap::new();
        for mismatch in &mismatches {
            *by_schema.entry(mismatch.schema.clone()).or_default() += 1;
            *by_kind.entry(mismatch.kind().to_owned()).or_default() += 1;
        }
        let total = mismatches.len();
        mismatches.truncate(MAX_TYPE_MISMATCH_EXAMPLES);
        Self {
            total,
            by_schema,
            by_kind,
            examples: mismatches,
        }
    }
}

#[cfg(test)]
mod tests;
