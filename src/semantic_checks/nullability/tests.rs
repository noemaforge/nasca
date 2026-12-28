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
