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

fn property(nullable: bool) -> PropertyDraft {
    PropertyDraft {
        constraints: crate::core::fragment::Constraints::default(),
        pattern: None,
        schema_type: SchemaType::String,
        format: None,
        schema_ref: None,
        required: true,
        nullable,
        citation: citation(),
        description: None,
        properties: BTreeMap::new(),
        items: None,
    }
}

fn finding(kind: SemanticCheckKind, pointer: &str) -> SemanticFinding {
    SemanticFinding::new(
        kind,
        Confidence::Error,
        "schema:S",
        "S",
        pointer.to_owned(),
        "requestField",
        "detail".to_owned(),
    )
}

#[test]
fn kind_codes_are_kebab_case_and_roundtrip() {
    for kind in SemanticCheckKind::ALL {
        let code = kind.as_str();
        assert!(code.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-'));
        let json = serde_json::to_string(&kind).expect("serialize kind");
        assert_eq!(json, format!("\"{code}\""));
        let decoded: SemanticCheckKind = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, kind);
    }
}

#[test]
fn report_groups_by_kind_and_task_and_bounds_examples() {
    let findings: Vec<SemanticFinding> = (0..MAX_SEMANTIC_FINDING_EXAMPLES + 3)
        .map(|index| {
            finding(
                if index % 2 == 0 {
                    SemanticCheckKind::RenameMismatch
                } else {
                    SemanticCheckKind::NullabilityMismatch
                },
                &format!("/components/schemas/S/properties/p{index:03}"),
            )
        })
        .collect();
    let report = SemanticFindingReport::from_findings(findings);
    assert_eq!(report.total, MAX_SEMANTIC_FINDING_EXAMPLES + 3);
    assert_eq!(report.examples.len(), MAX_SEMANTIC_FINDING_EXAMPLES);
    assert_eq!(
        report.by_kind.get(FINDING_RENAME_MISMATCH).copied(),
        Some(27)
    );
    assert_eq!(
        report.by_kind.get(FINDING_NULLABILITY_MISMATCH).copied(),
        Some(26)
    );
    assert_eq!(report.by_task.get("schema:S").copied(), Some(53));
}

#[test]
fn normalization_is_deterministic_and_deduplicates() {
    let mut first = vec![
        finding(SemanticCheckKind::StatusCodeMismatch, "/b"),
        finding(SemanticCheckKind::NullabilityMismatch, "/a"),
        finding(SemanticCheckKind::StatusCodeMismatch, "/b"),
    ];
    let mut second = first.clone();
    normalize_semantic_findings(&mut first);
    normalize_semantic_findings(&mut second);
    assert_eq!(first, second);
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].kind, SemanticCheckKind::NullabilityMismatch);
}

#[test]
fn nullable_pointers_cover_schema_nested_and_items() {
    let schema = SchemaFragment {
        constraints: crate::core::fragment::Constraints::default(),
        schema_type: crate::core::fragment::SchemaType::Object,
        task_id: "schema:S".to_owned(),
        name: "S".to_owned(),
        source_kind: crate::core::citation::SourceKind::DeterministicStatic,
        citation: citation(),
        description: None,
        properties: BTreeMap::from([
            ("plain".to_owned(), property(false)),
            (
                "maybe".to_owned(),
                PropertyDraft {
                    properties: BTreeMap::from([("inner".to_owned(), property(true))]),
                    ..property(true)
                },
            ),
            (
                "list".to_owned(),
                PropertyDraft {
                    schema_type: SchemaType::Array,
                    format: None,
                    schema_ref: None,
                    items: Some(Box::new(property(true))),
                    ..property(false)
                },
            ),
        ]),
    };
    let pointers = collect_nullable_pointers(&[schema], &[]);
    assert!(pointers.contains("/components/schemas/S/properties/maybe"));
    assert!(pointers.contains("/components/schemas/S/properties/maybe/properties/inner"));
    assert!(pointers.contains("/components/schemas/S/properties/list/items"));
    assert!(!pointers.contains("/components/schemas/S/properties/plain"));
}
