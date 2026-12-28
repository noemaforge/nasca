use super::*;

fn citation() -> Citation {
    Citation {
        file: "src/domain.rs".to_owned(),
        start_line: 10,
        end_line: 12,
        snippet: "pub struct RunSummary {\n    pub id: String,\n}".to_owned(),
    }
}

#[test]
fn kind_spellings_roundtrip() {
    for kind in DependencyKind::ALL {
        assert_eq!(DependencyKind::parse(kind.as_str()), Some(kind));
    }
    assert_eq!(DependencyKind::parse("TypeDefinition"), None);
    assert_eq!(DependencyKind::parse(""), None);
    assert_eq!(
        DependencyKind::ALL.map(DependencyKind::as_str),
        ["type_definition", "helper", "impl", "schema_ref", "module"]
    );
}

#[test]
fn from_citation_roundtrips_the_citation() {
    let dependency = Dependency::from_citation(
        DependencyKind::TypeDefinition,
        Some("RunSummary".into()),
        &citation(),
    );
    assert_eq!(dependency.span(), Some((10, 12)));
    assert_eq!(dependency.citation(), Some(citation()));
    assert_eq!(dependency.name.as_deref(), Some("RunSummary"));
    assert!(dependency.is_valid());
}

#[test]
fn file_only_dependency_is_valid_and_citationless() {
    let dependency = Dependency::file_only(
        "src/router.rs",
        DependencyKind::Module,
        Some("router".into()),
    );
    assert_eq!(dependency.span(), None);
    assert_eq!(dependency.citation(), None);
    assert!(dependency.is_valid());
}

#[test]
fn invalid_ranges_are_rejected() {
    let mut dependency = Dependency::from_citation(DependencyKind::Helper, None, &citation());
    dependency.start_line = Some(0);
    assert!(!dependency.is_valid());

    let mut dependency = Dependency::from_citation(DependencyKind::Helper, None, &citation());
    dependency.end_line = Some(5);
    assert!(!dependency.is_valid());

    let mut dependency = Dependency::from_citation(DependencyKind::Helper, None, &citation());
    dependency.start_line = None;
    assert!(!dependency.is_valid(), "half a range is invalid");

    let mut dependency = Dependency::from_citation(DependencyKind::Helper, None, &citation());
    dependency.file = "  ".to_owned();
    assert!(!dependency.is_valid());
}

#[test]
fn serde_omits_empty_optional_fields() {
    let dependency = Dependency::file_only("src/lib.rs", DependencyKind::Module, None);
    let json = serde_json::to_value(&dependency).expect("serialize");
    assert_eq!(
        json,
        serde_json::json!({"file": "src/lib.rs", "kind": "module"})
    );
    let parsed: Dependency = serde_json::from_value(json).expect("deserialize");
    assert_eq!(parsed, dependency);
}

#[test]
fn status_default_is_unknown_and_spellings_are_stable() {
    assert_eq!(DependencyStatus::default(), DependencyStatus::Unknown);
    assert_eq!(DependencyStatus::Known.as_str(), "known");
    assert_eq!(DependencyStatus::Unknown.as_str(), "unknown");
    assert_eq!(
        serde_json::to_value(DependencyStatus::Known).expect("serialize"),
        serde_json::json!("known")
    );
}
