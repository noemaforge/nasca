use super::super::*;
use super::*;

#[test]
fn dynamic_extra_url_entries_are_excluded() {
    let source = r#"from homeassistant.components.http import HomeAssistantView

PREFIX = "/api"


class MixedExtraView(HomeAssistantView):
    url = "/api/mixed"
    extra_urls = [
        PREFIX + "/api/joined",
        "/api" "/x",
        "/api/cond" if flag else "/api/other",
        "/api/static",
    ]

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/mixed_extra.py", source)]);
    let parsed = parse_file("components/mixed_extra.py", source);
    let entries = &parsed.classes[0]
        .extra_urls
        .as_ref()
        .expect("extra urls")
        .entries;
    // Implicit concatenation is one joined static value; computed
    // elements are dynamic.
    assert_eq!(
        entries,
        &[
            UrlValue::Dynamic,
            UrlValue::Static {
                path: "/api/x".to_owned(),
                line: 9,
            },
            UrlValue::Dynamic,
            UrlValue::Static {
                path: "/api/static".to_owned(),
                line: 11,
            },
        ]
    );

    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/mixed", "/api/x", "/api/static"]);

    // Adjacent-literal elements are static and anchor from the class block;
    // concatenation and ternary elements stay dynamic exclusions.
    let dynamic: Vec<&AdapterExclusion> = discovery
        .exclusions
        .iter()
        .filter(|exclusion| exclusion.path == DYNAMIC_PATH)
        .collect();
    assert_eq!(dynamic.len(), 1, "{:?}", discovery.exclusions);
    assert_eq!(dynamic[0].reason, REASON_DYNAMIC_URL);
}

#[test]
fn non_bracket_extra_urls_is_dynamic_without_latching() {
    let source = r#"from homeassistant.components.http import HomeAssistantView

URLS = ["/api/latched"]


class NonBracketView(HomeAssistantView):
    url = "/api/non-bracket"
    extra_urls = URLS

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/non_bracket.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/non-bracket"]);
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/latched")
    );
    let dynamic = find_exclusion(&discovery, Method::Get, DYNAMIC_PATH);
    assert_eq!(dynamic.reason, REASON_DYNAMIC_URL);
}

#[test]
fn cross_file_inheritance_resolves_bases_globally() {
    // The base is a plain mixin (not a view): the route can only come from
    // the child, proving the base chain resolved across files.
    let base = r#"class BaseMixin:
    url = "/api/base"
    requires_auth = False

    async def get(self, request):
        return None
"#;
    let child = r#"from homeassistant.components.http import HomeAssistantView

from .base import BaseMixin


class ChildView(BaseMixin, HomeAssistantView):
    pass
"#;
    let split = r#"from homeassistant.components.http import HomeAssistantView

from .base import BaseMixin


class SplitView(BaseMixin, HomeAssistantView):
    url = "/api/split"
"#;
    let (_dir, repo) = write_repo(&[
        ("homeassistant/components/base.py", base),
        ("homeassistant/components/child.py", child),
        ("homeassistant/components/split.py", split),
    ]);
    let discovery = discover(&repo, &[]);

    let inherited = find_route(&discovery, Method::Get, "/api/base");
    assert_eq!(
        inherited.operation_citation.file, "homeassistant/components/base.py",
        "inherited declarations cite the declaring file"
    );
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.routes);

    // requires_auth is inherited when the child does not declare it.
    let parsed = vec![
        parse_file("homeassistant/components/base.py", base),
        parse_file("homeassistant/components/child.py", child),
    ];
    let resolved = resolve_views(&parsed);
    assert!(
        !resolved[1][0].requires_auth,
        "requires_auth inherited across files"
    );

    // A path declared in the child and a handler inherited from another
    // file cannot share one citation span: fail closed.
    assert!(
        discovery
            .routes
            .iter()
            .all(|route| route.path != "/api/split")
    );
    let exclusion = find_exclusion(&discovery, Method::Get, "/api/split");
    assert_eq!(exclusion.reason, REASON_OPERATION_ANCHOR);
}

#[test]
fn non_subclass_view_named_class_is_ignored() {
    let source = r#"class FakeView:
    url = "/api/fake"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/fake.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    assert!(
        discovery.exclusions.is_empty(),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn nested_classes_are_parsed_independently() {
    let source = r#"class Outer:
    class InnerView(HomeAssistantView):
        url = "/api/inner"

        async def get(self, request):
            return None


class OuterView(HomeAssistantView):
    url = "/api/outer"

    class Helper:
        url = "/api/helper"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/nested.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/inner", "/api/outer"]);
}

#[test]
fn invalid_url_is_excluded_without_aborting_discovery() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class BadUrlView(HomeAssistantView):
    url = "api/no-slash"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/bad_url.py", source)]);
    let discovery = discover(&repo, &[]);
    assert!(discovery.routes.is_empty(), "{:?}", discovery.routes);
    let exclusion = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
    assert_eq!(exclusion.reason, REASON_INVALID_URL);
}

#[test]
fn invalid_url_without_methods_is_excluded_without_aborting() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class BadUrlNoMethodsView(HomeAssistantView):
    url = "api/no-methods"
"#;
    let (_dir, repo) = write_repo(&[("components/bad_url_nm.py", source)]);
    let discovery = discover(&repo, &[]);
    let exclusion = find_exclusion(&discovery, Method::Get, UNKNOWN_PATH);
    assert_eq!(exclusion.reason, REASON_INVALID_URL);
}

#[test]
fn annotated_url_and_extra_urls_anchor() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class AnnotatedView(HomeAssistantView):
    url: str = "/api/annotated"
    extra_urls: list[str] = [
        "/api/annotated-extra",
    ]

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/annotated.py", source)]);
    let discovery = discover(&repo, &[]);
    let paths: Vec<&str> = discovery
        .routes
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths, ["/api/annotated", "/api/annotated-extra"]);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn url_declared_after_handler_anchors() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class LateView(HomeAssistantView):
    async def get(self, request):
        return None

    url = "/api/late"
"#;
    let (_dir, repo) = write_repo(&[("components/late.py", source)]);
    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.exclusions);
    assert_all_citations(&repo, &discovery);
}

#[test]
fn parenthesized_multiline_url_is_static_and_anchors() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class ParenView(HomeAssistantView):
    url = (
        "/api/paren"
    )

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/paren.py", source)]);
    let parsed = parse_file("components/paren.py", source);
    assert_eq!(parsed.classes[0].url.static_path(), Some("/api/paren"));

    let discovery = discover(&repo, &[]);
    assert_eq!(discovery.routes.len(), 1, "{:?}", discovery.exclusions);
    find_route(&discovery, Method::Get, "/api/paren");
    assert_all_citations(&repo, &discovery);
}

#[test]
fn websocket_transport_prefers_base_path_and_handler_evidence() {
    let source = r#"from homeassistant.components.http import HomeAssistantView
from homeassistant.components.http.view import HomeAssistantWebSocketView


class WebsocketInfoView(HomeAssistantView):
    url = "/api/info"

    async def get(self, request):
        return None


class BaseSocketView(HomeAssistantWebSocketView):
    url = "/api/base-socket"

    async def get(self, request):
        return None


class PathSocketView(HomeAssistantView):
    url = "/api/websocket"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/ws_evidence.py", source)]);
    let discovery = discover(&repo, &[]);
    // A "Websocket" class name alone is not evidence.
    assert_eq!(
        find_route(&discovery, Method::Get, "/api/info").transport,
        Transport::Http
    );
    assert_eq!(
        find_route(&discovery, Method::Get, "/api/base-socket").transport,
        Transport::Websocket
    );
    assert_eq!(
        find_route(&discovery, Method::Get, "/api/websocket").transport,
        Transport::Websocket
    );
}

#[test]
fn route_wins_over_exclusion_for_same_canonical_key() {
    let source = r#"from homeassistant.components.http import HomeAssistantView


class NoMethodsView(HomeAssistantView):
    url = "/api/dup"


class WithMethodsView(HomeAssistantView):
    url = "/api/dup"

    async def get(self, request):
        return None
"#;
    let (_dir, repo) = write_repo(&[("components/route_wins.py", source)]);
    let discovery = discover(&repo, &[]);
    find_route(&discovery, Method::Get, "/api/dup");
    assert!(
        discovery
            .exclusions
            .iter()
            .all(|exclusion| exclusion.path != "/api/dup"),
        "{:?}",
        discovery.exclusions
    );
}

#[test]
fn extra_entry_exclusion_reason_uses_entry_line() {
    let mut source = String::from(
        "from homeassistant.components.http import HomeAssistantView\n\n\nclass EntriesView(HomeAssistantView):\n    url = \"/api/entries\"\n    extra_urls = [\n",
    );
    for n in 0..20 {
        source.push_str(&format!("        \"/api/e{n}\",\n"));
    }
    source.push_str(
        "        \"/api/last\",\n    ]\n\n    async def get(self, request):\n        return None\n",
    );
    let (_dir, repo) = write_repo(&[("components/entries.py", &source)]);
    let discovery = discover(&repo, &[]);

    // The last entry is close to the handler but the list starts far away:
    // an anchor failure, not a span-cap failure.
    let last = find_exclusion(&discovery, Method::Get, "/api/last");
    assert_eq!(last.reason, REASON_OPERATION_ANCHOR);
    // An early entry is itself far from the handler: span cap.
    let early = find_exclusion(&discovery, Method::Get, "/api/e0");
    assert_eq!(early.reason, REASON_OPERATION_SPAN_CAP);
}
