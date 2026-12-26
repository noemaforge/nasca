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
mod tests {
    use super::*;
    use crate::core::fragment::{Citation, SchemaType};

    fn citation() -> Citation {
        Citation {
            file: "src/lib.rs".to_owned(),
            start_line: 1,
            end_line: 1,
            snippet: "pub seed: u64,".to_owned(),
        }
    }

    fn property(schema_type: SchemaType, required: bool) -> PropertyDraft {
        PropertyDraft {
            constraints: crate::core::fragment::Constraints::default(),
            pattern: None,
            nullable: false,
            schema_type,
            format: None,
            schema_ref: None,
            required,
            citation: citation(),
            description: None,
            properties: BTreeMap::new(),
            items: None,
        }
    }

    fn metadata(
        rust_name: &str,
        wire_name: &str,
        schema_type: SchemaType,
        required: bool,
    ) -> AdapterProperty {
        AdapterProperty::new(rust_name, wire_name, schema_type, required)
    }

    fn schema_properties(entries: &[(&str, PropertyDraft)]) -> BTreeMap<String, PropertyDraft> {
        entries
            .iter()
            .map(|(name, prop)| ((*name).to_owned(), prop.clone()))
            .collect()
    }

    fn metadata_map(entries: &[(&str, AdapterProperty)]) -> BTreeMap<String, AdapterProperty> {
        entries
            .iter()
            .map(|(name, prop)| ((*name).to_owned(), prop.clone()))
            .collect()
    }

    #[test]
    fn u64_drafted_as_string_is_flagged() {
        let properties = schema_properties(&[("seed", property(SchemaType::String, true))]);
        let meta = metadata_map(&[("seed", metadata("seed", "seed", SchemaType::Integer, true))]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 1);
        let mismatch = &mismatches[0];
        assert_eq!(mismatch.schema, "RunSummary");
        assert_eq!(mismatch.property, "seed");
        assert_eq!(
            mismatch.pointer,
            "/components/schemas/RunSummary/properties/seed"
        );
        assert_eq!(mismatch.source_type.as_deref(), Some("integer"));
        assert_eq!(mismatch.drafted_type.as_deref(), Some("string"));
        assert!(mismatch.source_required);
        assert!(mismatch.drafted_required);
        assert_eq!(mismatch.kind(), "type");
        assert!(mismatch.detail().contains("source type integer"));
        assert!(mismatch.detail().contains("drafted type string"));
    }

    #[test]
    fn matching_type_and_requiredness_produce_no_finding() {
        let properties = schema_properties(&[
            ("seed", property(SchemaType::Integer, true)),
            ("note", property(SchemaType::String, false)),
        ]);
        let meta = metadata_map(&[
            ("seed", metadata("seed", "seed", SchemaType::Integer, true)),
            ("note", metadata("note", "note", SchemaType::String, false)),
        ]);
        assert!(derive_type_mismatches("RunSummary", &properties, &meta).is_empty());
    }

    #[test]
    fn required_only_mismatch_is_flagged_and_classified() {
        let properties = schema_properties(&[("maybe", property(SchemaType::Integer, true))]);
        let meta = metadata_map(&[(
            "maybe",
            metadata("maybe", "maybe", SchemaType::Integer, false),
        )]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 1);
        let mismatch = &mismatches[0];
        assert!(!mismatch.type_differs());
        assert!(mismatch.required_differs());
        assert_eq!(mismatch.kind(), "required");
        assert!(!mismatch.source_required);
        assert!(mismatch.drafted_required);
        assert!(mismatch.detail().contains("source required false"));
        assert!(mismatch.detail().contains("drafted required true"));
    }

    #[test]
    fn type_and_required_mismatch_is_classified() {
        let properties = schema_properties(&[("seed", property(SchemaType::String, false))]);
        let meta = metadata_map(&[("seed", metadata("seed", "seed", SchemaType::Integer, true))]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 1);
        assert_eq!(mismatches[0].kind(), "type_and_required");
    }

    #[test]
    fn named_generic_and_unknown_metadata_are_skipped() {
        let properties = schema_properties(&[
            ("wrapper", property(SchemaType::String, true)),
            ("flattened", property(SchemaType::String, true)),
            ("known", property(SchemaType::Integer, true)),
        ]);
        let meta = metadata_map(&[
            (
                "wrapper",
                metadata("wrapper", "wrapper", SchemaType::Object, true)
                    .with_type_name(Some("Wrapper".to_owned())),
            ),
            (
                "known",
                metadata("known", "known", SchemaType::Integer, true),
            ),
        ]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 0);
    }

    #[test]
    fn option_named_type_drafted_required_reports_required_only_mismatch() {
        let properties = schema_properties(&[("maybe", property(SchemaType::String, true))]);
        let meta = metadata_map(&[(
            "maybe",
            metadata("maybe", "maybe", SchemaType::Object, false)
                .with_type_name(Some("Payload".to_owned())),
        )]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 1);
        let mismatch = &mismatches[0];
        assert_eq!(mismatch.kind(), "required");
        assert!(!mismatch.type_differs());
        assert!(mismatch.required_differs());
        assert_eq!(mismatch.source_type, None);
        assert_eq!(mismatch.drafted_type, None);
        assert!(!mismatch.source_required);
        assert!(mismatch.drafted_required);
        assert_eq!(mismatch.expected(), "required=false");
        assert_eq!(mismatch.observed(), "required=true");
        assert!(mismatch.detail().contains("source required false"));
        assert!(mismatch.detail().contains("drafted required true"));
    }

    #[test]
    fn required_named_type_drafted_optional_reports_required_only_mismatch() {
        let properties = schema_properties(&[("payload", property(SchemaType::String, false))]);
        let meta = metadata_map(&[(
            "payload",
            metadata("payload", "payload", SchemaType::Object, true)
                .with_type_name(Some("Payload".to_owned())),
        )]);
        let mismatches = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(mismatches.len(), 1);
        let mismatch = &mismatches[0];
        assert_eq!(mismatch.kind(), "required");
        assert_eq!(mismatch.source_type, None);
        assert_eq!(mismatch.drafted_type, None);
        assert!(mismatch.source_required);
        assert!(!mismatch.drafted_required);
        assert_eq!(mismatch.expected(), "required=true");
        assert_eq!(mismatch.observed(), "required=false");
    }

    #[test]
    fn named_type_with_unknown_type_and_matching_requiredness_is_skipped() {
        let properties = schema_properties(&[("payload", property(SchemaType::String, true))]);
        let meta = metadata_map(&[(
            "payload",
            metadata("payload", "payload", SchemaType::Object, true)
                .with_type_name(Some("Payload".to_owned())),
        )]);
        assert!(derive_type_mismatches("RunSummary", &properties, &meta).is_empty());
    }

    #[test]
    fn comparison_uses_wire_names_and_reports_deterministically() {
        let properties = schema_properties(&[
            ("zeta", property(SchemaType::String, true)),
            ("alpha", property(SchemaType::Integer, true)),
        ]);
        let meta = metadata_map(&[
            (
                "alpha",
                metadata("alphaSeed", "alpha", SchemaType::String, true),
            ),
            (
                "zeta",
                metadata("zeta_count", "zeta", SchemaType::Boolean, true),
            ),
        ]);
        let first = derive_type_mismatches("RunSummary", &properties, &meta);
        let second = derive_type_mismatches("RunSummary", &properties, &meta);
        assert_eq!(first, second);
        let names: Vec<&str> = first.iter().map(|m| m.property.as_str()).collect();
        assert_eq!(names, vec!["alpha", "zeta"]);
    }

    #[test]
    fn report_groups_counts_and_bounds_examples() {
        let properties = schema_properties(&[("seed", property(SchemaType::String, true))]);
        let meta = metadata_map(&[("seed", metadata("seed", "seed", SchemaType::Integer, true))]);
        let mismatch = derive_type_mismatches("RunSummary", &properties, &meta)
            .into_iter()
            .next()
            .expect("mismatch");
        let report = TypeMismatchReport::from_mismatches(vec![mismatch]);
        assert_eq!(report.total, 1);
        assert_eq!(report.by_schema.get("RunSummary"), Some(&1));
        assert_eq!(report.by_kind.get("type"), Some(&1));
        assert_eq!(report.examples.len(), 1);

        let many: Vec<TypeMismatch> = (0..MAX_TYPE_MISMATCH_EXAMPLES + 5)
            .map(|index| TypeMismatch {
                schema: "S".to_owned(),
                property: format!("p{index:03}"),
                pointer: format!("/components/schemas/S/properties/p{index:03}"),
                source_type: Some("integer".to_owned()),
                drafted_type: Some("string".to_owned()),
                source_required: true,
                drafted_required: true,
            })
            .collect();
        let report = TypeMismatchReport::from_mismatches(many);
        assert_eq!(report.total, MAX_TYPE_MISMATCH_EXAMPLES + 5);
        assert_eq!(report.examples.len(), MAX_TYPE_MISMATCH_EXAMPLES);
        assert_eq!(
            report.by_schema.get("S"),
            Some(&(MAX_TYPE_MISMATCH_EXAMPLES + 5))
        );
    }
}
