//! Regression tests for issue #160 (python-ha adapter), found by full-source
//! ingest of home-assistant/core @ 09fa2d5:
//!
//! 1. `CalendarEvent` was parked as unreachable because handler annotations
//!    were framework types (`web.Request`/`web.Response`) and payload types
//!    returned through list/Optional wrappers or typed helper calls were not
//!    followed.
//! 2. `probatio.Schema` helpers were not discovered (only `vol.Schema` was).
//! 3. `/api/states/{entity_id}` emitted GET only; POST/DELETE were excluded by
//!    the span cap even though the source registers all three methods.
//! 4. Constant-URL views (`url = URL_API*`) collapsed into a single
//!    `dynamic_url` exclusion instead of resolving to concrete paths.

use std::path::Path;

use nasca::adapters::{AdapterDiscovery, FrameworkAdapter, PythonHaAdapter};
use nasca::core::discovery::Method;
use nasca::core::fragment::SourceKind;
use nasca::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, CitationReader, ElementRequest,
    operation_anchor_matches_template,
};

pub(super) use crate::harness::write_repo;

pub(super) fn discover(repo: &Path) -> AdapterDiscovery {
    PythonHaAdapter
        .discover(repo, &[])
        .expect("discover python-ha fixture")
}

pub(super) fn find_route<'a>(
    discovery: &'a AdapterDiscovery,
    method: Method,
    path: &str,
) -> &'a nasca::adapters::AdapterRoute {
    discovery
        .routes
        .iter()
        .find(|route| route.method == method && route.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .routes
                .iter()
                .map(|route| format!("{} {}", route.method.as_str(), route.path))
                .collect();
            panic!("missing route {} {path}; found {found:?}", method.as_str())
        })
}

pub(super) fn assert_operation_citations_pass_gate(repo: &Path, discovery: &AdapterDiscovery) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    for route in &discovery.routes {
        let request = ElementRequest::new(
            route.task_id(),
            nasca::core::evidence::ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            route.operation_citation.clone(),
            AnchorTarget::operation(route.method.as_str(), &route.path),
        );
        let result = reader.verify_element_citation(&request, &rules);
        assert!(
            result.is_kept(),
            "operation citation must pass gate for {} {}: {result:?}",
            route.method.as_str(),
            route.path
        );
        let predicate = |text: &str, language: AnchorLanguage| {
            operation_anchor_matches_template(text, route.method.as_str(), &route.path, language)
        };
        let portable = reader.verify_operation_citation_without_snippet(
            &route.operation_citation,
            route.method.as_str(),
            &route.path,
            Some(&predicate),
        );
        assert!(
            portable.passed(),
            "portable operation verification must pass for {} {}: {portable:?}",
            route.method.as_str(),
            route.path
        );
    }
}
