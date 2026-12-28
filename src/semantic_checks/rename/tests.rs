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
    let metadata = BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
    assert!(derive_rename_findings(&schema, &metadata).is_empty());
}

#[test]
fn declaration_name_instead_of_wire_name_is_flagged() {
    let schema = schema_fragment(vec![property("created_at", "pub created_at: String,")]);
    let metadata = BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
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
    let metadata = BTreeMap::from([("createdAt".to_owned(), metadata("created_at", "createdAt"))]);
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
