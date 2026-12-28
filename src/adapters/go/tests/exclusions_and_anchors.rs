use super::super::*;
use super::*;
use crate::adapters::AdapterAnchorRules;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;
use crate::io::citation_reader::{AnchorTarget, CitationReader, ElementRequest};
use std::fs;

#[test]
fn test_code_is_excluded_by_default_and_included_on_option() {
    let files = [
        (
            "main.go",
            "package main\n\nimport \"net/http\"\n\nfunc routes() {\n    http.HandleFunc(\"GET /real\", real)\n}\n",
        ),
        (
            "main_test.go",
            "package main\n\nimport \"net/http\"\n\nfunc testRoutes() {\n    http.HandleFunc(\"GET /test\", test)\n}\n",
        ),
        (
            "testdata/fixture.go",
            "package fixture\n\nimport \"net/http\"\n\nfunc fixture() {\n    http.HandleFunc(\"GET /fixture\", fixture)\n}\n",
        ),
    ];
    let (_dir, repo) = write_repo(&files);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /real"]);
    let excluded: Vec<&str> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(excluded, ["main_test.go", "testdata/fixture.go"]);

    let included = discover_options(
        &repo,
        &[],
        DiscoverOptions::default().with_include_tests(true),
    );
    assert_eq!(
        route_paths(&included),
        ["GET /real", "GET /test", "GET /fixture"]
    );
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code())
    );
}

#[test]
fn comments_and_string_literals_never_become_routes() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

// http.HandleFunc("GET /commented", h)
var doc = `http.HandleFunc("GET /raw", h)`

func routes() {
    s := "http.HandleFunc(\"GET /quoted\", h)"
    _ = s
    http.HandleFunc("GET /real", h)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /real"]);
}

#[test]
fn dynamic_and_invalid_paths_are_excluded() {
    let (_dir, repo) = write_repo(&[(
        "main.go",
        r#"package main

import "net/http"

func routes(path string) {
    http.HandleFunc("GET "+path, dynamicHandler)
    http.HandleFunc(path, variableHandler)
    http.HandleFunc("GET /ok", okHandler)
}
"#,
    )]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /ok"]);
    assert!(discovery.exclusions.iter().any(|exclusion| {
        exclusion.reason == REASON_DYNAMIC_URL && exclusion.path == DYNAMIC_PATH
    }));
}

#[test]
fn routes_dedupe_by_canonical_key_and_keep_file_order() {
    let (_dir, repo) = write_repo(&[
        (
            "a.go",
            "package main\n\nimport \"net/http\"\n\nfunc a() {\n    http.HandleFunc(\"GET /users/{id}\", h)\n    http.HandleFunc(\"GET /users/:id\", h)\n}\n",
        ),
        (
            "b.go",
            "package main\n\nimport \"net/http\"\n\nfunc b() {\n    http.HandleFunc(\"GET /users/{id}\", h)\n    http.HandleFunc(\"GET /health\", h)\n}\n",
        ),
    ]);
    let discovery = discover(&repo);
    assert_eq!(route_paths(&discovery), ["GET /users/{id}", "GET /health"]);
    let first = find_route(&discovery, Method::Get, "/users/{id}");
    assert_eq!(first.operation_citation.file, "a.go");
}

#[test]
fn include_globs_restrict_scanned_files() {
    let (_dir, repo) = write_repo(&[
        (
            "api/routes.go",
            "package api\n\nimport \"net/http\"\n\nfunc api() { http.HandleFunc(\"GET /api\", h) }\n",
        ),
        (
            "cmd/main.go",
            "package main\n\nimport \"net/http\"\n\nfunc main() { http.HandleFunc(\"GET /cmd\", h) }\n",
        ),
    ]);
    let includes = [GlobPattern::new("api/**")];
    let discovery = discover_options(&repo, &includes, DiscoverOptions::default());
    assert_eq!(route_paths(&discovery), ["GET /api"]);
}

#[test]
fn status_symbols_and_implicit_markers_cover_net_http() {
    assert_eq!(GoAdapter.status_symbols(404), ["http.StatusNotFound"]);
    assert_eq!(GoAdapter.status_symbols(200), ["http.StatusOK"]);
    assert_eq!(
        GoAdapter.status_symbols(413),
        ["http.StatusRequestEntityTooLarge"]
    );
    assert_eq!(GoAdapter.status_symbols(207), ["http.StatusMultiStatus"]);
    assert_eq!(GoAdapter.status_symbols(510), ["http.StatusNotExtended"]);
    // net/http has no constant for the reserved 306.
    assert!(GoAdapter.status_symbols(306).is_empty());
    assert!(GoAdapter.status_symbols(599).is_empty());
    let markers = GoAdapter.implicit_ok_markers();
    assert!(markers.contains(&"w.Write("));
    assert!(markers.contains(&"json.NewEncoder("));
}

#[test]
fn adapter_anchor_rules_anchor_go_status_and_identifier_citations() {
    let (_dir, repo) = write_repo(&[(
        "handler.go",
        r#"package main

import "net/http"

type UserResponse struct {
    ID string `json:"id"`
}

func handler(w http.ResponseWriter, r *http.Request) {
    w.WriteHeader(http.StatusNotFound)
}
"#,
    )]);
    let reader = CitationReader::new(&repo).expect("reader");
    let bound = AdapterAnchorRules::new(&GoAdapter);
    let rules = bound.rules();
    let lines: Vec<String> = fs::read_to_string(repo.join("handler.go"))
        .expect("read")
        .lines()
        .map(str::to_owned)
        .collect();
    let citation = |line: u32| Citation {
        file: "handler.go".to_owned(),
        start_line: line,
        end_line: line,
        snippet: lines[line as usize - 1].clone(),
    };
    let status = reader.verify_element_citation(
        &ElementRequest::new(
            "route:GET /x",
            ElementKind::StatusCode,
            "/responses/404",
            SourceKind::LlmDraft,
            citation(10),
            AnchorTarget::status_code(404),
        ),
        &rules,
    );
    assert!(status.is_kept(), "{status:?}");
    let ident = reader.verify_element_citation(
        &ElementRequest::new(
            "schema:UserResponse",
            ElementKind::RequestField,
            "/properties/id",
            SourceKind::LlmDraft,
            citation(6),
            AnchorTarget::identifier("ID"),
        ),
        &rules,
    );
    assert!(ident.is_kept(), "{ident:?}");
}
