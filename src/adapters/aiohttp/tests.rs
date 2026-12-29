use std::fs;
use std::path::{Path, PathBuf};

use tempfile::tempdir;

use super::citations::{
    REASON_DYNAMIC_URL, REASON_HANDLER_SPAN_CAP, REASON_INVALID_URL, REASON_OPERATION_ANCHOR,
    REASON_UNSUPPORTED_PATH_TEMPLATE,
};
use super::*;
use crate::adapters::{
    AdapterAnchorRules, AdapterDiscovery, AdapterExclusion, AdapterRegistry, AdapterRoute,
    DiscoverOptions, FrameworkAdapter, GlobPattern,
};
use crate::core::discovery::{DiscoverySource, Method, Transport};
use crate::core::evidence::ElementKind;
use crate::core::fragment::{Citation, SchemaType, SourceKind};
use crate::io::citation_reader::{
    AnchorLanguage, AnchorRules, AnchorTarget, CitationReader, ElementRequest, MAX_SPAN_LINE_DIFF,
    operation_anchor_matches_in,
};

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
    AiohttpAdapter
        .discover(repo, includes)
        .expect("discover aiohttp fixture")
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
        "span exceeds 16-line cap: {citation:?}"
    );
    assert!(end <= lines.len(), "span beyond file: {citation:?}");
    let expected = lines[start - 1..end].join("\n");
    assert_eq!(
        citation.snippet, expected,
        "snippet must match source lines exactly: {citation:?}"
    );
}

fn assert_all_citations(repo: &Path, discovery: &AdapterDiscovery) {
    let reader = CitationReader::new(repo).expect("citation reader");
    let rules = AnchorRules::empty();
    for route in &discovery.routes {
        assert_eq!(route.discovery_source, DiscoverySource::AdapterStatic);
        assert_citation_matches(repo, &route.operation_citation);
        assert_citation_matches(repo, &route.handler_citation);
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
}

#[test]
fn detects_generic_aiohttp_web_and_defers_home_assistant() {
    let (_dir, empty) = write_repo(&[]);
    assert!(!AiohttpAdapter.detect(&empty));
    assert!(!AiohttpAdapter.detect(Path::new("/nonexistent/nasca-aiohttp")));

    let (_dir, client_only) = write_repo(&[(
        "client.py",
        "import aiohttp\n\nasync def fetch(url):\n    async with aiohttp.ClientSession() as s:\n        return await s.get(url)\n",
    )]);
    assert!(!AiohttpAdapter.detect(&client_only));

    let (_dir, web_import) = write_repo(&[(
        "app.py",
        "from aiohttp import web\n\napp = web.Application()\n",
    )]);
    assert!(AiohttpAdapter.detect(&web_import));
    assert_eq!(
        AdapterRegistry::with_builtin_adapters().detect_all(&web_import),
        ["python-aiohttp"]
    );

    let (_dir, submodule_import) = write_repo(&[(
        "app.py",
        "from aiohttp.web import Application, RouteTableDef\napp = Application()\n",
    )]);
    assert!(AiohttpAdapter.detect(&submodule_import));

    let (_dir, ha_pkg) = write_repo(&[(
        "homeassistant/components/api/views.py",
        "from aiohttp import web\n",
    )]);
    assert!(!AiohttpAdapter.detect(&ha_pkg));
    assert_eq!(
        AdapterRegistry::with_builtin_adapters().detect_all(&ha_pkg),
        ["python-ha"]
    );

    let (_dir, ha_imports) = write_repo(&[(
        "custom.py",
        "from aiohttp import web\nfrom homeassistant.components.http import HomeAssistantView\n",
    )]);
    assert!(!AiohttpAdapter.detect(&ha_imports));
    assert_eq!(
        AdapterRegistry::with_builtin_adapters().detect_all(&ha_imports),
        ["python-ha"]
    );
}

#[test]
fn discovers_router_add_methods_and_add_routes() {
    let source = r#"from aiohttp import web


async def health(request: web.Request) -> web.Response:
    return web.json_response({"ok": True})


async def create_item(request: web.Request) -> web.Response:
    return web.json_response({"created": True}, status=201)


async def update_item(request: web.Request) -> web.Response:
    return web.json_response({"updated": True})


async def patch_item(request: web.Request) -> web.Response:
    return web.json_response({"patched": True})


async def delete_item(request: web.Request) -> web.Response:
    return web.Response(status=204)


async def head_item(request: web.Request) -> web.Response:
    return web.Response(status=200)


async def options_item(request: web.Request) -> web.Response:
    return web.Response(status=200)


async def custom_route(request: web.Request) -> web.Response:
    return web.json_response({"custom": True})


def make_app() -> web.Application:
    app = web.Application()
    app.router.add_get("/health", health, name="health")
    app.router.add_post("/items", create_item)
    app.router.add_put("/items/{id:\d+}", update_item)
    app.router.add_patch("/items/{id}", patch_item)
    app.router.add_delete("/items/{id}", delete_item)
    app.router.add_head("/items/{id}", head_item)
    app.router.add_options("/items/{id}", options_item)
    app.router.add_route("POST", "/custom", custom_route)
    app.add_routes([
        web.get("/list-a", health),
        web.post("/list-b", create_item),
    ])
    return app
"#;
    let (_dir, repo) = write_repo(&[("server/app.py", source)]);
    let discovery = discover(&repo, &[]);

    let health = find_route(&discovery, Method::Get, "/health");
    assert_eq!(health.transport, Transport::Http);
    assert_eq!(health.view_name.as_deref(), Some("health"));
    assert!(
        health
            .handler_citation
            .snippet
            .contains("async def health(")
    );

    assert_eq!(
        find_route(&discovery, Method::Put, r"/items/{id:\d+}")
            .path_constraints
            .get("id")
            .map(String::as_str),
        Some(r"\d+")
    );
    find_route(&discovery, Method::Post, "/items");
    find_route(&discovery, Method::Patch, "/items/{id}");
    find_route(&discovery, Method::Delete, "/items/{id}");
    find_route(&discovery, Method::Head, "/items/{id}");
    find_route(&discovery, Method::Options, "/items/{id}");
    find_route(&discovery, Method::Post, "/custom");
    find_route(&discovery, Method::Get, "/list-a");
    find_route(&discovery, Method::Post, "/list-b");

    assert_all_citations(&repo, &discovery);
}

#[test]
fn discovers_route_table_def_decorators_and_stacked_routes() {
    let source = r#"from aiohttp import web

routes = web.RouteTableDef()


@routes.get("/users", name="list_users")
@routes.head("/users")
async def list_users(request: web.Request) -> web.Response:
    return web.json_response([])


@routes.post("/users")
async def create_user(request: web.Request) -> web.Response:
    return web.json_response({}, status=201)


@routes.route("DELETE", "/users/{id}")
async def delete_user(request: web.Request) -> web.Response:
    return web.Response(status=204)


app = web.Application()
app.add_routes(routes)
"#;
    let (_dir, repo) = write_repo(&[("api.py", source)]);
    let discovery = discover(&repo, &[]);

    let get_users = find_route(&discovery, Method::Get, "/users");
    assert_eq!(get_users.view_name.as_deref(), Some("list_users"));
    assert!(
        get_users
            .handler_citation
            .snippet
            .contains("async def list_users(")
    );
    find_route(&discovery, Method::Head, "/users");
    find_route(&discovery, Method::Post, "/users");
    find_route(&discovery, Method::Delete, "/users/{id}");

    assert_all_citations(&repo, &discovery);
}

#[test]
fn discovers_web_view_subclasses_via_add_view_web_view_and_decorator() {
    let base_source = r#"from aiohttp import web


class BaseItemView(web.View):
    async def options(self) -> web.Response:
        return web.Response(status=204)
"#;
    let views_source = r#"from aiohttp import web
from base import BaseItemView

routes = web.RouteTableDef()


class ItemView(BaseItemView):
    async def get(self) -> web.Response:
        return web.json_response({"ok": True})

    async def post(self) -> web.Response:
        return web.json_response({"created": True}, status=201)


@routes.view("/orders/{id}")
class OrderView(web.View):
    async def delete(self) -> web.Response:
        return web.Response(status=204)


class AltView(web.View):
    async def put(self) -> web.Response:
        return web.json_response({"put": True})


def make_app() -> web.Application:
    app = web.Application()
    app.router.add_view("/items/{id}", ItemView)
    app.add_routes([web.view("/alt", AltView)])
    app.add_routes(routes)
    return app
"#;
    let (_dir, repo) = write_repo(&[("base.py", base_source), ("views.py", views_source)]);
    let discovery = discover(&repo, &[]);

    let item_get = find_route(&discovery, Method::Get, "/items/{id}");
    assert!(item_get.handler_citation.snippet.contains("async def get("));
    assert_eq!(item_get.handler_citation.file, "views.py");

    let item_options = find_route(&discovery, Method::Options, "/items/{id}");
    assert_eq!(item_options.handler_citation.file, "base.py");
    assert!(
        item_options
            .handler_citation
            .snippet
            .contains("async def options(")
    );

    find_route(&discovery, Method::Post, "/items/{id}");
    find_route(&discovery, Method::Delete, "/orders/{id}");
    find_route(&discovery, Method::Put, "/alt");

    assert_all_citations(&repo, &discovery);
}

#[test]
fn discovers_schemas_and_seeds_handler_payload_types() {
    let source = r#"from dataclasses import dataclass
from typing import TypedDict

import voluptuous as vol
from aiohttp import web


class WidgetSummary(TypedDict):
    id: str
    count: int


@dataclass
class WidgetCreate:
    name: str
    enabled: bool = True


FILTER_SCHEMA = vol.Schema({vol.Required("tag"): str})


def load_widget() -> WidgetSummary:
    return {"id": "1", "count": 2}


routes = web.RouteTableDef()


@routes.get("/widgets")
async def get_widget(request: web.Request) -> web.Response:
    item = load_widget()
    return web.json_response(item)


@routes.post("/widgets")
async def post_widget(request: web.Request, body: WidgetCreate) -> WidgetSummary:
    return {"id": "1", "count": 1}
"#;
    let (_dir, repo) = write_repo(&[("widgets.py", source)]);
    let discovery = discover(&repo, &[]);

    let schema_names: Vec<&str> = discovery.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        schema_names,
        ["FILTER_SCHEMA", "WidgetCreate", "WidgetSummary"]
    );
    let summary = discovery
        .schemas
        .iter()
        .find(|s| s.name == "WidgetSummary")
        .expect("WidgetSummary");
    assert_eq!(
        summary.property_metadata["count"].schema_type,
        SchemaType::Integer
    );

    let get_route = find_route(&discovery, Method::Get, "/widgets");
    assert_eq!(get_route.schema_seeds, ["WidgetSummary".to_owned()]);
    assert!(!get_route.schema_seed_unknown);

    let post_route = find_route(&discovery, Method::Post, "/widgets");
    assert_eq!(
        post_route.schema_seeds,
        ["WidgetCreate".to_owned(), "WidgetSummary".to_owned()]
    );
    assert!(!post_route.schema_seed_unknown);

    assert_all_citations(&repo, &discovery);
}

#[test]
fn does_not_duplicate_home_assistant_views() {
    let source = r#"from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class HaStatusView(HomeAssistantView):
    url = "/api/ha-status"

    async def get(self, request):
        return self.json({"ok": True})


class PlainAiohttpView(web.View):
    async def get(self):
        return web.json_response({"plain": True})


async def ping(request: web.Request) -> web.Response:
    return web.json_response({"pong": True})


def setup(app: web.Application) -> None:
    app.router.add_view("/api/ha-status", HaStatusView)
    app.router.add_view("/plain", PlainAiohttpView)
    app.router.add_get("/ping", ping)
"#;
    let (_dir, repo) = write_repo(&[("mixed.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery.routes.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["/plain", "/ping"]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn excludes_test_paths_dynamic_invalid_wildcard_and_oversized_handlers() {
    let mut long_params = String::new();
    for i in 0..18 {
        long_params.push_str(&format!("    p{i}: str,\n"));
    }
    let source = format!(
        r#"from aiohttp import web


async def ok(request: web.Request) -> web.Response:
    return web.json_response({{"ok": True}})


async def huge(
{long_params}) -> web.Response:
    return web.Response(status=200)


def setup(app: web.Application, prefix: str) -> None:
    app.router.add_get("/ok", ok)
    app.router.add_get(f"{{prefix}}/dyn", ok)
    app.router.add_get("relative/path", ok)
    app.router.add_get("/files/{{*rest}}", ok)
    app.router.add_get("/huge", huge)
    app.router.add_view("/ghost", MissingView)
"#
    );
    let (_dir, repo) = write_repo(&[
        ("app.py", &source),
        (
            "tests/test_app.py",
            "from aiohttp import web\napp.router.add_get('/in-tests', ok)\n",
        ),
        (
            "foo_test.py",
            "from aiohttp import web\napp.router.add_get('/suffix-test', ok)\n",
        ),
    ]);

    let default = discover(&repo, &[]);
    assert_eq!(default.routes.len(), 1);
    assert_eq!(default.routes[0].path, "/ok");
    assert_eq!(
        find_exclusion(&default, Method::Get, "/<dynamic-url>").reason,
        REASON_DYNAMIC_URL
    );
    assert_eq!(
        find_exclusion(&default, Method::Get, "/*").reason,
        REASON_INVALID_URL
    );
    assert_eq!(
        find_exclusion(&default, Method::Get, "/files/{*rest}").reason,
        REASON_UNSUPPORTED_PATH_TEMPLATE
    );
    assert_eq!(
        find_exclusion(&default, Method::Get, "/huge").reason,
        REASON_HANDLER_SPAN_CAP
    );
    assert_eq!(
        find_exclusion(&default, Method::Get, "/ghost").reason,
        REASON_OPERATION_ANCHOR
    );
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|e| e.reason == "test_code")
        .map(|e| e.path.as_str())
        .collect();
    assert_eq!(test_exclusions, ["foo_test.py", "tests/test_app.py"]);

    let included = AiohttpAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover with tests");
    assert!(included.exclusions.iter().all(|e| e.reason != "test_code"));
}

#[test]
fn aiohttp_anchor_rules_and_operation_anchor_safety() {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("views.py"),
        "async def ok():\n    return web.json_response({'ok': True})\n\nasync def raw():\n    return web.Response(status=HTTPStatus.CREATED)\n\nasync def bad():\n    return web.json_response({}, status=HTTPStatus.NOT_FOUND)\n",
    )
    .expect("write views");
    let reader = CitationReader::new(dir.path()).expect("reader");
    let bound = AdapterAnchorRules::new(&AiohttpAdapter);
    assert_eq!(
        AiohttpAdapter.implicit_ok_markers(),
        ["web.json_response(", "web.Response("]
    );
    assert_eq!(AiohttpAdapter.status_symbols(404), ["HTTPStatus.NOT_FOUND"]);

    let make_req = |line: u32, snippet: &str, code: u16| {
        ElementRequest::new(
            format!("route:GET /s/{code}"),
            ElementKind::StatusCode,
            format!("/responses/{code}"),
            SourceKind::LlmDraft,
            crate::io::citation_reader::Citation {
                file: "views.py".to_owned(),
                start_line: line,
                end_line: line,
                snippet: snippet.to_owned(),
            },
            AnchorTarget::status_code(code),
        )
    };
    let ok = make_req(2, "    return web.json_response({'ok': True})", 200);
    assert!(
        reader
            .verify_element_citation(&ok, &bound.rules())
            .is_kept()
    );
    assert!(
        !reader
            .verify_element_citation(&ok, &AnchorRules::empty())
            .is_kept()
    );
    let created = make_req(5, "    return web.Response(status=HTTPStatus.CREATED)", 201);
    assert!(
        reader
            .verify_element_citation(&created, &bound.rules())
            .is_kept()
    );
    let not_found = make_req(
        8,
        "    return web.json_response({}, status=HTTPStatus.NOT_FOUND)",
        404,
    );
    assert!(
        reader
            .verify_element_citation(&not_found, &bound.rules())
            .is_kept()
    );

    // Same-line `add_routes` never combines method from one call with path from another.
    let same_line = r#"app.add_routes([web.get("/a", h1), web.post("/b", h2)])"#;
    assert!(operation_anchor_matches_in(
        same_line,
        "GET",
        "/a",
        AnchorLanguage::Python
    ));
    assert!(operation_anchor_matches_in(
        same_line,
        "POST",
        "/b",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        same_line,
        "POST",
        "/a",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        same_line,
        "GET",
        "/b",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "DOC = 'web.get(\"/fake\", h)'",
        "GET",
        "/fake",
        AnchorLanguage::Python
    ));
    assert!(operation_anchor_matches_in(
        "app.router.add_get('/items/{id:\\d+}', handler)",
        "GET",
        "/items/{id}",
        AnchorLanguage::Python
    ));
    // Trailing-slash + regex normalization on both sides.
    assert!(operation_anchor_matches_in(
        "app.router.add_get(r'/items/{id:\\d+}/', handler)",
        "GET",
        "/items/{id}",
        AnchorLanguage::Python
    ));
    assert!(operation_anchor_matches_in(
        "app.router.add_get('/items/{id:\\d+}', handler)",
        "GET",
        "/items/{id}/",
        AnchorLanguage::Python
    ));
    // Non-HTTP methods and `websocket` never anchor aiohttp registrations.
    assert!(!operation_anchor_matches_in(
        "app.router.add_view('/items', ItemView)",
        "BOGUS",
        "/items",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "app.router.add_view('/items', ItemView)",
        "WEBSOCKET",
        "/items",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "app.router.add_websocket('/ws', handler)",
        "WEBSOCKET",
        "/ws",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "web.websocket('/ws', handler)",
        "WEBSOCKET",
        "/ws",
        AnchorLanguage::Python
    ));
    // `@routes.view` requires the following class block to define the method.
    let decorated_view = "@routes.view('/orders')\nclass OrderView(web.View):\n    async def get(self):\n        return web.Response()\n";
    assert!(operation_anchor_matches_in(
        decorated_view,
        "GET",
        "/orders",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        decorated_view,
        "DELETE",
        "/orders",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "@routes.view('/orders')",
        "GET",
        "/orders",
        AnchorLanguage::Python
    ));
    // In-span class definition for `add_view` / `web.view` enforces defined methods.
    let add_view_with_class = "class ItemView(web.View):\n    async def get(self):\n        pass\napp.router.add_view('/items', ItemView)\n";
    assert!(operation_anchor_matches_in(
        add_view_with_class,
        "GET",
        "/items",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        add_view_with_class,
        "DELETE",
        "/items",
        AnchorLanguage::Python
    ));
    // Bare `get(...)` anchors only inside `add_routes([...])`.
    assert!(operation_anchor_matches_in(
        "app.add_routes([get('/bare', handler)])",
        "GET",
        "/bare",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "get('/bare', handler)",
        "GET",
        "/bare",
        AnchorLanguage::Python
    ));
    // `hdrs.METH_*` and literal/same-span constant concatenation anchor cleanly.
    assert!(operation_anchor_matches_in(
        "app.router.add_route(hdrs.METH_POST, '/meth', handler)",
        "POST",
        "/meth",
        AnchorLanguage::Python
    ));
    assert!(!operation_anchor_matches_in(
        "app.router.add_route(hdrs.METH_POST, '/meth', handler)",
        "GET",
        "/meth",
        AnchorLanguage::Python
    ));
    assert!(operation_anchor_matches_in(
        "app.router.add_get('/a' + '/b', handler)",
        "GET",
        "/a/b",
        AnchorLanguage::Python
    ));
    assert!(operation_anchor_matches_in(
        "PREFIX = '/v1'\napp.router.add_get(PREFIX + '/items', handler)",
        "GET",
        "/v1/items",
        AnchorLanguage::Python
    ));
}

#[test]
fn detects_multiline_imports_and_ignores_tests_comments_and_strings() {
    let (_dir, tests_only_mock) = write_repo(&[
        (
            "client.py",
            "import aiohttp\nasync def fetch(u):\n    async with aiohttp.ClientSession() as s:\n        return await s.get(u)\n",
        ),
        (
            "tests/test_client.py",
            "from aiohttp import web\n\napp = web.Application()\n",
        ),
    ]);
    assert!(!AiohttpAdapter.detect(&tests_only_mock));

    let (_dir, paren_import) = write_repo(&[(
        "app.py",
        "from aiohttp import (\n    ClientSession,\n    web,\n)\n",
    )]);
    assert!(AiohttpAdapter.detect(&paren_import));

    let (_dir, comment_and_str) = write_repo(&[(
        "doc.py",
        "# from aiohttp import web\nDOC = \"web.Application()\"\n",
    )]);
    assert!(!AiohttpAdapter.detect(&comment_and_str));
}

#[test]
fn discovers_bare_imports_hdrs_meth_concat_and_single_method_view() {
    let source = r#"from aiohttp import hdrs, web
from aiohttp.web import get, post


async def handler(request: web.Request) -> web.Response:
    return web.json_response({"ok": True})


class DualView(web.View):
    async def get(self) -> web.Response:
        return web.json_response({"ok": True})

    async def post(self) -> web.Response:
        return web.json_response({"created": True})


def make_app() -> web.Application:
    app = web.Application()
    app.add_routes([get("/bare-a", handler), post("/bare-b", handler)])
    app.router.add_route(hdrs.METH_PUT, "/hdrs-put", handler)
    app.router.add_get("/concat" + "/path", handler)
    app.router.add_get("/dual", DualView)
    return app
"#;
    let (_dir, repo) = write_repo(&[("srv.py", source)]);
    let discovery = discover(&repo, &[]);

    find_route(&discovery, Method::Get, "/bare-a");
    find_route(&discovery, Method::Post, "/bare-b");
    find_route(&discovery, Method::Put, "/hdrs-put");
    find_route(&discovery, Method::Get, "/concat/path");
    find_route(&discovery, Method::Get, "/dual");
    // Method-specific `add_get("/dual", DualView)` must NOT leak `POST /dual`.
    assert!(
        !discovery
            .routes
            .iter()
            .any(|r| r.method == Method::Post && r.path == "/dual")
    );
    assert!(
        !discovery
            .exclusions
            .iter()
            .any(|e| e.method == Method::Post && e.path == "/dual")
    );
    assert_all_citations(&repo, &discovery);
}
