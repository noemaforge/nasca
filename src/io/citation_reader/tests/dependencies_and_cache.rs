use tempfile::tempdir;

use super::*;
use crate::core::citation::SourceKind;
use crate::core::evidence::ElementKind;

#[test]
fn verify_dependency_unchanged_relocated_and_stale() {
    use crate::core::dependency::{Dependency, DependencyKind};

    let source = "fn helper() {\n    let x = 1;\n}\n\nfn handler() {\n    helper();\n}\n";
    let (dir, reader) = repo_with_file("src/lib.rs", source);
    let dependency = Dependency {
        file: "src/lib.rs".to_owned(),
        start_line: Some(1),
        end_line: Some(3),
        kind: DependencyKind::Helper,
        name: Some("helper".to_owned()),
        snippet: Some("fn helper() {\n    let x = 1;\n}".to_owned()),
    };
    assert_eq!(
        reader.verify_dependency(&dependency),
        DependencyOutcome::Unchanged
    );

    // Moving the declaration down relocates instead of going stale.
    fs::write(
        dir.path().join("src/lib.rs"),
        format!("// inserted\n// inserted\n{source}"),
    )
    .expect("rewrite fixture");
    reader.clear_cache();
    let relocated = reader.verify_dependency(&dependency);
    let DependencyOutcome::Relocated(moved) = relocated else {
        panic!("expected relocation, got {relocated:?}");
    };
    assert_eq!(moved.span(), Some((3, 5)));
    assert_eq!(moved.snippet, dependency.snippet);
    assert_eq!(moved.kind, DependencyKind::Helper);

    // Changing the declaration content is stale, not a relocation.
    fs::write(
        dir.path().join("src/lib.rs"),
        "fn helper() {\n    let x = 2;\n}\n",
    )
    .expect("rewrite fixture");
    reader.clear_cache();
    assert!(matches!(
        reader.verify_dependency(&dependency),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::ContentMismatch,
            ..
        }
    ));

    // A duplicated snippet is ambiguous and fails closed: the recorded
    // span no longer matches, and two other positions do.
    fs::write(
        dir.path().join("src/lib.rs"),
        format!("// shifted\n{source}{source}"),
    )
    .expect("rewrite fixture");
    reader.clear_cache();
    assert!(matches!(
        reader.verify_dependency(&dependency),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::ContentMismatch,
            ..
        }
    ));

    // A missing file is reported as file-missing.
    fs::remove_file(dir.path().join("src/lib.rs")).expect("remove fixture");
    reader.clear_cache();
    assert!(matches!(
        reader.verify_dependency(&dependency),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::FileMissing,
            ..
        }
    ));
}
#[test]
fn verify_dependency_file_only_and_invalid_ranges() {
    use crate::core::dependency::{Dependency, DependencyKind};

    let (_dir, reader) = repo_with_file("src/router.rs", "Router::new()\n");
    let file_only = Dependency::file_only(
        "src/router.rs",
        DependencyKind::Module,
        Some("router".to_owned()),
    );
    assert_eq!(
        reader.verify_dependency(&file_only),
        DependencyOutcome::Unchanged
    );

    let mut invalid = file_only.clone();
    invalid.start_line = Some(4);
    invalid.end_line = Some(2);
    assert!(matches!(
        reader.verify_dependency(&invalid),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::RangeInvalid,
            ..
        }
    ));

    // A span beyond the file is range-invalid when no snippet is recorded.
    let mut beyond = file_only.clone();
    beyond.start_line = Some(9);
    beyond.end_line = Some(9);
    assert!(matches!(
        reader.verify_dependency(&beyond),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::RangeInvalid,
            ..
        }
    ));

    // An end_line beyond EOF is range-invalid even when the stored snippet
    // still matches the in-file prefix (review L3).
    let mut overrun = Dependency {
        file: "src/router.rs".to_owned(),
        start_line: Some(1),
        end_line: Some(4),
        kind: DependencyKind::Module,
        name: None,
        snippet: Some("Router::new()".to_owned()),
    };
    assert!(matches!(
        reader.verify_dependency(&overrun),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::RangeInvalid,
            ..
        }
    ));
    overrun.snippet = None;
    assert!(matches!(
        reader.verify_dependency(&overrun),
        DependencyOutcome::Stale {
            reason: DependencyStaleReason::RangeInvalid,
            ..
        }
    ));
}
#[test]
fn citation_reader_caches_normalized_lines_per_cited_path() {
    let (_dir, reader) = repo_with_file("main.rs", "fn handler() {\n    let x = 1;\n}\n");
    let citation = Citation {
        file: "main.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "fn handler() {".to_owned(),
    };
    assert!(reader.verify_citation(&citation, &|_| true).passed());
    assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);
    assert!(reader.verify_citation(&citation, &|_| true).passed());
    assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);
    let _ = reader.relocate_citation(&citation);
    let _ = reader.source_span_text(&citation);
    assert_eq!(
        reader.cache.lock().expect("cache lock").len(),
        1,
        "relocate/source_span must reuse the cached file"
    );
    let missing = Citation {
        file: "missing.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "x".to_owned(),
    };
    assert!(!reader.verify_citation(&missing, &|_| true).passed());
    assert_eq!(
        reader.cache.lock().expect("cache lock").len(),
        1,
        "missing files must not add cache entries"
    );
}
#[test]
fn citation_reader_cache_snapshot_invalidate_and_clear() {
    let (dir, reader) = repo_with_file("main.rs", "fn handler() {\n    let x = 1;\n}\n");
    let old = Citation {
        file: "main.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "fn handler() {".to_owned(),
    };
    let new = Citation {
        file: "main.rs".to_owned(),
        start_line: 1,
        end_line: 1,
        snippet: "fn changed() {".to_owned(),
    };
    assert!(reader.verify_citation(&old, &|_| true).passed());
    fs::write(
        dir.path().join("main.rs"),
        "fn changed() {\n    let x = 2;\n}\n",
    )
    .expect("rewrite fixture");

    // Cached snapshot semantics: the existing reader keeps the old bytes
    // until explicitly invalidated, and the miss is not cached.
    assert!(reader.verify_citation(&old, &|_| true).passed());
    assert!(!reader.verify_citation(&new, &|_| true).passed());
    assert_eq!(reader.cache.lock().expect("cache lock").len(), 1);

    reader.invalidate("main.rs");
    assert!(reader.cache.lock().expect("cache lock").is_empty());
    assert!(!reader.verify_citation(&old, &|_| true).passed());
    assert!(reader.verify_citation(&new, &|_| true).passed());

    // clear_cache also drops entries; a cloned reader keeps its own copy
    // of the cache until invalidated independently.
    let clone = reader.clone();
    fs::write(dir.path().join("main.rs"), "fn third() {\n}\n").expect("rewrite fixture");
    assert!(reader.verify_citation(&new, &|_| true).passed());
    assert!(clone.verify_citation(&new, &|_| true).passed());
    assert!(clone.verify_citation(&new, &|_| true).passed());
    reader.clear_cache();
    assert!(reader.cache.lock().expect("cache lock").is_empty());
    assert!(!reader.verify_citation(&new, &|_| true).passed());
    // The clone still has its independent snapshot.
    assert!(clone.verify_citation(&new, &|_| true).passed());
    clone.clear_cache();
    assert!(!clone.verify_citation(&new, &|_| true).passed());
}
#[test]
fn citation_reader_caches_python_const_maps_across_fallbacks() {
    let dir = tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("pkg")).expect("create package");
    fs::write(dir.path().join("pkg/__init__.py"), "").expect("write init");
    fs::write(
        dir.path().join("pkg/consts.py"),
        "API_PATH = \"/api/things\"\n",
    )
    .expect("write consts");
    let source = "from homeassistant.components.http import HomeAssistantView\nfrom .consts import API_PATH\n\n\nclass ThingsView(HomeAssistantView):\n    url = API_PATH\n\n    async def get(self, request):\n        return None\n\n    async def post(self, request):\n        return None\n";
    fs::write(dir.path().join("pkg/views.py"), source).expect("write views");
    let lines: Vec<&str> = source.lines().collect();
    let post_line = lines
        .iter()
        .position(|line| line.contains("async def post"))
        .expect("post handler") as u32
        + 1;
    let reader = CitationReader::new(dir.path()).expect("reader");
    let rules = AnchorRules::empty();
    let citation = cite(
        "pkg/views.py",
        post_line,
        post_line,
        "    async def post(self, request):",
    );
    let request = ElementRequest::new(
        "POST /api/things",
        ElementKind::Operation,
        "/paths",
        SourceKind::LlmDraft,
        citation.clone(),
        AnchorTarget::operation("POST", "/api/things"),
    );
    // Handler-only citations for a multi-method view rely on the
    // full-file Python const fallback; repeated checks over the same
    // cited file must reuse one cached const map.
    for _ in 0..5 {
        assert!(
            reader.verify_element_citation(&request, &rules).is_kept(),
            "post handler fallback must pass"
        );
    }
    assert_eq!(
        reader.python_const_resolution_count(),
        1,
        "const map must be resolved once per cited path"
    );
    // Invalidation drops the cached map and forces one fresh resolution.
    reader.invalidate("pkg/views.py");
    assert!(reader.verify_element_citation(&request, &rules).is_kept());
    assert_eq!(reader.python_const_resolution_count(), 2);
    // Portable verification shares the cached map.
    reader.clear_cache();
    let portable = reader.verify_operation_citation_without_snippet(
        &citation,
        "POST",
        "/api/things",
        Some(&|text: &str, language: AnchorLanguage| {
            operation_anchor_matches_template(text, "POST", "/api/things", language)
        }),
    );
    assert!(portable.passed(), "{portable:?}");
    assert!(reader.verify_element_citation(&request, &rules).is_kept());
    assert_eq!(reader.python_const_resolution_count(), 3);
}
