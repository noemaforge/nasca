use super::super::*;
use super::*;
use std::path::Path;

#[test]
fn detects_express_package_and_js_sources() {
    let (_dir, pkg) = write_repo(&[(
        "package.json",
        "{\"dependencies\":{\"express\":\"^4.18.0\"}}\n",
    )]);
    assert!(ExpressAdapter.detect(&pkg));

    let (_dir, types_pkg) = write_repo(&[(
        "package.json",
        "{\"devDependencies\":{\"@types/express\":\"^4.17.21\"}}\n",
    )]);
    assert!(ExpressAdapter.detect(&types_pkg));

    let (_dir, js_require) = write_repo(&[(
        "src/app.js",
        "const express = require('express');\nconst app = express();\n",
    )]);
    assert!(ExpressAdapter.detect(&js_require));

    let (_dir, ts_import) = write_repo(&[(
        "src/app.ts",
        "import express from 'express';\nconst app = express();\n",
    )]);
    assert!(ExpressAdapter.detect(&ts_import));

    let (_dir, factory_route) = write_repo(&[(
        "server.js",
        "const app = express();\napp.get('/health', handler);\n",
    )]);
    assert!(ExpressAdapter.detect(&factory_route));

    let (_dir, plain_js) = write_repo(&[("src/util.js", "console.log('hello');\n")]);
    assert!(!ExpressAdapter.detect(&plain_js));

    let (_dir, comment_only) = write_repo(&[(
        "src/comment.js",
        "// require('express')\n// app.get('/fake', h);\n",
    )]);
    assert!(!ExpressAdapter.detect(&comment_only));

    assert!(!ExpressAdapter.detect(Path::new("/nonexistent/nasca-express")));
}

#[test]
fn discovers_simple_routes_and_resolves_handlers() {
    let (_dir, repo) = write_repo(&[("src/app.js", SIMPLE_APP)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 3, "{:?}", discovery.routes);
    assert!(discovery.schemas.is_empty());
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );

    let health = find_route(&discovery, Method::Get, "/health");
    assert_eq!(health.transport, Transport::Http);
    assert!(health.handler_citation.snippet.contains("function health"));
    assert!(
        health
            .handler_citation
            .snippet
            .contains("res.json({ ok: true });")
            || health.handler_citation.snippet.contains("function health")
    );

    let create = find_route(&discovery, Method::Post, "/users");
    assert!(create.handler_citation.snippet.contains("const createUser"));
    let list = find_route(&discovery, Method::Get, "/users");
    assert!(
        list.handler_citation
            .snippet
            .contains("async function listUsers")
    );

    assert_all_citations(&repo, &discovery);
    assert!(
        health
            .operation_citation
            .snippet
            .contains("app.get('/health', health)")
    );
}

#[test]
fn mounts_same_file_routers_with_nested_prefixes_and_no_prefix() {
    let source = r#"const express = require('express');
const app = express();
const api = express.Router();
const v1 = express.Router();
const books = express.Router();
const shared = express.Router();

function listBooks(req, res) { res.json([]); }
function ping(req, res) { res.json({ ok: true }); }
function health(req, res) { res.json({ ok: true }); }

books.get('/all', listBooks);
v1.get('/books', listBooks);
api.use('/v1', v1);
shared.get('/ping', ping);
app.get('/health', health);
app.use('/api', api);
app.use(books);
app.use('/a', shared);
app.use('/b', shared);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);

    find_route(&discovery, Method::Get, "/api/v1/books");
    find_route(&discovery, Method::Get, "/all");
    find_route(&discovery, Method::Get, "/a/ping");
    find_route(&discovery, Method::Get, "/b/ping");
    find_route(&discovery, Method::Get, "/health");
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn supports_chained_routes_and_all_methods() {
    let source = r#"const express = require('express');
const app = express();

function listBooks(req, res) { res.json([]); }
function createBook(req, res) { res.status(201).json({}); }
function anyHandler(req, res) { res.json({ ok: true }); }

app.route('/books').get(listBooks).post(createBook);
app.all('/any', anyHandler);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);

    find_route(&discovery, Method::Get, "/books");
    find_route(&discovery, Method::Post, "/books");
    for method in METHOD_ORDER {
        find_route(&discovery, method, "/any");
    }
    assert_eq!(discovery.routes.len(), 9);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn comments_strings_templates_and_regex_paths_are_safe() {
    let source = r#"const express = require('express');
const app = express();

/* app.get('/block-fake', handler); */
// app.post('/line-fake', handler);
const s = "app.get('/string-fake', handler)";
const t = `app.put('/template-fake', handler)`;
const re = /https?:\/\/example\.com/;
const routeRegex = /app\.delete\('\/regex-fake', handler\)/;
if (x) /secretField/.test(y);
if (x) {} /404/.test(y);
const division = a++ / b; // app.get('/division-comment-fake', handler)
const r = /a/;// app.get('/slash-comment-fake', handler)
const s = /a/ /* app.get('/block-comment-fake', handler) */
const multiplied = /a/*2;

function handler(req, res) { res.json({}); }

app.get(`/users/${id}`, handler);
app.get(/^\/regex\/\d+$/, handler);
app.get('/real', handler);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);

    assert_eq!(discovery.routes.len(), 1);
    find_route(&discovery, Method::Get, "/real");
    let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(dynamic.reason, "dynamic_url");
    let unsupported = find_exclusion(&discovery, Method::Get, UNSUPPORTED_PATH);
    assert_eq!(unsupported.reason, "unsupported_path");
    for fake in [
        "/block-fake",
        "/line-fake",
        "/string-fake",
        "/template-fake",
        "/regex-fake",
        "/division-comment-fake",
        "/slash-comment-fake",
        "/block-comment-fake",
    ] {
        assert!(
            discovery.routes.iter().all(|route| route.path != fake),
            "fake route {fake} must not be discovered"
        );
    }
    assert_all_citations(&repo, &discovery);
}

#[test]
fn mounted_sub_app_does_not_emit_unprefixed_root_routes() {
    let source = r#"const express = require('express');
const app = express();
const subApp = express();
function inside(req, res) { res.json({}); }
subApp.get('/inside', inside);
app.use('/sub', subApp);
app.get('/root', inside);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 2, "{:?}", discovery.routes);
    find_route(&discovery, Method::Get, "/sub/inside");
    find_route(&discovery, Method::Get, "/root");
    assert!(
        discovery.routes.iter().all(|route| route.path != "/inside"),
        "mounted sub-app emitted unprefixed route: {:?}",
        discovery.routes
    );
    assert_all_citations(&repo, &discovery);
}

#[test]
fn invalid_static_mount_prefix_is_invalid_url_distinct_from_regex_mount() {
    let source = r#"const express = require('express');
const app = express();
const router = express.Router();
const rx = express.Router();
function h(req, res) { res.json({}); }
router.get('/x', h);
rx.get('/y', h);
app.use('api', router);
app.use(/^\/rx/, rx);
"#;
    let (_dir, repo) = write_repo(&[("src/app.js", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let invalid = find_exclusion(&discovery, Method::Get, INVALID_PATH);
    assert_eq!(invalid.reason, "invalid_url");
    let unsupported = find_exclusion(&discovery, Method::Get, UNSUPPORTED_PATH);
    assert_eq!(unsupported.reason, "unsupported_path");
    assert_ne!(INVALID_PATH, UNSUPPORTED_PATH);
    assert!(discovery.exclusions.iter().all(
        |exclusion| exclusion.reason == "invalid_url" || exclusion.reason == "unsupported_path"
    ));
}

#[test]
fn route_with_operation_span_over_cap_is_excluded() {
    let filler = "\n".repeat(20);
    let source = format!(
        "const express = require('express');\nconst app = express();\napp.get(\n{filler}  '/late',\n  handler\n);\nfunction handler(req, res) {{ res.json({{}}); }}\n"
    );
    let (_dir, repo) = write_repo(&[("src/app.js", &source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty());
    let excluded = find_exclusion(&discovery, Method::Get, "/late");
    assert_eq!(excluded.reason, "operation_citation_exceeds_span_cap");
}

#[test]
fn module_extension_resolution_prefers_javascript() {
    // Node order: an extensionless require prefers `.js` over `.ts`.
    let app = r#"const express = require('express');
const app = express();
app.use('/m', require('./routes'));
"#;
    let js = r#"const express = require('express');
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/from-js', h);
module.exports = router;
"#;
    let ts = r#"import express from 'express';
const router = express.Router();
function h(req, res) { res.json({}); }
router.get('/from-ts', h);
export default router;
"#;
    let (_dir, repo) = write_repo(&[
        ("src/app.js", app),
        ("src/routes.js", js),
        ("src/routes.ts", ts),
    ]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/m/from-js");
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/from-ts"),
        "the .ts sibling must not win: {:?}",
        discovery.routes
    );
}
