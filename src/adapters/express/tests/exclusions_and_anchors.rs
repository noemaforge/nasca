use super::super::*;
use super::*;
use crate::adapters::AdapterAnchorRules;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;
use crate::io::citation_reader::{AnchorTarget, CitationReader, ElementRequest};

#[test]
fn test_code_is_excluded_by_default_and_included_on_option() {
    let production = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/prod', h);
"#;
    let test_file = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/from-test', h);
"#;
    let spec_file = r#"import express from 'express';
const app = express();
function h(req: any, res: any) { res.json({}); }
app.post('/from-spec', h);
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", production),
        ("tests/app.test.js", test_file),
        ("src/app.spec.ts", spec_file),
        ("__tests__/extra.js", test_file),
    ]);

    let default = discover(&repo, &[]);
    assert_eq!(default.routes.len(), 1);
    find_route(&default, Method::Get, "/prod");
    let test_paths: Vec<(&str, &str)> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.is_test_code())
        .map(|exclusion| (exclusion.path.as_str(), exclusion.reason.as_str()))
        .collect();
    assert_eq!(
        test_paths,
        [
            ("__tests__/extra.js", "test_code"),
            ("src/app.spec.ts", "test_code"),
            ("tests/app.test.js", "test_code"),
        ]
    );

    let with_tests = discover_options(&repo, &[], DiscoverOptions::new().with_include_tests(true));
    find_route(&with_tests, Method::Get, "/prod");
    find_route(&with_tests, Method::Get, "/from-test");
    find_route(&with_tests, Method::Post, "/from-spec");
    assert!(
        with_tests
            .exclusions
            .iter()
            .all(|exclusion| !exclusion.is_test_code())
    );
}

#[test]
fn skips_dependency_build_and_hidden_directories() {
    let app = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/ok', h);
"#;
    let fake = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/fake', h);
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", app),
        ("node_modules/pkg/index.js", fake),
        ("dist/index.js", fake),
        ("build/index.js", fake),
        ("coverage/index.js", fake),
        ("vendor/index.js", fake),
        (".hidden/index.js", fake),
        ("__mocks__/index.js", fake),
    ]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1);
    find_route(&discovery, Method::Get, "/ok");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn dedupes_routes_and_exclusions_deterministically() {
    let a = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/same', h);
app.get(`/dyn/${id}`, h);
"#;
    let b = r#"const express = require('express');
const app = express();
function h(req, res) { res.json({}); }
app.get('/same', h);
app.get('/other', h);
app.get(`/dyn-b/${id}`, h);
"#;
    let (_dir, repo) = write_repo(&[("src/a.js", a), ("src/b.js", b)]);
    let first = discover(&repo, &[]);
    let second = discover(&repo, &[]);
    assert_eq!(first, second);
    assert_eq!(first.routes.len(), 2);
    assert_eq!(
        first
            .routes
            .iter()
            .map(|route| route.path.as_str())
            .collect::<Vec<_>>(),
        ["/same", "/other"]
    );
    let same = find_route(&first, Method::Get, "/same");
    assert_eq!(same.operation_citation.file, "src/a.js");
    assert_eq!(
        first
            .routes
            .iter()
            .filter(|route| route.path == "/same")
            .count(),
        1
    );
    let dynamic_count = first
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "dynamic_url")
        .count();
    assert_eq!(dynamic_count, 1);
}

#[test]
fn status_symbols_and_implicit_markers_integrate_with_anchor_rules() {
    assert!(ExpressAdapter.status_symbols(404).is_empty());
    assert_eq!(
        ExpressAdapter.implicit_ok_markers(),
        [
            "res.json(",
            "res.send(",
            "res.status(200)",
            "res.end(",
            "res.sendStatus(200)"
        ]
    );
    let source = r#"const express = require('express');
const app = express();
function handler(req, res) {
  if (!req.ok) res.status(404).json({ error: 'missing' });
  res.status(201).json({ ok: true });
}
function ok(req, res) {
  res.json({ ok: true });
}
app.post('/items', handler);
app.get('/ok', ok);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let registry = AdapterRegistry::with_builtin_adapters();
    let detected = registry.detected_anchor_rules(&repo);
    assert!(detected.implicit_ok_markers().contains(&"res.json("));
    let reader = CitationReader::new(&repo).expect("reader");
    let rules = detected.rules();

    let status_404 = ElementRequest::new(
        "route:POST /items",
        ElementKind::StatusCode,
        "/responses/404",
        SourceKind::LlmDraft,
        Citation {
            file: "src/app.js".to_owned(),
            start_line: 4,
            end_line: 4,
            snippet: "  if (!req.ok) res.status(404).json({ error: 'missing' });".to_owned(),
        },
        AnchorTarget::status_code(404),
    );
    assert!(
        reader
            .verify_element_citation(&status_404, &rules)
            .is_kept(),
        "numeric 404 must anchor"
    );
    let status_200_marker = ElementRequest::new(
        "route:GET /ok",
        ElementKind::StatusCode,
        "/responses/200",
        SourceKind::LlmDraft,
        Citation {
            file: "src/app.js".to_owned(),
            start_line: 8,
            end_line: 8,
            snippet: "  res.json({ ok: true });".to_owned(),
        },
        AnchorTarget::status_code(200),
    );
    assert!(
        reader
            .verify_element_citation(&status_200_marker, &rules)
            .is_kept(),
        "res.json( marker must anchor implicit 200"
    );
    let bound = AdapterAnchorRules::new(&ExpressAdapter);
    assert!(bound.status_symbols(404).is_empty());
}
