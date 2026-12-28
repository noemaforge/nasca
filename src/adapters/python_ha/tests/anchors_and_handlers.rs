use super::super::*;
use super::*;
use crate::core::evidence::ElementKind;
use crate::core::fragment::SourceKind;
use crate::io::citation_reader::{AnchorRules, AnchorTarget, CitationReader, ElementRequest};
use std::fs;
use tempfile::tempdir;

#[test]
fn status_symbols_and_implicit_ok_markers_match_the_python_ha_blueprint() {
    let adapter = PythonHaAdapter;
    for (code, symbol) in [
        (200, "HTTPStatus.OK"),
        (201, "HTTPStatus.CREATED"),
        (202, "HTTPStatus.ACCEPTED"),
        (204, "HTTPStatus.NO_CONTENT"),
        (400, "HTTPStatus.BAD_REQUEST"),
        (401, "HTTPStatus.UNAUTHORIZED"),
        (403, "HTTPStatus.FORBIDDEN"),
        (404, "HTTPStatus.NOT_FOUND"),
        (405, "HTTPStatus.METHOD_NOT_ALLOWED"),
        (409, "HTTPStatus.CONFLICT"),
        (422, "HTTPStatus.UNPROCESSABLE_ENTITY"),
        (429, "HTTPStatus.TOO_MANY_REQUESTS"),
        (500, "HTTPStatus.INTERNAL_SERVER_ERROR"),
        (502, "HTTPStatus.BAD_GATEWAY"),
        (503, "HTTPStatus.SERVICE_UNAVAILABLE"),
        (504, "HTTPStatus.GATEWAY_TIMEOUT"),
    ] {
        assert_eq!(adapter.status_symbols(code), [symbol], "code {code}");
    }
    for code in [100u16, 203, 205, 301, 418, 599] {
        assert!(adapter.status_symbols(code).is_empty(), "code {code}");
    }
    assert_eq!(
        adapter.implicit_ok_markers(),
        ["self.json(", "self.json_message(", "web.Response("]
    );
}

#[test]
fn python_anchor_rules_accept_httpstatus_and_implicit_ok_markers() {
    let dir = tempdir().expect("tempdir");
    fs::write(
        dir.path().join("views.py"),
        "async def missing():\n    return web.json_response({}, status=HTTPStatus.NOT_FOUND)\n\ndef ok():\n    return self.json({'ok': True})\n\ndef created():\n    return web.Response(status=HTTPStatus.CREATED)\n",
    )
    .expect("write views");
    let reader = CitationReader::new(dir.path()).expect("reader");
    let adapter = PythonHaAdapter;
    let bound = crate::adapters::AdapterAnchorRules::new(&adapter);

    let status_request = |line: u32, snippet: &str, code: u16| {
        ElementRequest::new(
            format!("route:GET /status/{code}"),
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
    let ok = status_request(5, "    return self.json({'ok': True})", 200);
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
    let created = status_request(8, "    return web.Response(status=HTTPStatus.CREATED)", 201);
    assert!(
        reader
            .verify_element_citation(&created, &bound.rules())
            .is_kept()
    );
    let not_found = status_request(
        2,
        "    return web.json_response({}, status=HTTPStatus.NOT_FOUND)",
        404,
    );
    assert!(
        reader
            .verify_element_citation(&not_found, &bound.rules())
            .is_kept()
    );
}

#[test]
fn excludes_python_test_paths_by_default() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class TestView(HomeAssistantView):
    url = "/api/ROUTE"

    async def get(self, request):
        return None
"#;
    let prod = source.replace("/api/ROUTE", "/api/prod");
    let tests_dir = source.replace("/api/ROUTE", "/api/tests-dir");
    let test_prefix = source.replace("/api/ROUTE", "/api/test-prefix");
    let test_suffix = source.replace("/api/ROUTE", "/api/test-suffix");
    let conftest = source.replace("/api/ROUTE", "/api/conftest");
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/api/view.py", &prod),
        ("tests/test_integration.py", &tests_dir),
        ("homeassistant/components/api/test_foo.py", &test_prefix),
        ("homeassistant/components/api/foo_test.py", &test_suffix),
        ("homeassistant/components/api/conftest.py", &conftest),
    ]);

    let default = discover(&repo, &[]);
    let paths: Vec<&str> = default
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/prod"]);
    let test_exclusions: Vec<&str> = default
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.reason == "test_code")
        .map(|exclusion| exclusion.path.as_str())
        .collect();
    assert_eq!(
        test_exclusions,
        [
            "homeassistant/components/api/conftest.py",
            "homeassistant/components/api/foo_test.py",
            "homeassistant/components/api/test_foo.py",
            "tests/test_integration.py"
        ]
    );

    let included = PythonHaAdapter
        .discover_with_options(&repo, &[], DiscoverOptions::new().with_include_tests(true))
        .expect("discover including tests");
    let mut included_paths: Vec<&str> = included
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    included_paths.sort_unstable();
    assert_eq!(
        included_paths,
        [
            "/api/conftest",
            "/api/prod",
            "/api/test-prefix",
            "/api/test-suffix",
            "/api/tests-dir"
        ]
    );
    assert!(
        included
            .exclusions
            .iter()
            .all(|exclusion| exclusion.reason != "test_code")
    );
}

#[test]
fn handler_seeds_follow_list_optional_wrappers_and_filter_framework_types() {
    let source = r#"from typing import Optional, TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class CalendarEvent(TypedDict):
    summary: str


class ListView(HomeAssistantView):
    url = "/api/list"

    async def get(self, request: web.Request) -> list[CalendarEvent]:
        return self.json([])


class OptionalView(HomeAssistantView):
    url = "/api/optional"

    async def get(self, request: web.Request) -> Optional[list[CalendarEvent]]:
        return self.json([])


class ListOptionalView(HomeAssistantView):
    url = "/api/list-optional"

    async def get(self, request: web.Request) -> list[Optional[CalendarEvent]]:
        return self.json([])
"#;
    let (_dir, repo) = write_repo(&[("components/calendar.py", source)]);
    let discovery = discover(&repo, &[]);
    for path in ["/api/list", "/api/optional", "/api/list-optional"] {
        let route = find_route(&discovery, Method::Get, path);
        assert_eq!(
            route.schema_seeds,
            ["CalendarEvent".to_owned()],
            "{path}: payload type only, not wrapper/framework types"
        );
        assert!(!route.schema_seed_unknown);
    }
    assert_all_citations(&repo, &discovery);
}

#[test]
fn handler_body_call_return_annotations_seed_payload_schema() {
    let source = r#"from typing import TypedDict

from aiohttp import web
from homeassistant.components.http import HomeAssistantView


class CalendarEvent(TypedDict):
    summary: str


class CalendarEntity:
    async def async_get_events(self, hass, start, end) -> list[CalendarEvent]:
        return []


class CalendarEventView(HomeAssistantView):
    url = "/api/calendars/{entity_id}"

    async def get(self, request: web.Request, entity_id: str) -> web.Response:
        events = await entity.async_get_events(None, None, None)
        return self.json(events)
"#;
    let (_dir, repo) = write_repo(&[("components/calendar.py", source)]);
    let discovery = discover(&repo, &[]);
    let route = find_route(&discovery, Method::Get, "/api/calendars/{entity_id}");
    assert_eq!(route.schema_seeds, ["CalendarEvent".to_owned()]);
    assert!(!route.schema_seed_unknown);
    assert_all_citations(&repo, &discovery);
}
