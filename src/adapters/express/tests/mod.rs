mod exclusions_and_anchors;
mod mounts_and_factories;
mod routes;
mod schemas_and_handlers;

use super::*;
use crate::adapters::AdapterRegistry;
use crate::app::App;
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
    ExpressAdapter
        .discover(repo, includes)
        .expect("discover fixture")
}

fn discover_options(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> AdapterDiscovery {
    ExpressAdapter
        .discover_with_options(repo, includes, options)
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
    let citation = route.operation_citation.clone();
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
    for schema in &discovery.schemas {
        assert_citation_matches(repo, &schema.declaration_span);
        for span in schema.property_spans.values() {
            assert_citation_matches(repo, span);
        }
    }
}

const SIMPLE_APP: &str = r#"const express = require('express');
const app = express();

function health(req, res) {
  res.json({ ok: true });
}

const createUser = async (req, res) => {
  res.status(201).json({ id: 1 });
};

async function listUsers(req, res) {
  res.json([]);
}

app.get('/health', health);
app.post('/users', createUser);
app.get('/users', listUsers);
"#;
