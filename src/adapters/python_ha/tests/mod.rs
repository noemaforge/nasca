mod anchors_and_handlers;
mod routes;
mod schemas;
mod views_and_urls;

use super::*;
use crate::core::discovery::DiscoverySource;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;
use crate::io::citation_reader::{AnchorRules, AnchorTarget, CitationReader, ElementRequest};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn write_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().expect("tempdir");
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture");
    }
    let root = dir.path().to_path_buf();
    (dir, root)
}

fn discover(repo: &Path, includes: &[GlobPattern]) -> AdapterDiscovery {
    PythonHaAdapter
        .discover(repo, includes)
        .expect("discover fixture")
}

fn find_route<'a>(discovery: &'a AdapterDiscovery, method: Method, path: &str) -> &'a AdapterRoute {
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

fn find_exclusion<'a>(
    discovery: &'a AdapterDiscovery,
    method: Method,
    path: &str,
) -> &'a AdapterExclusion {
    discovery
        .exclusions
        .iter()
        .find(|exclusion| exclusion.method == method && exclusion.path == path)
        .unwrap_or_else(|| {
            let found: Vec<String> = discovery
                .exclusions
                .iter()
                .map(|exclusion| {
                    format!(
                        "{} {} ({})",
                        exclusion.method.as_str(),
                        exclusion.path,
                        exclusion.reason
                    )
                })
                .collect();
            panic!(
                "missing exclusion {} {path}; found {found:?}",
                method.as_str()
            )
        })
}

fn assert_citation_matches(repo: &Path, citation: &Citation) {
    let content = fs::read_to_string(repo.join(&citation.file)).expect("read cited file");
    let lines: Vec<&str> = content
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .collect();
    let start = citation.start_line as usize;
    let end = citation.end_line as usize;
    assert!(start >= 1, "start_line must be 1-based: {citation:?}");
    assert!(end >= start, "end_line < start_line: {citation:?}");
    assert!(
        end - start <= MAX_SPAN_LINE_DIFF as usize,
        "span exceeds cap: {citation:?}"
    );
    assert!(end <= lines.len(), "span beyond file: {citation:?}");
    let expected = lines[start - 1..end].join("\n");
    assert_eq!(
        citation.snippet, expected,
        "snippet must match source lines exactly: {citation:?}"
    );
}

fn assert_operation_citation_passes_gate(repo: &Path, route: &AdapterRoute) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    let citation = crate::io::citation_reader::Citation {
        file: route.operation_citation.file.clone(),
        start_line: route.operation_citation.start_line,
        end_line: route.operation_citation.end_line,
        snippet: route.operation_citation.snippet.clone(),
    };
    let request = ElementRequest::new(
        route.task_id(),
        ElementKind::Operation,
        "/paths",
        SourceKind::LlmDraft,
        citation,
        AnchorTarget::operation(route.method.as_str(), &route.path),
    );
    let result = reader.verify_element_citation(&request, &rules);
    assert!(
        result.is_kept(),
        "operation citation must pass gate for {} {}: {result:?}",
        route.method.as_str(),
        route.path
    );
}

fn assert_all_citations(repo: &Path, discovery: &AdapterDiscovery) {
    for route in &discovery.routes {
        assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
        assert_citation_matches(repo, &route.operation_citation);
        assert_citation_matches(repo, &route.handler_citation);
        assert_operation_citation_passes_gate(repo, route);
    }
}

const API_VIEW: &str = r#"from aiohttp import web

from homeassistant.components.http import HomeAssistantView


class ApiStatusView(HomeAssistantView):
    url = "/api/"
    name = "api:status"

    async def get(self, request):
        return self.json({"message": "ok"})

    async def post(self, request):
        return self.json({"message": "posted"})
"#;
