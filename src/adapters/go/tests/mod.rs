mod constants_and_receivers;
mod exclusions_and_anchors;
mod handlers_and_schemas;
mod routes_and_mounts;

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

fn discover(repo: &Path) -> AdapterDiscovery {
    GoAdapter.discover(repo, &[]).expect("discover fixture")
}

fn discover_options(
    repo: &Path,
    includes: &[GlobPattern],
    options: DiscoverOptions,
) -> AdapterDiscovery {
    GoAdapter
        .discover_with_options(repo, includes, options)
        .expect("discover fixture")
}

fn find_route(discovery: &AdapterDiscovery, method: Method, path: &str) -> AdapterRoute {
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
        .clone()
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

fn route_paths(discovery: &AdapterDiscovery) -> Vec<String> {
    discovery
        .routes
        .iter()
        .map(|route| format!("{} {}", route.method.as_str(), route.path))
        .collect()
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

fn assert_all_citations(repo: &Path, discovery: &AdapterDiscovery) {
    for route in &discovery.routes {
        assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
        assert_citation_matches(repo, &route.operation_citation);
        assert_citation_matches(repo, &route.handler_citation);
        for span in route.nearby_schema_spans.values() {
            assert_citation_matches(repo, span);
        }
    }
    for schema in &discovery.schemas {
        assert_citation_matches(repo, &schema.declaration_span);
        for span in schema.property_spans.values() {
            assert_citation_matches(repo, span);
        }
    }
}

fn assert_operation_citations_pass_gate(repo: &Path, discovery: &AdapterDiscovery) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    for route in &discovery.routes {
        let request = ElementRequest::new(
            route.task_id(),
            ElementKind::Operation,
            "/paths",
            SourceKind::LlmDraft,
            route.operation_citation.clone(),
            AnchorTarget::operation(route.method.as_str(), &route.path),
        );
        let result = reader.verify_element_citation(&request, &rules);
        assert!(
            result.is_kept(),
            "operation citation must pass the gate for {} {}: {result:?}",
            route.method.as_str(),
            route.path
        );
    }
}

const NETHTTP_APP: &str = r#"package main

import "net/http"

func routes() {
    mux := http.NewServeMux()
    mux.HandleFunc("GET /users/{id}", getUser)
    mux.Handle("POST /users", createUser)
    mux.HandleFunc("/legacy", legacy)
    mux.HandleFunc("GET /files/{path...}", serveFile)
    mux.HandleFunc("GET example.com/hosted", hosted)
}

func getUser(w http.ResponseWriter, r *http.Request) {}
func createUser(w http.ResponseWriter, r *http.Request) {}
func legacy(w http.ResponseWriter, r *http.Request) {}
func serveFile(w http.ResponseWriter, r *http.Request) {}
func hosted(w http.ResponseWriter, r *http.Request) {}
"#;

const CHI_APP: &str = r#"package main

import "github.com/go-chi/chi/v5"

func routes() {
    r := chi.NewRouter()
    r.Get("/runs", listRuns)
    r.Post("/runs", createRun)
    r.Route("/items", func(r chi.Router) {
        r.Get("/{id}", getItem)
        r.Group(func(r chi.Router) {
            r.Delete("/{id}", deleteItem)
        })
    })
    r.With(paginate).Get("/page", page)
    r.Method("PUT", "/method", methodHandler)
    r.Handle("/handle", handleHandler)
}
"#;
