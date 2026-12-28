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
